//! Monero 2-of-3 FROSTLASS escrow integration for ob-node.
//!
//! Mainnet is strictly refused by default (ESCROW_MAINNET_REFUSAL), matching
//! Bitcoin escrow until crates/xmr-escrow completes an external cryptographic
//! review. On NetworkMode::Testnet4 (where Monero runs on stagenet), buyers,
//! sellers, and moderators can open, fund, cooperatively release/refund, and
//! dispute Monero escrows over /escrow/mail.
//!
//! Nonce safety: FROSTLASS in-flight signing states (SpendAwaitingPreprocess
//! and SpendAwaitingShare) are kept strictly in memory and never persisted
//! to disk. Durable snapshots are sealed under the node vault key in
//! escrow/xmr-{buyer,vendor,moderator}/.

pub(crate) mod buyer;
pub(crate) mod moderator;
pub(crate) mod vendor;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::MutexGuard;

use openbazaar_xmr::amount::format_xmr;
use openbazaar_xmr::MoneroAddress;
use openbazaar_xmr_escrow::{
    ModeratorKeys, ModeratorRecord, Party, Policy, SpendAwaitingPreprocess, SpendAwaitingShare,
};
use serde_json::{json, Value};

use crate::escrow_mail::{hex, EscrowId};
use crate::instructions::ESCROW_MAINNET_REFUSAL;
use crate::network::NetworkMode;
use crate::{Node, OrderError};

pub(crate) const XMR_ESCROW_WARNING: &str =
    "Experimental Monero 2-of-3 FROSTLASS escrow on stagenet. There is no automatic timeout refund: if both the seller and the moderator disappear permanently, escrowed XMR stays locked until 2 of 3 return.";

const BUILTIN_XMR_MOD_SEED: &[u8] = b"openbazaar-builtin-testnet4-xmr-moderator-v1";

/// Fast policy for local regtest / integration tests when OB_XMR_ESCROW_FAST=1
/// is set on Testnet4, so testers do not wait 360 blocks (~12h) to test disputes.
pub(crate) fn fast_test_policy() -> Policy {
    Policy {
        min_funding_piconero: 1_000_000,
        min_funding_window: 12,
        min_delivery_window: 24,
        max_lifetime: 500,
        max_spend_fee_piconero: 50_000_000_000,
        fcmp_fork_height: None,
        fcmp_safety_margin: 0,
    }
}

pub(crate) fn default_xmr_policy() -> Policy {
    if std::env::var("OB_XMR_ESCROW_FAST").ok().as_deref() == Some("1") {
        fast_test_policy()
    } else {
        Policy::default()
    }
}

pub(crate) fn builtin_xmr_moderator_keys() -> ModeratorKeys {
    ModeratorKeys::from_seed(BUILTIN_XMR_MOD_SEED).expect("builtin XMR moderator keys")
}

pub(crate) fn builtin_xmr_moderator_record(policy: Policy) -> ModeratorRecord {
    builtin_xmr_moderator_keys()
        .record(0, policy)
        .expect("builtin XMR moderator record")
}

/// In-memory FROSTLASS nonce machines (never written to disk).
#[derive(Default)]
pub(crate) struct XmrEscrowDesk {
    pub(crate) policy_override: Option<Policy>,
    pub(crate) buyer_pre: HashMap<EscrowId, (SpendAwaitingPreprocess, Party, u32)>,
    pub(crate) vendor_pre: HashMap<EscrowId, (SpendAwaitingPreprocess, Party, u32)>,
    pub(crate) buyer_share: HashMap<EscrowId, (SpendAwaitingShare, Party, u32)>,
    pub(crate) vendor_share: HashMap<EscrowId, (SpendAwaitingShare, Party, u32)>,
    pub(crate) mod_share: HashMap<EscrowId, (SpendAwaitingShare, u32)>,
}

pub(crate) fn party_str(party: Party) -> &'static str {
    match party {
        Party::Buyer => "buyer",
        Party::Vendor => "vendor",
    }
}

pub(crate) fn parse_party(text: &str) -> Option<Party> {
    match text {
        "buyer" => Some(Party::Buyer),
        "vendor" | "seller" => Some(Party::Vendor),
        _ => None,
    }
}

pub(crate) fn parse_xmr_address(text: &str, expected: openbazaar_xmr::XmrNetwork) -> Result<MoneroAddress, String> {
    MoneroAddress::from_str(expected.address_network(), text).map_err(|err| format!("bad Monero address: {err}"))
}

pub(crate) fn xmr_escrow_record_value(record: &ModeratorRecord) -> Value {
    json!({
        "supported": true,
        "rulingKey": hex(&record.ruling_key),
        "encryptionKey": hex(&record.encryption_key),
        "filingFeePiconero": record.filing_fee_piconero.to_string(),
        "filingFeeXmr": format_xmr(record.filing_fee_piconero),
        "record": hex(&record.encode()),
    })
}

impl Node {
    pub(crate) fn xmr_escrow_desk(&self) -> MutexGuard<'_, XmrEscrowDesk> {
        self.escrow
            .xmr
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn xmr_escrow_policy(&self) -> Policy {
        self.xmr_escrow_desk()
            .policy_override
            .unwrap_or_else(default_xmr_policy)
    }

    pub fn set_xmr_escrow_policy(&self, policy: Policy) {
        self.xmr_escrow_desk().policy_override = Some(policy);
    }

    /// True only on testnet4/stagenet when Monero is enabled and has a chain backend.
    /// Mainnet stays strictly off by default.
    pub(crate) fn xmr_escrow_allowed(&self) -> bool {
        self.network == NetworkMode::Testnet4 && self.monero_on() && self.xmr.chain().is_some()
    }

    pub(crate) fn require_xmr_escrow_allowed(&self) -> Result<(), OrderError> {
        if self.network != NetworkMode::Testnet4 {
            return Err(OrderError::Invalid(ESCROW_MAINNET_REFUSAL));
        }
        if !self.monero_on() || self.xmr.chain().is_none() {
            return Err(OrderError::Invalid("Monero is off on this node. Configure --xmr-daemon for stagenet first."));
        }
        Ok(())
    }

    pub(crate) fn own_xmr_moderator_keys(&self) -> Result<ModeratorKeys, String> {
        let wallet = self.buyer_wallet();
        let seed = self
            .spend_seed(&wallet)
            .map_err(|_| "the wallet is locked".to_string())?;
        ModeratorKeys::from_seed(&*seed.moderator_seed()).map_err(|err| err.to_string())
    }

    pub(crate) fn own_xmr_moderator_record(&self) -> Option<ModeratorRecord> {
        if !self.escrow.config.moderates || self.network != NetworkMode::Testnet4 {
            return None;
        }
        if let Some(bytes) = self.own_moderator_xmr_record_bytes() {
            if let Ok(rec) = ModeratorRecord::decode(&bytes) {
                return Some(rec);
            }
        }
        let keys = self.own_xmr_moderator_keys().ok()?;
        keys.record(0, self.xmr_escrow_policy()).ok()
    }

    pub(crate) fn resolve_xmr_moderator(
        &self,
        seller: &str,
        chosen: Option<[u8; 32]>,
    ) -> Result<(ModeratorRecord, Value, Option<[u8; 32]>), OrderError> {
        let profile = self.checkout_moderator(seller, chosen)?;
        let (_, meta) = self
            .order_moderator(profile.as_ref())
            .map_err(OrderError::Failed)?;
        match profile {
            None => {
                let record = builtin_xmr_moderator_record(self.xmr_escrow_policy());
                Ok((record, meta, None))
            }
            Some(prof) => {
                let id = prof.id();
                let record = self
                    .known_moderator(&id)
                    .and_then(|known| known.xmr_record)
                    .and_then(|bytes| ModeratorRecord::decode(&bytes).ok())
                    .ok_or(OrderError::Invalid(
                        "That moderator does not advertise Monero escrow support.",
                    ))?;
                Ok((record, meta, Some(id)))
            }
        }
    }

    pub fn poll_xmr_escrows(&self) {
        if !self.xmr_escrow_allowed() {
            return;
        }
        self.poll_xmr_buyer_escrows();
        self.poll_xmr_vendor_escrows();
    }
}