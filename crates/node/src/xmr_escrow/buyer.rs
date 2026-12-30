//! Buyer-side Monero 2-of-3 FROSTLASS escrow flow.

use openbazaar_xmr::amount::{format_xmr, piconero_for_sats};
use openbazaar_xmr::{monero_uri, CONFIRMATIONS};
use openbazaar_xmr_escrow::{
    BuyerAwaitingReply, BuyerEscrow, BuyerSession, EscrowParams, ModeratorRuling,
    Party, SpendPreprocess, SpendShare, VendorReply, MODERATOR_PARTICIPANT,
    VENDOR_PARTICIPANT,
};
use serde_json::{json, Value};

use super::{party_str, XMR_ESCROW_WARNING};
use crate::escrow_mail::{hex, id_hex, key_bytes, parse_id, unhex, EscrowId, Kind, Mail};
use crate::escrow_outbox::{now_secs, Sent};
use crate::escrow_store::{Role, RECORD_VERSION};
use crate::instructions::ESCROW_MAINNET_REFUSAL;
use crate::network::NetworkMode;
use crate::pay_order::PayError;
use crate::watch::{AWAITING_FUNDING, FUNDED, SETTLED};
use crate::{Node, OrderError};

impl Node {
    pub(crate) fn xmr_escrow_request(
        &self,
        total_sats: u64,
        seller: &str,
        listing_id: Option<[u8; 16]>,
        moderator: Option<[u8; 32]>,
    ) -> Result<Value, OrderError> {
        self.require_xmr_escrow_allowed()?;
        self.escrow_ready(seller)?;
        if !self.accepts_xmr(seller) {
            return Err(OrderError::Invalid("This store does not accept Monero."));
        }
        let sats_per_xmr = self
            .xmr
            .rate
            .sats_per_xmr()
            .ok_or(OrderError::Invalid("There is no XMR price right now."))?;
        let funding_piconero = piconero_for_sats(total_sats, sats_per_xmr)
            .ok_or(OrderError::Invalid("That order is too large to price in Monero."))?;
        let policy = self.xmr_escrow_policy();
        if funding_piconero < policy.min_funding_piconero {
            return Err(OrderError::Invalid(
                "That order is below the minimum Monero escrow amount.",
            ));
        }
        let (mod_record, mod_meta, mod_id) = self.resolve_xmr_moderator(seller, moderator)?;
        let buyer_payout = {
            let mut slot = self.xmr.buyer();
            let wallet = slot
                .wallet
                .as_mut()
                .ok_or(OrderError::Locked(crate::wallet_lock::State::Locked.as_str()))?;
            let (_index, address) = wallet.issue_subaddress();
            slot.save(&self.xmr.vault)
                .map_err(|err| OrderError::Failed(err.to_string()))?;
            address.to_string()
        };
        let mut id = [0u8; 16];
        rand::RngCore::fill_bytes(
            &mut <rand::rngs::StdRng as rand::SeedableRng>::from_os_rng(),
            &mut id,
        );
        let mut value = json!({
            "rail": "xmr",
            "network": self.xmr.xmr_network().as_str(),
            "demo": true,
            "unsafe": true,
            "warning": XMR_ESCROW_WARNING,
            "id": id_hex(&id),
            "stage": "requested",
            "fundingPiconero": funding_piconero.to_string(),
            "fundingXmr": format_xmr(funding_piconero),
            "priceSats": total_sats,
            "satsPerXmr": sats_per_xmr,
            "moderatorFeePiconero": mod_record.filing_fee_piconero.to_string(),
            "moderatorRecord": hex(&mod_record.encode()),
            "moderator": mod_meta,
            "buyerPayout": buyer_payout,
            "signaturesRequired": 2,
            "confirmationsNeeded": CONFIRMATIONS,
            "safeToSend": false,
            "attempt": 0,
        });
        if let Some(mid) = mod_id {
            value["moderatorId"] = json!(hex(&mid));
        }
        if let Some(lid) = listing_id {
            value["listingId"] = json!(hex(&lid));
        }
        Ok(value)
    }

    pub(crate) fn request_xmr_terms(&self, order_id: &str, escrow: &mut Option<Value>) {
        let Some(ref mut info) = escrow else { return };
        let Some(id) = info["id"].as_str().and_then(parse_id) else { return };
        let seller = {
            let orders = self.orders();
            match orders.get(order_id) {
                Some(order) => order.seller.clone(),
                None => return,
            }
        };
        let result = (|| -> Result<Sent, String> {
            let vendor_url = self.vendor_url(&seller)?;
            let vendor_key = self
                .seller_mail_key(&seller).ok()
                .ok_or_else(|| format!("no mailbox key for {seller}"))?;
            let reply_url = self.escrow_reply_url(&id)?;
            let buyer_mail_key = self.buyer_mail_secret().public_key();
            let payout = info["buyerPayout"]
                .as_str()
                .ok_or("missing buyerPayout")?;
            let funding: u64 = info["fundingPiconero"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .ok_or("missing fundingPiconero")?;
            let mod_id = info["moderatorId"]
                .as_str()
                .and_then(|s| unhex(s).ok())
                .unwrap_or_default();
            let mod_record_hex = info["moderatorRecord"]
                .as_str()
                .ok_or("missing moderatorRecord")?;
            let mod_record_bytes = unhex(mod_record_hex)?;

            let record = json!({
                "version": RECORD_VERSION,
                "orderId": order_id,
                "seller": seller,
                "vendorUrl": vendor_url,
                "vendorMailKey": hex(vendor_key.as_bytes()),
                "buyerPayout": payout,
                "fundingPiconero": funding.to_string(),
                "moderatorRecord": mod_record_hex,
                "moderatorId": info["moderatorId"],
                "stage": "requested",
                "attempt": 0,
            });
            self.escrow.store.save(Role::XmrBuyer, &id_hex(&id), &record)?;

            let mail = Mail::new(
                Kind::XmrRequest,
                id,
                vec![
                    payout.as_bytes().to_vec(),
                    buyer_mail_key.as_bytes().to_vec(),
                    reply_url.into_bytes(),
                    funding.to_le_bytes().to_vec(),
                    mod_id,
                    mod_record_bytes,
                ],
            );
            self.send_mail(&vendor_url, &vendor_key, &mail)
        })();
        match result {
            Ok(Sent::Delivered) => {
                info["stage"] = json!("requested");
                info["lastRequestAt"] = json!(now_secs());
            }
            Ok(Sent::Queued(reason)) => {
                info["stage"] = json!("requested");
                info["deliveryNote"] = json!(reason);
            }
            Err(err) => {
                info["problem"] = json!(err);
            }
        }
        let updated = info.clone();
        let mut orders = self.orders();
        let _ = orders.update(order_id, |order| {
            order.escrow = Some(updated);
        });
    }

    pub(crate) fn xmr_buyer_mail(&self, mail: Mail) -> Result<(), String> {
        match mail.kind {
            Kind::XmrOffer => self.buyer_xmr_offer(mail),
            Kind::XmrReply => self.buyer_xmr_reply(mail),
            Kind::XmrVendorSpendReply => self.buyer_xmr_vendor_spend_reply(mail),
            Kind::XmrRuling => self.buyer_xmr_ruling(mail),
            Kind::XmrModSpendReply => self.buyer_xmr_mod_spend_reply(mail),
            other => Err(format!("buyer desk does not handle {other:?}")),
        }
    }

    fn buyer_xmr_offer(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(1)?;
        let params = EscrowParams::decode(&fields[0]).map_err(|err| format!("bad XMR offer params: {err}"))?;
        let mut rec = self
            .escrow
            .store
            .load(Role::XmrBuyer, &id_hex(&mail.escrow))?
            .ok_or("unknown XMR escrow")?;
        if rec["stage"].as_str() != Some("requested") {
            return Ok(());
        }
        let expected_payout = rec["buyerPayout"].as_str().ok_or("missing buyerPayout")?;
        if params.buyer_payout.to_string() != expected_payout {
            return Err("vendor offer changed buyer payout address".into());
        }
        let expected_funding: u64 = rec["fundingPiconero"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or("missing fundingPiconero")?;
        if params.funding_piconero != expected_funding {
            return Err("vendor offer changed funding amount".into());
        }
        let expected_mod_bytes = unhex(rec["moderatorRecord"].as_str().ok_or("missing moderatorRecord")?)?;
        if params.moderator.encode() != expected_mod_bytes {
            return Err("vendor offer changed moderator record".into());
        }
        let policy = self.xmr_escrow_policy();
        let expected_mod = openbazaar_xmr_escrow::ModeratorRecord::decode(&expected_mod_bytes).map_err(|e| e.to_string())?;
        let tip = self.xmr.chain().ok_or("Monero chain unavailable")?.tip()?;
        let (awaiting, open_msg) = BuyerSession::open(params.clone(), &expected_mod, &policy, tip)
            .map_err(|err| format!("XMR BuyerSession::open failed: {err}"))?;

        rec["stage"] = json!("opened");
        rec["awaitingSnap"] = json!(hex(&awaiting.encode_snapshot()));
        rec["createdHeight"] = json!(params.created_height);
        rec["fundingDeadlineHeight"] = json!(params.funding_deadline_height);
        rec["disputeDeadlineHeight"] = json!(params.dispute_deadline_height);
        self.escrow.store.save(Role::XmrBuyer, &id_hex(&mail.escrow), &rec)?;

        let vendor_url = rec["vendorUrl"].as_str().ok_or("missing vendorUrl")?;
        let vendor_key = key_bytes(&unhex(rec["vendorMailKey"].as_str().ok_or("missing vendorMailKey")?)?)?;
        let reply = Mail::new(Kind::XmrOpen, mail.escrow, vec![open_msg.encode()]);
        let _ = self.send_mail(vendor_url, &vendor_key, &reply)?;
        Ok(())
    }

    fn buyer_xmr_reply(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(1)?;
        let vendor_reply = VendorReply::decode(&fields[0]).map_err(|err| format!("bad VendorReply: {err}"))?;
        let mut rec = self
            .escrow
            .store
            .load(Role::XmrBuyer, &id_hex(&mail.escrow))?
            .ok_or("unknown XMR escrow")?;
        if rec["stage"].as_str() != Some("opened") {
            return Ok(());
        }
        let awaiting_bytes = unhex(rec["awaitingSnap"].as_str().ok_or("missing awaitingSnap")?)?;
        let awaiting = BuyerAwaitingReply::decode_snapshot(&awaiting_bytes)
            .map_err(|err| format!("corrupt BuyerAwaitingReply snapshot: {err}"))?;
        let (escrow, confirm) = awaiting
            .confirm(&vendor_reply)
            .map_err(|err| format!("XMR BuyerAwaitingReply::confirm failed: {err}"))?;

        let address = escrow.address().to_string();
        let funding_piconero = escrow.signed_terms().terms.params.funding_piconero;
        let uri = monero_uri(escrow.address(), funding_piconero);

        rec["stage"] = json!("awaiting_funding");
        rec["escrowSnap"] = json!(hex(&escrow.encode_snapshot()));
        rec["address"] = json!(address);
        rec["uri"] = json!(uri);
        rec.as_object_mut().map(|m| m.remove("awaitingSnap"));
        self.escrow.store.save(Role::XmrBuyer, &id_hex(&mail.escrow), &rec)?;

        if let Some(order_id) = rec["orderId"].as_str() {
            let payment = json!({
                "rail": "xmr",
                "network": self.xmr.xmr_network().as_str(),
                "subaddress": address,
                "amountPiconero": funding_piconero.to_string(),
                "amountXmr": format_xmr(funding_piconero),
                "uri": uri,
                "receivedPiconero": "0",
                "confirmations": 0,
                "confirmationsNeeded": CONFIRMATIONS,
                "watched": ["xmr-escrow"],
            });
            let created_h = escrow.signed_terms().terms.params.created_height;
            let fund_h = escrow.signed_terms().terms.params.funding_deadline_height;
            let disp_h = escrow.signed_terms().terms.params.dispute_deadline_height;
            let mut orders = self.orders();
            let _ = orders.update(order_id, |order| {
                order.status = AWAITING_FUNDING.to_string();
                order.payment = Some(payment);
                if let Some(ref mut e) = order.escrow {
                    e["stage"] = json!("awaiting_funding");
                    e["address"] = json!(address);
                    e["uri"] = json!(uri);
                    e["safeToSend"] = json!(true);
                    e["createdHeight"] = json!(created_h);
                    e["fundingDeadlineHeight"] = json!(fund_h);
                    e["disputeDeadlineHeight"] = json!(disp_h);
                }
            });
        }

        let vendor_url = rec["vendorUrl"].as_str().ok_or("missing vendorUrl")?;
        let vendor_key = key_bytes(&unhex(rec["vendorMailKey"].as_str().ok_or("missing vendorMailKey")?)?)?;
        let msg = Mail::new(Kind::XmrConfirm, mail.escrow, vec![confirm.encode()]);
        let _ = self.send_mail(vendor_url, &vendor_key, &msg)?;
        Ok(())
    }

    pub(crate) fn poll_xmr_buyer_escrows(&self) {
        let Some(chain) = self.xmr.chain().cloned() else { return };
        for (id_str, _rec) in self.escrow.store.list(Role::XmrBuyer) {
            if let Some(id) = parse_id(&id_str) {
                let _ = self.scan_xmr_buyer_escrow(&id, chain.as_ref());
            }
        }
    }

    pub(crate) fn scan_xmr_buyer_escrow(
        &self,
        id: &EscrowId,
        chain: &dyn openbazaar_xmr::XmrChain,
    ) -> Result<bool, String> {
        let Some(mut rec) = self.escrow.store.load(Role::XmrBuyer, &id_hex(id))? else {
            return Ok(false);
        };
        let stage = rec["stage"].as_str().unwrap_or_default();
        if stage != "awaiting_funding" {
            return Ok(stage == "funded");
        }
        let Some(snap_hex) = rec["escrowSnap"].as_str() else {
            return Ok(false);
        };
        let escrow = BuyerEscrow::decode_snapshot(&unhex(snap_hex)?).map_err(|e| e.to_string())?;
        match escrow.scan_funding(chain) {
            Ok(scan) => {
                rec["stage"] = json!("funded");
                rec["receivedPiconero"] = json!(scan.total_piconero.to_string());
                rec["fundingHeight"] = json!(scan.first_height);
                rec["fundingId"] = json!(hex(&scan.funding_id));
                self.escrow.store.save(Role::XmrBuyer, &id_hex(id), &rec)?;
                if let Some(order_id) = rec["orderId"].as_str() {
                    let mut orders = self.orders();
                    let _ = orders.update(order_id, |order| {
                        order.status = FUNDED.to_string();
                        if let Some(ref mut p) = order.payment {
                            p["receivedPiconero"] = json!(scan.total_piconero.to_string());
                            p["confirmations"] = json!(scan.tip.saturating_sub(scan.first_height) + 1);
                        }
                        if let Some(ref mut e) = order.escrow {
                            e["stage"] = json!("funded");
                            e["receivedPiconero"] = json!(scan.total_piconero.to_string());
                            e["fundingHeight"] = json!(scan.first_height);
                        }
                    });
                }
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    pub(crate) fn find_xmr_buyer_escrow(&self, order_id: &str) -> Option<EscrowId> {
        let orders = self.orders();
        let order = orders.get(order_id)?;
        let escrow = order.escrow.as_ref()?;
        if escrow["rail"].as_str() != Some("xmr") {
            return None;
        }
        escrow["id"].as_str().and_then(parse_id)
    }

    /// Buyer cooperative release (POST /orders/:id/release) paying the vendor.
    pub(crate) fn release_xmr_escrow(&self, order_id: &str, id: EscrowId) -> Result<Value, PayError> {
        if self.network != NetworkMode::Testnet4 {
            return Err(PayError::Invalid(ESCROW_MAINNET_REFUSAL.into()));
        }
        self.lock.spend_key()?;
        let chain = self.xmr_chain_or_refuse()?;
        let lock = self.escrow.locks.get(&id);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrBuyer, &id_hex(&id))
            .map_err(PayError::Failed)?
            .ok_or(PayError::NotFound)?;
        let snap_hex = rec["escrowSnap"]
            .as_str()
            .ok_or_else(|| PayError::Conflict("Escrow setup is not complete yet.".into()))?;
        let escrow = BuyerEscrow::decode_snapshot(&unhex(snap_hex).map_err(PayError::Failed)?)
            .map_err(|e| PayError::Failed(e.to_string()))?;
        let funding = escrow
            .scan_funding(chain.as_ref())
            .map_err(|e| PayError::Conflict(format!("Escrow is not confirmed funded yet: {e}")))?;

        let attempt = rec["attempt"].as_u64().unwrap_or(0) as u32 + 1;
        let proposal = escrow
            .propose_spend(&funding, Party::Vendor, attempt, chain.as_ref())
            .map_err(|e| PayError::Chain(format!("Could not build Monero release spend: {e}")))?;
        let (awaiting_pre, pre_msg) = escrow
            .start_spend(&funding, &proposal, Party::Vendor, VENDOR_PARTICIPANT)
            .map_err(|e| PayError::Failed(e.to_string()))?;

        self.xmr_escrow_desk()
            .buyer_pre
            .insert(id, (awaiting_pre, Party::Vendor, attempt));

        rec["stage"] = json!("releasing");
        rec["attempt"] = json!(attempt);
        self.escrow
            .store
            .save(Role::XmrBuyer, &id_hex(&id), &rec)
            .map_err(PayError::Failed)?;

        let vendor_url = rec["vendorUrl"]
            .as_str()
            .ok_or_else(|| PayError::Failed("missing vendorUrl".into()))?;
        let vendor_key = key_bytes(
            &unhex(
                rec["vendorMailKey"]
                    .as_str()
                    .ok_or_else(|| PayError::Failed("missing vendorMailKey".into()))?,
            )
            .map_err(PayError::Failed)?,
        )
        .map_err(PayError::Failed)?;
        let mail = Mail::new(
            Kind::XmrBuyerSpendPropose,
            id,
            vec![
                vec![Party::Vendor as u8],
                proposal.encode(),
                pre_msg.encode(),
            ],
        );
        self.send_mail(vendor_url, &vendor_key, &mail)
            .map_err(PayError::Failed)?;

        {
            let mut orders = self.orders();
            let _ = orders.update(order_id, |order| {
                if let Some(ref mut e) = order.escrow {
                    e["stage"] = json!("releasing");
                }
            });
        }

        Ok(json!({
            "id": order_id,
            "escrowId": id_hex(&id),
            "rail": "xmr",
            "stage": "releasing",
            "attempt": attempt,
        }))
    }

    fn buyer_xmr_vendor_spend_reply(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(3)?;
        let attempt = u32::from_le_bytes(fields[0].as_slice().try_into().map_err(|_| "bad attempt")?);
        let v_pre = SpendPreprocess::decode(&fields[1]).map_err(|e| format!("bad vendor preprocess: {e}"))?;
        let v_share = SpendShare::decode(&fields[2]).map_err(|e| format!("bad vendor share: {e}"))?;

        let (awaiting_pre, winner, expected_attempt) = self
            .xmr_escrow_desk()
            .buyer_pre
            .remove(&mail.escrow)
            .ok_or("no in-memory FROSTLASS release session (restart and retry release)")?;
        if attempt != expected_attempt {
            return Err(format!("stale spend attempt {attempt} != {expected_attempt}"));
        }
        let (awaiting_share, b_share) = awaiting_pre.sign(&v_pre).map_err(|e| e.to_string())?;
        let tx = awaiting_share.complete(&v_share).map_err(|e| e.to_string())?;
        let txid = hex(&tx.hash());

        let chain = self
            .xmr
            .chain()
            .cloned()
            .ok_or_else(|| "Monero chain unavailable".to_string())?;
        chain.publish(&tx)?;

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrBuyer, &id_hex(&mail.escrow))?
            .ok_or("unknown XMR escrow")?;
        rec["stage"] = json!("released");
        rec["releaseTxid"] = json!(txid);
        rec["winner"] = json!(party_str(winner));
        self.escrow.store.save(Role::XmrBuyer, &id_hex(&mail.escrow), &rec)?;

        if let Some(order_id) = rec["orderId"].as_str() {
            let mut orders = self.orders();
            let _ = orders.update(order_id, |order| {
                order.status = SETTLED.to_string();
                if let Some(ref mut e) = order.escrow {
                    e["stage"] = json!("released");
                    e["releaseTxid"] = json!(txid);
                    e["winner"] = json!(party_str(winner));
                }
            });
        }

        let vendor_url = rec["vendorUrl"].as_str().ok_or("missing vendorUrl")?;
        let vendor_key = key_bytes(&unhex(rec["vendorMailKey"].as_str().ok_or("missing vendorMailKey")?)?)?;
        let notify = Mail::new(
            Kind::XmrBuyerSpendShare,
            mail.escrow,
            vec![
                attempt.to_le_bytes().to_vec(),
                b_share.encode(),
                tx.hash().to_vec(),
            ],
        );
        let _ = self.send_mail(vendor_url, &vendor_key, &notify)?;
        Ok(())
    }

    /// Buyer opens a dispute (POST /orders/:id/dispute).
    pub(crate) fn dispute_xmr_escrow(
        &self,
        order_id: &str,
        id: EscrowId,
        body: &Value,
    ) -> Result<Value, PayError> {
        if self.network != NetworkMode::Testnet4 {
            return Err(PayError::Invalid(ESCROW_MAINNET_REFUSAL.into()));
        }
        self.lock.spend_key()?;
        let chain = self.xmr_chain_or_refuse()?;
        let memo = body["reason"]
            .as_str()
            .or_else(|| body["memo"].as_str())
            .unwrap_or("Buyer opened a dispute.")
            .trim();
        let lock = self.escrow.locks.get(&id);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrBuyer, &id_hex(&id))
            .map_err(PayError::Failed)?
            .ok_or(PayError::NotFound)?;
        let snap_hex = rec["escrowSnap"]
            .as_str()
            .ok_or_else(|| PayError::Conflict("Escrow setup is not complete yet.".into()))?;
        let escrow = BuyerEscrow::decode_snapshot(&unhex(snap_hex).map_err(PayError::Failed)?)
            .map_err(|e| PayError::Failed(e.to_string()))?;
        let funding = escrow
            .scan_funding(chain.as_ref())
            .map_err(|e| PayError::Conflict(format!("Escrow is not confirmed funded yet: {e}")))?;
        let letter = escrow
            .build_dispute_letter(&funding, memo.as_bytes())
            .map_err(|e| PayError::Failed(format!("Could not build Monero dispute letter: {e}")))?;

        let (mod_url, mod_mail_key) = self.xmr_moderator_destination(&rec).map_err(PayError::Failed)?;
        let buyer_mail_key = self.buyer_mail_secret().public_key();
        let reply_url = self.escrow_reply_url(&id).map_err(PayError::Failed)?;

        let mail = Mail::new(
            Kind::XmrDispute,
            id,
            vec![
                letter,
                buyer_mail_key.as_bytes().to_vec(),
                reply_url.into_bytes(),
                rec["seller"].as_str().unwrap_or_default().as_bytes().to_vec(),
            ],
        );
        self.send_mail(&mod_url, &mod_mail_key, &mail)
            .map_err(PayError::Failed)?;

        rec["stage"] = json!("disputed");
        rec["disputeReason"] = json!(memo);
        rec["moderatorUrl"] = json!(mod_url);
        rec["moderatorMailKey"] = json!(hex(mod_mail_key.as_bytes()));
        self.escrow
            .store
            .save(Role::XmrBuyer, &id_hex(&id), &rec)
            .map_err(PayError::Failed)?;

        {
            let mut orders = self.orders();
            let _ = orders.update(order_id, |order| {
                order.status = "Disputed".to_string();
                if let Some(ref mut e) = order.escrow {
                    e["stage"] = json!("disputed");
                    e["disputeReason"] = json!(memo);
                }
            });
        }

        Ok(json!({
            "id": order_id,
            "escrowId": id_hex(&id),
            "rail": "xmr",
            "stage": "disputed",
        }))
    }

    fn buyer_xmr_ruling(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(1)?;
        let ruling = ModeratorRuling::decode(&fields[0]).map_err(|e| format!("bad XMR ruling: {e}"))?;
        ruling.verify().map_err(|e| format!("invalid XMR ruling signature: {e}"))?;

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrBuyer, &id_hex(&mail.escrow))?
            .ok_or("unknown XMR escrow")?;
        let snap_hex = rec["escrowSnap"].as_str().ok_or("missing escrowSnap")?;
        let escrow = BuyerEscrow::decode_snapshot(&unhex(snap_hex)?).map_err(|e| e.to_string())?;
        if ruling.terms_digest != escrow.signed_terms().digest() {
            return Err("ruling terms digest does not match this escrow".into());
        }
        if ruling.ruling_key != escrow.signed_terms().terms.params.moderator.ruling_key {
            return Err("ruling was signed by the wrong moderator key".into());
        }

        rec["ruling"] = json!(hex(&fields[0]));
        rec["winner"] = json!(party_str(ruling.winner));

        if ruling.winner == Party::Buyer {
            let chain = self.xmr.chain().cloned().ok_or("Monero chain unavailable")?;
            let funding = escrow.scan_funding(chain.as_ref()).map_err(|e| e.to_string())?;
            let attempt = rec["attempt"].as_u64().unwrap_or(0) as u32 + 1;
            let proposal = escrow
                .propose_spend(&funding, Party::Buyer, attempt, chain.as_ref())
                .map_err(|e| e.to_string())?;
            let (awaiting_pre, pre_msg) = escrow
                .start_spend(&funding, &proposal, Party::Buyer, MODERATOR_PARTICIPANT)
                .map_err(|e| e.to_string())?;
            self.xmr_escrow_desk()
                .buyer_pre
                .insert(mail.escrow, (awaiting_pre, Party::Buyer, attempt));

            rec["stage"] = json!("claiming_ruling");
            rec["attempt"] = json!(attempt);
            self.escrow.store.save(Role::XmrBuyer, &id_hex(&mail.escrow), &rec)?;

            let (mod_url, mod_mail_key) = self.xmr_moderator_destination(&rec)?;
            let spend_mail = Mail::new(
                Kind::XmrBuyerModSpend,
                mail.escrow,
                vec![proposal.encode(), pre_msg.encode()],
            );
            let _ = self.send_mail(&mod_url, &mod_mail_key, &spend_mail)?;
        } else {
            rec["stage"] = json!("ruled_vendor");
            self.escrow.store.save(Role::XmrBuyer, &id_hex(&mail.escrow), &rec)?;
        }

        if let Some(order_id) = rec["orderId"].as_str() {
            let stage = rec["stage"].as_str().unwrap_or("ruled").to_string();
            let mut orders = self.orders();
            let _ = orders.update(order_id, |order| {
                order.status = if ruling.winner == Party::Buyer {
                    "Ruled for buyer".to_string()
                } else {
                    "Ruled for seller".to_string()
                };
                if let Some(ref mut e) = order.escrow {
                    e["stage"] = json!(stage);
                    e["winner"] = json!(party_str(ruling.winner));
                }
            });
        }
        Ok(())
    }

    fn buyer_xmr_mod_spend_reply(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(3)?;
        let attempt = u32::from_le_bytes(fields[0].as_slice().try_into().map_err(|_| "bad attempt")?);
        let m_pre = SpendPreprocess::decode(&fields[1]).map_err(|e| format!("bad mod preprocess: {e}"))?;
        let m_share = SpendShare::decode(&fields[2]).map_err(|e| format!("bad mod share: {e}"))?;

        let (awaiting_pre, winner, expected_attempt) = self
            .xmr_escrow_desk()
            .buyer_pre
            .remove(&mail.escrow)
            .ok_or("no in-memory FROSTLASS moderator spend session")?;
        if attempt != expected_attempt || winner != Party::Buyer {
            return Err("unexpected moderator spend reply".into());
        }
        let (awaiting_share, _b_share) = awaiting_pre.sign(&m_pre).map_err(|e| e.to_string())?;
        let tx = awaiting_share.complete(&m_share).map_err(|e| e.to_string())?;
        let txid = hex(&tx.hash());

        let chain = self.xmr.chain().cloned().ok_or("Monero chain unavailable")?;
        chain.publish(&tx)?;

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrBuyer, &id_hex(&mail.escrow))?
            .ok_or("unknown XMR escrow")?;
        rec["stage"] = json!("refunded");
        rec["settlementTxid"] = json!(txid);
        self.escrow.store.save(Role::XmrBuyer, &id_hex(&mail.escrow), &rec)?;

        if let Some(order_id) = rec["orderId"].as_str() {
            let mut orders = self.orders();
            let _ = orders.update(order_id, |order| {
                order.status = SETTLED.to_string();
                if let Some(ref mut e) = order.escrow {
                    e["stage"] = json!("refunded");
                    e["settlementTxid"] = json!(txid);
                    e["winner"] = json!("buyer");
                }
            });
        }
        Ok(())
    }

    pub(crate) fn xmr_moderator_destination(&self, rec: &Value) -> Result<(String, tormail::StoreKey), String> {
        if let Some(id_hex_str) = rec["moderatorId"].as_str() {
            let id = crate::stores::unhex32(id_hex_str).ok_or("bad moderatorId")?;
            let known = self
                .known_moderator(&id)
                .ok_or("this node has no profile for the order's moderator")?;
            let key = key_bytes(&known.profile.profile.mailbox_key)?;
            return Ok((known.profile.profile.address, key));
        }
        let url = self
            .escrow
            .config
            .moderator_url
            .clone()
            .ok_or("No built-in moderator URL is configured on this node.")?;
        Ok((url, crate::escrow_fixture::moderator_mail_key()))
    }
}