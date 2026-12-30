//! Moderator-side Monero 2-of-3 FROSTLASS dispute verification, ruling, and co-signing.

use openbazaar_xmr::amount::format_xmr;
use openbazaar_xmr_escrow::{
    Error as XmrEscrowError, Moderator, ModeratorCase, ModeratorKeys, ModeratorRecord,
    ModeratorRuledCase, Party, SpendPreprocess, SpendProposal,
};
use serde_json::{json, Value};

use super::{builtin_xmr_moderator_keys, builtin_xmr_moderator_record, parse_party, party_str};
use crate::escrow_mail::{hex, id_hex, key_bytes, parse_id, unhex, EscrowId, Kind, Mail, RETRY_LATER};
use crate::escrow_outbox::now_secs;
use crate::escrow_store::{Role, RECORD_VERSION};
use crate::instructions::ESCROW_MAINNET_REFUSAL;
use crate::network::NetworkMode;
use crate::pay_order::PayError;
use crate::Node;

impl Node {
    pub(crate) fn xmr_moderator_mail(&self, mail: Mail) -> Result<(), String> {
        match mail.kind {
            Kind::XmrDispute | Kind::XmrVendorDispute => self.moderator_xmr_dispute(mail),
            Kind::XmrBuyerModSpend | Kind::XmrVendorModSpend => self.moderator_xmr_cosign(mail),
            other => Err(format!("moderator desk does not handle {other:?}")),
        }
    }

    fn moderator_xmr_key_candidates(&self) -> Vec<(ModeratorKeys, ModeratorRecord, bool)> {
        let mut out = Vec::new();
        let policy = self.xmr_escrow_policy();
        if let Ok(keys) = self.own_xmr_moderator_keys() {
            if let Some(record) = self.own_xmr_moderator_record() {
                out.push((keys, record, false));
            } else if let Ok(record) = keys.record(0, policy) {
                out.push((keys, record, false));
            }
        }
        out.push((
            builtin_xmr_moderator_keys(),
            builtin_xmr_moderator_record(policy),
            true,
        ));
        out
    }

    fn moderator_xmr_dispute(&self, mail: Mail) -> Result<(), String> {
        if self.network != NetworkMode::Testnet4 {
            return Err(ESCROW_MAINNET_REFUSAL.into());
        }
        let chain = self
            .xmr
            .chain()
            .cloned()
            .ok_or_else(|| format!("{RETRY_LATER}Monero daemon not configured on moderator"))?;
        let fields = mail.fields(4)?;
        let letter_bytes = &fields[0];
        let filer_mail_key = key_bytes(&fields[1])?;
        let filer_reply_url = std::str::from_utf8(&fields[2]).map_err(|_| "bad filer reply url")?;
        let seller = std::str::from_utf8(&fields[3]).unwrap_or_default().to_string();

        let candidates = self.moderator_xmr_key_candidates();
        let mut last_err = String::from("no moderator key matched");
        let mut verified: Option<(ModeratorCase, bool)> = None;
        for (keys, record, is_builtin) in &candidates {
            match Moderator::verify_letter(keys, record, letter_bytes, chain.as_ref()) {
                Ok(case) => {
                    verified = Some((case, *is_builtin));
                    break;
                }
                Err(XmrEscrowError::FundingWindowOpen) => {
                    return Err(format!(
                        "{RETRY_LATER}funding window still open; will verify once chain tip passes deadline"
                    ));
                }
                Err(err) => {
                    last_err = err.to_string();
                }
            }
        }
        let (case, is_builtin) = verified.ok_or(last_err)?;

        let claimant = case.claimant();
        let funding_piconero = case.funding().total_piconero;
        let memo = String::from_utf8_lossy(case.memo()).into_owned();
        let terms_digest = hex(&case.ruling_key().terms_digest);

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrModerator, &id_hex(&mail.escrow))?
            .unwrap_or_else(|| {
                json!({
                    "version": RECORD_VERSION,
                    "id": id_hex(&mail.escrow),
                    "rail": "xmr",
                    "created": now_secs(),
                    "seller": seller,
                    "builtIn": is_builtin,
                    "termsDigest": terms_digest,
                    "fundingPiconero": funding_piconero.to_string(),
                    "fundingXmr": format_xmr(funding_piconero),
                    "ruled": false,
                })
            });

        let claimant_key = party_str(claimant);
        rec[format!("{claimant_key}ReplyUrl")] = json!(filer_reply_url);
        rec[format!("{claimant_key}MailKey")] = json!(hex(filer_mail_key.as_bytes()));
        rec[format!("{claimant_key}Memo")] = json!(memo);
        rec["claimant"] = json!(claimant_key);
        rec["memo"] = json!(memo);
        rec["caseSnap"] = json!(hex(&case.encode_snapshot()));

        self.escrow.store.save(Role::XmrModerator, &id_hex(&mail.escrow), &rec)?;
        Ok(())
    }

    pub(crate) fn has_xmr_dispute(&self, id: &str) -> Option<EscrowId> {
        let eid = parse_id(id)?;
        if self.escrow.store.load(Role::XmrModerator, &id_hex(&eid)).ok()?.is_some() {
            Some(eid)
        } else {
            None
        }
    }

    pub(crate) fn xmr_disputes_values(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for (id_str, rec) in self.escrow.store.list(Role::XmrModerator) {
            let claimant = rec["claimant"].as_str().unwrap_or("buyer");
            let ruled = rec["ruled"].as_bool().unwrap_or(false);
            let winner = rec["winner"].as_str();
            out.push(json!({
                "id": id_str,
                "rail": "xmr",
                "favors": claimant,
                "seller": rec["seller"],
                "created": rec["created"],
                "fundingPiconero": rec["fundingPiconero"],
                "fundingXmr": rec["fundingXmr"],
                "fundingSats": 0,
                "reason": rec["memo"],
                "termsDigest": rec["termsDigest"],
                "ruled": ruled,
                "winner": winner,
                "denied": false,
                "builtIn": rec["builtIn"],
            }));
        }
        out
    }

    /// Rule on an XMR dispute (POST /moderator/disputes/:id/rule).
    pub(crate) fn rule_xmr_dispute(&self, id: EscrowId, body: &Value) -> Result<Value, PayError> {
        if self.network != NetworkMode::Testnet4 {
            return Err(PayError::Invalid(ESCROW_MAINNET_REFUSAL.into()));
        }
        let lock = self.escrow.locks.get(&id);
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());

        let mut rec = self
            .escrow
            .store
            .load(Role::XmrModerator, &id_hex(&id))
            .map_err(PayError::Failed)?
            .ok_or(PayError::NotFound)?;

        let favor_str = body["favor"]
            .as_str()
            .or_else(|| body["favors"].as_str())
            .or_else(|| body["winner"].as_str())
            .or_else(|| rec["claimant"].as_str())
            .ok_or_else(|| PayError::Invalid("Specify favor: buyer or vendor.".into()))?;
        let winner = parse_party(favor_str)
            .ok_or_else(|| PayError::Invalid("favor must be buyer or vendor.".into()))?;

        if rec["ruled"].as_bool() == Some(true) {
            return Err(PayError::Conflict("This Monero dispute has already been ruled.".into()));
        }

        let is_builtin = rec["builtIn"].as_bool().unwrap_or(false);
        let keys = if is_builtin {
            builtin_xmr_moderator_keys()
        } else {
            self.lock.spend_key()?;
            self.own_xmr_moderator_keys().map_err(PayError::Failed)?
        };

        let case_hex = rec["caseSnap"]
            .as_str()
            .ok_or_else(|| PayError::Failed("missing XMR case snapshot".into()))?;
        let case = ModeratorCase::decode_snapshot(&unhex(case_hex).map_err(PayError::Failed)?)
            .map_err(|e| PayError::Failed(e.to_string()))?;

        let (ruled_case, ruling) = case
            .rule(&keys, winner, &self.escrow.rulings)
            .map_err(|e| match e {
                XmrEscrowError::AlreadyRuled => {
                    PayError::Conflict("Another ruling was already recorded for this escrow.".into())
                }
                other => PayError::Failed(other.to_string()),
            })?;

        let ruling_bytes = ruling.encode();
        rec["ruled"] = json!(true);
        rec["winner"] = json!(party_str(winner));
        rec["ruledAt"] = json!(now_secs());
        rec["ruling"] = json!(hex(&ruling_bytes));
        rec["ruledSnap"] = json!(hex(&ruled_case.encode_snapshot()));
        self.escrow
            .store
            .save(Role::XmrModerator, &id_hex(&id), &rec)
            .map_err(PayError::Failed)?;

        let mail = Mail::new(Kind::XmrRuling, id, vec![ruling_bytes]);
        for party_key in ["buyer", "vendor"] {
            if let (Some(url), Some(key_hex)) = (
                rec[format!("{party_key}ReplyUrl")].as_str(),
                rec[format!("{party_key}MailKey")].as_str(),
            ) {
                if let Ok(key_raw) = unhex(key_hex) {
                    if let Ok(key) = key_bytes(&key_raw) {
                        let _ = self.send_mail(url, &key, &mail);
                    }
                }
            }
        }

        Ok(json!({
            "id": id_hex(&id),
            "rail": "xmr",
            "ruled": true,
            "winner": party_str(winner),
        }))
    }

    fn moderator_xmr_cosign(&self, mail: Mail) -> Result<(), String> {
        let fields = mail.fields(2)?;
        let proposal = SpendProposal::decode(&fields[0]).map_err(|e| format!("bad SpendProposal: {e}"))?;
        let winner_pre = SpendPreprocess::decode(&fields[1]).map_err(|e| format!("bad winner preprocess: {e}"))?;

        let rec = self
            .escrow
            .store
            .load(Role::XmrModerator, &id_hex(&mail.escrow))?
            .ok_or("unknown XMR moderator case")?;
        let ruled_hex = rec["ruledSnap"]
            .as_str()
            .ok_or("case has not been ruled yet")?;
        let ruled = ModeratorRuledCase::decode_snapshot(&unhex(ruled_hex)?)
            .map_err(|e| e.to_string())?;

        let expected_kind = match ruled.winner() {
            Party::Buyer => Kind::XmrBuyerModSpend,
            Party::Vendor => Kind::XmrVendorModSpend,
        };
        if mail.kind != expected_kind {
            return Err("spend proposal came from the losing party".into());
        }

        let (m_awaiting_pre, m_pre) = ruled
            .cosign_spend(&proposal)
            .map_err(|e| format!("moderator cosign_spend failed: {e}"))?;
        let (_m_awaiting_share, m_share) = m_awaiting_pre
            .sign(&winner_pre)
            .map_err(|e| format!("moderator FROSTLASS sign failed: {e}"))?;

        let party_key = party_str(ruled.winner());
        let reply_url = rec[format!("{party_key}ReplyUrl")]
            .as_str()
            .ok_or("missing winner reply URL")?;
        let reply_key = key_bytes(&unhex(
            rec[format!("{party_key}MailKey")]
                .as_str()
                .ok_or("missing winner mail key")?,
        )?)?;

        let reply = Mail::new(
            Kind::XmrModSpendReply,
            mail.escrow,
            vec![
                proposal.attempt.to_le_bytes().to_vec(),
                m_pre.encode(),
                m_share.encode(),
            ],
        );
        let _ = self.send_mail(reply_url, &reply_key, &reply)?;
        Ok(())
    }
}