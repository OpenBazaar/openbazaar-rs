//! Vendor-side Monero 2-of-3 FROSTLASS escrow flow.

use openbazaar_xmr::amount::format_xmr;
use openbazaar_xmr::CONFIRMATIONS;
use openbazaar_xmr_escrow::{
    BuyerConfirm, BuyerOpen, EscrowParams, ModeratorRecord, ModeratorRuling, Party,
    SpendPreprocess, SpendProposal, SpendShare, VendorAwaitingConfirm, VendorEscrow, VendorSession,
    BUYER_PARTICIPANT, MODERATOR_PARTICIPANT,
};
use serde_json::{json, Value};

use super::{parse_xmr_address, party_str};
use crate::escrow_mail::{hex, id_hex, key_bytes, parse_id, unhex, EscrowId, Kind, Mail};
use crate::escrow_outbox::now_secs;
use crate::escrow_store::{Role, RECORD_VERSION};
use crate::instructions::ESCROW_MAINNET_REFUSAL;
use crate::network::NetworkMode;
use crate::pay_order::PayError;
use crate::watch::{AWAITING_FUNDING, FUNDED, SETTLED};
use crate::Node;

impl Node {
    pub(crate) fn xmr_vendor_mail(&self, seller: &str, mail: Mail) -> Result<(), String> {
        match mail.kind {
            Kind::XmrRequest => self.vendor_xmr_request(seller, mail),
            Kind::XmrOpen => self.vendor_xmr_open(mail),
            Kind::XmrConfirm => self.vendor_xmr_confirm(mail),
            Kind::XmrBuyerSpendPropose => self.vendor_xmr_buyer_spend_propose(mail),
            Kind::XmrBuyerSpendShare => self.vendor_xmr_buyer_spend_share(mail),
            Kind::XmrRuling => self.vendor_xmr_ruling(mail),
            Kind::XmrModSpendReply => self.vendor_xmr_mod_spend_reply(mail),
            other => Err(format!("vendor desk does not handle {other:?}")),
        }
    }

    fn vendor_xmr_request(&self, seller: &str, mail: Mail) -> Result<(), String> {
        if !self.xmr_escrow_allowed() {
            return Err("Monero escrow is not enabled on this vendor node.".into());
        }
        if !self.accepts_xmr(seller) {
            return Err(format!("store {seller} does not accept Monero"));
        }
        let fields = mail.fields(6)?;
        let buyer_payout_str = std::str::from_utf8(&fields[0]).map_err(|_| "bad buyer payout")?;
        let buyer_mail_key = key_bytes(&fields[1])?;
        let buyer_reply_url = std::str::from_utf8(&fields[2]).map_err(|_| "bad reply url")?;
        let funding_piconero = u64::from_le_bytes(fields[3].as_slice().try_into().map_err(|_| "bad funding")?);
        let mod_id_opt: Option<[u8; 32]> = if fields[4].is_empty() {
            None
        } else {
            Some(fields[4].as_slice().try_into().map_err(|_| "bad moderator id")?)
        };
        let requested_mod_record =
            ModeratorRecord::decode(&fields[5]).map_err(|e| format!("bad moderator record: {e}"))?;

        let xmr_net = self.xmr.xmr_network();
        let buyer_payout = parse_xmr_address(buyer_payout_str, xmr_net)?;

        let (expected_mod_record, _meta, _) = self
            .resolve_xmr_moderator(seller, mod_id_opt)
            .map_err(|e| format!("moderator refused: {e:?}"))?;
        if expected_mod_record.encode() != requested_mod_record.encode() {
            return Err("buyer requested an XMR moderator record that does not match this node's verified record".into());
        }

        let vendor_payout = {
            let mut slot = self
                .xmr_seller_slot(seller)
                .ok_or_else(|| format!("seller {seller} has no Monero wallet on this node"))?;
            let wallet = slot.wallet.as_mut().ok_or("vendor XMR wallet is locked")?;
            let (_idx, addr) = wallet.issue_subaddress();
            slot.save(&self.xmr.vault).map_err(|e| e.to_string())?;
            addr
        };

        let chain = self.xmr.chain().cloned().ok_or("Monero chain unavailable")?;
        let tip = chain.tip()?;
        let created_height = tip.max(1);
        let policy = self.xmr_escrow_policy();
        let funding_deadline_height = created_height.saturating_add(policy.min_funding_window);
        let dispute_deadline_height = funding_deadline_height.saturating_add(policy.min_delivery_window);

        let params = EscrowParams {
            network: xmr_net,
            order_id: mail.escrow,
            funding_piconero,
            created_height,
            funding_deadline_height,
            dispute_deadline_height,
            buyer_payout,
            vendor_payout: vendor_payout.clone(),
            moderator: expected_mod_record,
        };
        params.validate_at_setup(tip, &policy).map_err(|e| e.to_string())?;

        let mut rec = json!({
            "version": RECORD_VERSION,
            "id": id_hex(&mail.escrow),
            "rail": "xmr",
            "seller": seller,
            "created": now_secs(),
            "stage": "offered",
            "status": "Awaiting buyer open",
            "buyerMailKey": hex(buyer_mail_key.as_bytes()),
            "buyerReplyUrl": buyer_reply_url,
            "fundingPiconero": funding_piconero.to_string(),
            "fundingXmr": format_xmr(funding_piconero),
            "vendorPayout": vendor_payout.to_string(),
            "params": hex(&params.encode()),
            "createdHeight": tip,
            "fundingDeadlineHeight": funding_deadline_height,
            "disputeDeadlineHeight": dispute_deadline_height,
            "attempt": 0,
        });
        if let Some(mid) = mod_id_opt {
            rec["moderatorId"] = json!(hex(&mid));
        }
        self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;

        let offer = Mail::new(Kind::XmrOffer, mail.escrow, vec![params.encode()]);
        let _ = self.send_mail(buyer_reply_url, &buyer_mail_key, &offer)?;
        Ok(())
    }

    fn vendor_xmr_open(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(1)?;
        let buyer_open = BuyerOpen::decode(&fields[0]).map_err(|e| format!("bad BuyerOpen: {e}"))?;
        let mut rec = self
            .escrow
            .store
            .load(Role::XmrVendor, &id_hex(&mail.escrow))?
            .ok_or("unknown vendor XMR escrow")?;
        if rec["stage"].as_str() != Some("offered") {
            return Ok(());
        }
        let params = EscrowParams::decode(&unhex(rec["params"].as_str().ok_or("missing params")?)?)
            .map_err(|e| e.to_string())?;
        let policy = self.xmr_escrow_policy();
        let tip = self.xmr.chain().ok_or("Monero chain unavailable")?.tip()?;
        let (awaiting, reply) = VendorSession::reply(&buyer_open, &params.moderator, &policy, tip)
            .map_err(|e| format!("VendorSession::reply failed: {e}"))?;

        rec["stage"] = json!("replied");
        rec["awaitingSnap"] = json!(hex(&awaiting.encode_snapshot()));
        self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;

        let buyer_url = rec["buyerReplyUrl"].as_str().ok_or("missing buyerReplyUrl")?;
        let buyer_key = key_bytes(&unhex(rec["buyerMailKey"].as_str().ok_or("missing buyerMailKey")?)?)?;
        let msg = Mail::new(Kind::XmrReply, mail.escrow, vec![reply.encode()]);
        let _ = self.send_mail(buyer_url, &buyer_key, &msg)?;
        Ok(())
    }

    fn vendor_xmr_confirm(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(1)?;
        let confirm = BuyerConfirm::decode(&fields[0]).map_err(|e| format!("bad BuyerConfirm: {e}"))?;
        let mut rec = self
            .escrow
            .store
            .load(Role::XmrVendor, &id_hex(&mail.escrow))?
            .ok_or("unknown vendor XMR escrow")?;
        if rec["stage"].as_str() != Some("replied") {
            return Ok(());
        }
        let awaiting_bytes = unhex(rec["awaitingSnap"].as_str().ok_or("missing awaitingSnap")?)?;
        let awaiting = VendorAwaitingConfirm::decode_snapshot(&awaiting_bytes)
            .map_err(|e| format!("corrupt VendorAwaitingConfirm snapshot: {e}"))?;
        let escrow = awaiting
            .finish(&confirm)
            .map_err(|e| format!("VendorAwaitingConfirm::finish failed: {e}"))?;

        rec["stage"] = json!("awaiting_funding");
        rec["status"] = json!(AWAITING_FUNDING);
        rec["address"] = json!(escrow.address().to_string());
        rec["escrowSnap"] = json!(hex(&escrow.encode_snapshot()));
        rec.as_object_mut().map(|m| m.remove("awaitingSnap"));
        self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;
        Ok(())
    }

    pub(crate) fn poll_xmr_vendor_escrows(&self) {
        let Some(chain) = self.xmr.chain().cloned() else { return };
        for (id_str, _rec) in self.escrow.store.list(Role::XmrVendor) {
            if let Some(id) = parse_id(&id_str) {
                let _ = self.scan_xmr_vendor_escrow(&id, chain.as_ref());
            }
        }
    }

    pub(crate) fn scan_xmr_vendor_escrow(
        &self,
        id: &EscrowId,
        chain: &dyn openbazaar_xmr::XmrChain,
    ) -> Result<bool, String> {
        let Some(mut rec) = self.escrow.store.load(Role::XmrVendor, &id_hex(id))? else {
            return Ok(false);
        };
        let stage = rec["stage"].as_str().unwrap_or_default();
        if stage != "awaiting_funding" {
            return Ok(stage == "funded");
        }
        let Some(snap_hex) = rec["escrowSnap"].as_str() else {
            return Ok(false);
        };
        let escrow = VendorEscrow::decode_snapshot(&unhex(snap_hex)?).map_err(|e| e.to_string())?;
        match escrow.scan_funding(chain) {
            Ok(scan) => {
                rec["stage"] = json!("funded");
                rec["status"] = json!(FUNDED);
                rec["receivedPiconero"] = json!(scan.total_piconero.to_string());
                rec["fundingHeight"] = json!(scan.first_height);
                rec["fundingId"] = json!(hex(&scan.funding_id));
                self.escrow.store.save(Role::XmrVendor, &id_hex(id), &rec)?;
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    fn vendor_xmr_buyer_spend_propose(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(3)?;
        let winner = match *fields[0].first().ok_or("missing winner")? {
            1 => Party::Buyer,
            2 => Party::Vendor,
            _ => return Err("bad winner byte".into()),
        };
        if winner != Party::Vendor {
            return Err("buyer can only propose a cooperative release paying the vendor".into());
        }
        let proposal = SpendProposal::decode(&fields[1]).map_err(|e| format!("bad SpendProposal: {e}"))?;
        let b_pre = SpendPreprocess::decode(&fields[2]).map_err(|e| format!("bad buyer preprocess: {e}"))?;

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrVendor, &id_hex(&mail.escrow))?
            .ok_or("unknown vendor XMR escrow")?;
        let snap_hex = rec["escrowSnap"].as_str().ok_or("missing escrowSnap")?;
        let escrow = VendorEscrow::decode_snapshot(&unhex(snap_hex)?).map_err(|e| e.to_string())?;
        let chain = self.xmr.chain().cloned().ok_or("Monero chain unavailable")?;
        let funding = escrow
            .scan_funding(chain.as_ref())
            .map_err(|e| format!("{}vendor funding scan failed: {e}", crate::escrow_mail::RETRY_LATER))?;

        let (v_awaiting_pre, v_pre) = escrow
            .start_spend(&funding, &proposal, Party::Vendor, BUYER_PARTICIPANT)
            .map_err(|e| e.to_string())?;
        let (v_awaiting_share, v_share) = v_awaiting_pre.sign(&b_pre).map_err(|e| e.to_string())?;

        self.xmr_escrow_desk()
            .vendor_share
            .insert(mail.escrow, (v_awaiting_share, Party::Vendor, proposal.attempt));

        rec["stage"] = json!("releasing");
        self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;

        let buyer_url = rec["buyerReplyUrl"].as_str().ok_or("missing buyerReplyUrl")?;
        let buyer_key = key_bytes(&unhex(rec["buyerMailKey"].as_str().ok_or("missing buyerMailKey")?)?)?;
        let reply = Mail::new(
            Kind::XmrVendorSpendReply,
            mail.escrow,
            vec![
                proposal.attempt.to_le_bytes().to_vec(),
                v_pre.encode(),
                v_share.encode(),
            ],
        );
        let _ = self.send_mail(buyer_url, &buyer_key, &reply)?;
        Ok(())
    }

    fn vendor_xmr_buyer_spend_share(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(3)?;
        let attempt = u32::from_le_bytes(fields[0].as_slice().try_into().map_err(|_| "bad attempt")?);
        let b_share = SpendShare::decode(&fields[1]).map_err(|e| format!("bad buyer share: {e}"))?;
        let txid = hex(&fields[2]);

        if let Some((v_awaiting_share, _winner, expected)) =
            self.xmr_escrow_desk().vendor_share.remove(&mail.escrow)
        {
            if attempt == expected {
                if let Ok(tx) = v_awaiting_share.complete(&b_share) {
                    if let Some(chain) = self.xmr.chain() {
                        let _ = chain.publish(&tx);
                    }
                }
            }
        }

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrVendor, &id_hex(&mail.escrow))?
            .ok_or("unknown vendor XMR escrow")?;
        rec["stage"] = json!("released");
        rec["status"] = json!(SETTLED);
        rec["releaseTxid"] = json!(txid);
        rec["winner"] = json!("vendor");
        self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;
        Ok(())
    }

    /// Seller opens a dispute (POST /escrow/sales/:id/dispute).
    pub(crate) fn dispute_xmr_sale(&self, id: EscrowId, body: &Value) -> Result<Value, PayError> {
        if self.network != NetworkMode::Testnet4 {
            return Err(PayError::Invalid(ESCROW_MAINNET_REFUSAL.into()));
        }
        self.lock.spend_key()?;
        let chain = self.xmr_chain_or_refuse()?;
        let memo = body["reason"]
            .as_str()
            .or_else(|| body["memo"].as_str())
            .unwrap_or("Seller opened a dispute.")
            .trim();
        let lock = self.escrow.locks.get(&id);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrVendor, &id_hex(&id))
            .map_err(PayError::Failed)?
            .ok_or(PayError::NotFound)?;
        let snap_hex = rec["escrowSnap"]
            .as_str()
            .ok_or_else(|| PayError::Conflict("Escrow setup is not complete yet.".into()))?;
        let escrow = VendorEscrow::decode_snapshot(&unhex(snap_hex).map_err(PayError::Failed)?)
            .map_err(|e| PayError::Failed(e.to_string()))?;
        let funding = escrow
            .scan_funding(chain.as_ref())
            .map_err(|e| PayError::Conflict(format!("Escrow is not confirmed funded yet: {e}")))?;
        let letter = escrow
            .build_dispute_letter(&funding, memo.as_bytes())
            .map_err(|e| PayError::Failed(format!("Could not build Monero dispute letter: {e}")))?;

        let seller = rec["seller"].as_str().unwrap_or_default().to_string();
        let vendor_mail_key = self
            .seller_mail_key(&seller).ok()
            .ok_or_else(|| PayError::Failed("no vendor mailbox key".into()))?;
        let reply_url = self.escrow_reply_url(&id).map_err(PayError::Failed)?;
        let (mod_url, mod_mail_key) = self.xmr_moderator_destination(&rec).map_err(PayError::Failed)?;

        let mail = Mail::new(
            Kind::XmrVendorDispute,
            id,
            vec![
                letter,
                vendor_mail_key.as_bytes().to_vec(),
                reply_url.into_bytes(),
                seller.as_bytes().to_vec(),
            ],
        );
        self.send_mail(&mod_url, &mod_mail_key, &mail)
            .map_err(PayError::Failed)?;

        rec["stage"] = json!("disputed");
        rec["status"] = json!("Disputed");
        rec["disputeReason"] = json!(memo);
        self.escrow
            .store
            .save(Role::XmrVendor, &id_hex(&id), &rec)
            .map_err(PayError::Failed)?;

        Ok(json!({
            "id": id_hex(&id),
            "rail": "xmr",
            "stage": "disputed",
        }))
    }

    fn vendor_xmr_ruling(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(1)?;
        let ruling = ModeratorRuling::decode(&fields[0]).map_err(|e| format!("bad XMR ruling: {e}"))?;
        ruling.verify().map_err(|e| format!("invalid XMR ruling signature: {e}"))?;

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrVendor, &id_hex(&mail.escrow))?
            .ok_or("unknown vendor XMR escrow")?;
        let snap_hex = rec["escrowSnap"].as_str().ok_or("missing escrowSnap")?;
        let escrow = VendorEscrow::decode_snapshot(&unhex(snap_hex)?).map_err(|e| e.to_string())?;
        if ruling.terms_digest != escrow.signed_terms().digest() {
            return Err("ruling terms digest does not match this escrow".into());
        }
        if ruling.ruling_key != escrow.signed_terms().terms.params.moderator.ruling_key {
            return Err("ruling signed by wrong moderator key".into());
        }

        rec["ruling"] = json!(hex(&fields[0]));
        rec["winner"] = json!(party_str(ruling.winner));

        if ruling.winner == Party::Vendor {
            let chain = self.xmr.chain().cloned().ok_or("Monero chain unavailable")?;
            let funding = escrow.scan_funding(chain.as_ref()).map_err(|e| e.to_string())?;
            let attempt = rec["attempt"].as_u64().unwrap_or(0) as u32 + 1;
            let proposal = escrow
                .propose_spend(&funding, Party::Vendor, attempt, chain.as_ref())
                .map_err(|e| e.to_string())?;
            let (awaiting_pre, pre_msg) = escrow
                .start_spend(&funding, &proposal, Party::Vendor, MODERATOR_PARTICIPANT)
                .map_err(|e| e.to_string())?;
            self.xmr_escrow_desk()
                .vendor_pre
                .insert(mail.escrow, (awaiting_pre, Party::Vendor, attempt));

            rec["stage"] = json!("claiming_ruling");
            rec["status"] = json!("Ruled for seller");
            rec["attempt"] = json!(attempt);
            self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;

            let (mod_url, mod_mail_key) = self.xmr_moderator_destination(&rec)?;
            let spend_mail = Mail::new(
                Kind::XmrVendorModSpend,
                mail.escrow,
                vec![proposal.encode(), pre_msg.encode()],
            );
            let _ = self.send_mail(&mod_url, &mod_mail_key, &spend_mail)?;
        } else {
            rec["stage"] = json!("ruled_buyer");
            rec["status"] = json!("Ruled for buyer");
            self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;
        }
        Ok(())
    }

    fn vendor_xmr_mod_spend_reply(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(3)?;
        let attempt = u32::from_le_bytes(fields[0].as_slice().try_into().map_err(|_| "bad attempt")?);
        let m_pre = SpendPreprocess::decode(&fields[1]).map_err(|e| format!("bad mod preprocess: {e}"))?;
        let m_share = SpendShare::decode(&fields[2]).map_err(|e| format!("bad mod share: {e}"))?;

        let (awaiting_pre, winner, expected_attempt) = self
            .xmr_escrow_desk()
            .vendor_pre
            .remove(&mail.escrow)
            .ok_or("no in-memory FROSTLASS moderator spend session")?;
        if attempt != expected_attempt || winner != Party::Vendor {
            return Err("unexpected moderator spend reply".into());
        }
        let (awaiting_share, _v_share) = awaiting_pre.sign(&m_pre).map_err(|e| e.to_string())?;
        let tx = awaiting_share.complete(&m_share).map_err(|e| e.to_string())?;
        let txid = hex(&tx.hash());

        let chain = self.xmr.chain().cloned().ok_or("Monero chain unavailable")?;
        chain.publish(&tx)?;

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrVendor, &id_hex(&mail.escrow))?
            .ok_or("unknown vendor XMR escrow")?;
        rec["stage"] = json!("released");
        rec["status"] = json!(SETTLED);
        rec["settlementTxid"] = json!(txid);
        self.escrow.store.save(Role::XmrVendor, &id_hex(&mail.escrow), &rec)?;
        Ok(())
    }

    pub(crate) fn has_xmr_vendor_escrow(&self, id: &str) -> Option<EscrowId> {
        let eid = parse_id(id)?;
        if self.escrow.store.load(Role::XmrVendor, &id_hex(&eid)).ok()?.is_some() {
            Some(eid)
        } else {
            None
        }
    }

    pub(crate) fn xmr_sales_values(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for (id_str, rec) in self.escrow.store.list(Role::XmrVendor) {
            out.push(json!({
                "id": id_str,
                "rail": "xmr",
                "seller": rec["seller"],
                "created": rec["created"],
                "stage": rec["stage"],
                "status": rec["status"],
                "address": rec["address"],
                "fundingPiconero": rec["fundingPiconero"],
                "fundingXmr": rec["fundingXmr"],
                "receivedPiconero": rec.get("receivedPiconero").cloned().unwrap_or(json!("0")),
                "confirmationsNeeded": CONFIRMATIONS,
                "releaseTxid": rec.get("releaseTxid").cloned().unwrap_or(Value::Null),
                "settlementTxid": rec.get("settlementTxid").cloned().unwrap_or(Value::Null),
                "winner": rec.get("winner").cloned().unwrap_or(Value::Null),
                "disputeReason": rec.get("disputeReason").cloned().unwrap_or(Value::Null),
            }));
        }
        out
    }
}