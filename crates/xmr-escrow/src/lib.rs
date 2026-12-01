//! Offline-moderator 2-of-3 FROSTLASS multisig escrow for Monero.
//!
//! # Architecture
//!
//! Unlike Bitcoin (`openbazaar-escrow`), Monero has no pre-confirmation outpoint
//! and no transaction-level `nLockTime`, so presigned timelocked refunds are not
//! possible. Instead, buyer (`1`), vendor (`2`), and moderator (`3`) hold shares
//! of a 2-of-3 Ed25519 threshold spend key usable with `monero-wallet`'s
//! FROSTLASS `SignableTransaction::multisig`:
//!
//! - **Moderator stays offline on the happy path.** Buyer and vendor execute a
//!   2-party Shamir DKG (`f(x) = f_B(x) + f_V(x)`), keeping `s_B = f(1)` and
//!   `s_V = f(2)` and verifiably encrypting `f_B(3)` and `f_V(3)` to the
//!   moderator's Ed25519 encryption key `K_xmr`.
//! - **Fits under OpenBazaar's 64 KiB `tormail` cap.** Each setup round carries
//!   one ~47.5 KiB `VerifiableShare`; a dispute letter carries the claimant's own
//!   share half in plaintext (32 bytes) plus the counterparty's `VerifiableShare`
//!   and partial key-image DLEQ proofs (~48–53 KiB total).
//! - **Binary v1 rulings & privacy-preserving spent checks.** A moderator rules
//!   strictly for `Party::Buyer` or `Party::Vendor`, guards against equivocation
//!   via [`RulingStore`], verifies funding and key-image unspent status using
//!   only [`openbazaar_xmr::XmrChain::blocks`], and co-signs a 2-round FROSTLASS
//!   transaction with the winner.
//! - **No automatic timeout refund.** If both the counterparty and the moderator
//!   disappear permanently, funds remain locked until 2 of 3 return.

#![forbid(unsafe_code)]

pub mod buyer;
pub mod crypto;
pub mod dkg;
pub mod error;
pub mod funding;
pub mod moderator;
pub mod proofs;
pub mod spend;
pub mod terms;
pub mod vencrypt;
pub mod vendor;
pub mod wire;

#[cfg(test)]
mod tests;

pub use buyer::{BuyerAwaitingReply, BuyerConfirm, BuyerEscrow, BuyerOpen, BuyerSession};
pub use dkg::{
    BUYER_PARTICIPANT, MODERATOR_PARTICIPANT, VENDOR_PARTICIPANT,
};
pub use error::Error;
pub use funding::{ConfirmedOutput, FundingScan, PartialKeyImage, MAX_ESCROW_INPUTS};
pub use moderator::{
    MemoryRulingStore, Moderator, ModeratorCase, ModeratorKeys, ModeratorRuledCase,
    ModeratorRuling, RulingKey, RulingStore,
};
pub use spend::{
    SpendAwaitingPreprocess, SpendAwaitingShare, SpendPreprocess, SpendProposal, SpendShare,
};
pub use terms::{
    EscrowParams, EscrowTerms, ModeratorRecord, PartyCommitment, Policy, SignedTerms,
    DEFAULT_FCMP_SAFETY_MARGIN, DEFAULT_MAX_LIFETIME, DEFAULT_MAX_SPEND_FEE_PICONERO,
    DEFAULT_MIN_DELIVERY_WINDOW, DEFAULT_MIN_FUNDING_PICONERO, DEFAULT_MIN_FUNDING_WINDOW,
};
pub use vencrypt::{VerifiableShare, SHARE_BITS};
pub use vendor::{VendorAwaitingConfirm, VendorEscrow, VendorReply, VendorSession};

/// Commercial party in an escrow (binary v1 payout target).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Party {
    Buyer = 1,
    Vendor = 2,
}

impl Party {
    pub fn other(self) -> Self {
        match self {
            Party::Buyer => Party::Vendor,
            Party::Vendor => Party::Buyer,
        }
    }

    pub(crate) fn from_u8(byte: u8) -> Result<Self, Error> {
        match byte {
            1 => Ok(Party::Buyer),
            2 => Ok(Party::Vendor),
            _ => Err(Error::Malformed),
        }
    }
}

/// High-level lifecycle phases of a Monero escrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Setup,
    AwaitingFunding,
    Funded,
    Disputed,
    Settled,
}
