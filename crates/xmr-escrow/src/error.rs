use core::fmt;

use crate::Phase;

/// Failure of an XMR escrow transition, proof, DKG step, funding check, or FROSTLASS signing step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The state machine has no transition from `from` to `to`.
    InvalidTransition { from: Phase, to: Phase },
    /// Encoded bytes are truncated, oversized, non-canonical, or carry the wrong magic/version.
    Malformed,
    /// A Schnorr PoK, Chaum-Pedersen DLEQ, bit proof, or verifiable encryption failed verification.
    BadProof,
    /// A signature over terms, a dispute letter, or a moderator ruling did not verify.
    BadSignature,
    /// A signing or encryption key does not match the expected party or is invalid (identity/torsioned).
    WrongKey,
    /// A parameter fails structural or policy validation.
    InvalidParams(&'static str),
    /// The terms name a different moderator record than expected.
    ModeratorMismatch,
    /// Heights violate timeline gaps, delivery window, lifetime cap, or FCMP++ horizon.
    HeightsOutOfRange,
    /// A dispute arrived before `funding_deadline_height` has passed (funding set not yet final).
    FundingWindowOpen,
    /// The dispute arrived after `dispute_deadline_height`.
    DisputeWindowClosed,
    /// Funding outputs are missing, unconfirmed, timelocked, below `funding_piconero`, or too many.
    BadFunding(&'static str),
    /// The escrow output has already been spent on chain.
    AlreadySpent,
    /// The moderator already ruled for the other branch of this escrow.
    AlreadyRuled,
    /// The ruling store failed to persist or query a ruling.
    RulingStore(&'static str),
    /// The proposed spend does not match the signed terms, expected winner, or fee policy.
    BadProposal(&'static str),
    /// FROSTLASS threshold signing failed (preprocess, share, or completion).
    Signing(String),
    /// Querying or broadcasting through the Monero chain backend failed.
    Chain(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidTransition { from, to } => {
                write!(f, "invalid XMR escrow transition from {from:?} to {to:?}")
            }
            Error::Malformed => write!(f, "encoded XMR escrow data is malformed"),
            Error::BadProof => write!(f, "XMR escrow proof failed verification"),
            Error::BadSignature => write!(f, "XMR escrow signature failed verification"),
            Error::WrongKey => write!(f, "key does not match the expected party or is invalid"),
            Error::InvalidParams(msg) => write!(f, "invalid XMR escrow parameters: {msg}"),
            Error::ModeratorMismatch => write!(f, "terms name a different moderator record"),
            Error::HeightsOutOfRange => {
                write!(f, "XMR escrow heights are out of range for the current tip or policy")
            }
            Error::FundingWindowOpen => {
                write!(
                    f,
                    "the XMR escrow funding deadline has not passed; disputes must wait"
                )
            }
            Error::DisputeWindowClosed => write!(f, "the XMR escrow dispute deadline has passed"),
            Error::BadFunding(msg) => write!(f, "invalid XMR escrow funding: {msg}"),
            Error::AlreadySpent => write!(f, "the XMR escrow output has already been spent"),
            Error::AlreadyRuled => {
                write!(f, "the moderator already ruled for the other branch of this escrow")
            }
            Error::RulingStore(msg) => write!(f, "ruling store failed: {msg}"),
            Error::BadProposal(msg) => write!(f, "invalid spend proposal: {msg}"),
            Error::Signing(msg) => write!(f, "FROSTLASS signing failed: {msg}"),
            Error::Chain(msg) => write!(f, "Monero chain error: {msg}"),
        }
    }
}

impl std::error::Error for Error {}
