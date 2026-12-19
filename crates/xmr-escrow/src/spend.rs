//! FROSTLASS 2-round threshold spending for Monero escrow.
//!
//! Every spend is strictly binary in v1: it sweeps all confirmed escrow outputs
//! to either `terms.params.buyer_payout` or `terms.params.vendor_payout`, minus
//! the Monero network fee, with a 0-amount change output back to the escrow's
//! own `ViewPair` (required by Monero's 2-output RingCT rule and wallet2 shape).
//!
//! Security invariants:
//! - Both signers validate every input in [`SpendProposal`] against their own
//!   independently scanned [`FundingScan`] outputs before calling `preprocess`.
//! - `outgoing_view_key` is derived from the shared private view key, signed
//!   terms digest, winner, `attempt`, `proposal_salt`, and input digest so two
//!   incompatible proposals never reuse an `outgoing_view_key`.
//! - [`SpendAwaitingPreprocess`] and [`SpendAwaitingShare`] are strictly
//!   non-`Clone` and held only in memory (`monero-wallet`'s `TransactionMachine`
//!   forbids caching preprocess state). Any restart starts a fresh `attempt`.

use std::collections::{HashMap, HashSet};

use frost::curve::Ed25519;
use frost::dkg::ThresholdKeys;
use frost::sign::{PreprocessMachine, SignMachine, SignatureMachine, Writable};
use monero_wallet::interface::FeeRate;
use monero_wallet::ringct::RctType;
use monero_wallet::send::{
    Change, SignableTransaction, TransactionSignMachine, TransactionSignatureMachine,
};
use monero_wallet::transaction::Transaction;
use monero_wallet::{OutputWithDecoys, ViewPair};
use openbazaar_xmr::{XmrChain, RING_LEN};
use rand_core::{OsRng, RngCore};
use zeroize::Zeroizing;

use crate::crypto::tagged;
use crate::dkg::participant;
use crate::funding::{FundingScan, MAX_ESCROW_INPUTS};
use crate::terms::{Policy, SignedTerms};
use crate::wire::{Reader, Writer};
use crate::{Error, Party};

const PROPOSAL_MAGIC: &[u8; 4] = b"OBSP";
const PROPOSAL_VERSION: u8 = 1;
const PREPROCESS_MAGIC: &[u8; 4] = b"OBPP";
const PREPROCESS_VERSION: u8 = 1;
const SHARE_MAGIC: &[u8; 4] = b"OBSS";
const SHARE_VERSION: u8 = 1;

/// Deterministic proposal for a 2-of-3 FROSTLASS spend of the escrow outputs.
#[derive(Clone, Debug)]
pub struct SpendProposal {
    pub terms_digest: [u8; 32],
    pub winner: Party,
    /// Monotonic attempt counter; incremented on any mid-signing restart.
    pub attempt: u32,
    /// Fresh random salt chosen per proposal so `outgoing_view_key` is never reused.
    pub proposal_salt: [u8; 32],
    pub fee_rate: FeeRate,
    pub inputs: Vec<OutputWithDecoys>,
}

impl SpendProposal {
    /// Build a new spend proposal using `chain` to fetch the fee rate and 15 decoys per input.
    pub fn build(
        signed: &SignedTerms,
        funding: &FundingScan,
        winner: Party,
        attempt: u32,
        chain: &dyn XmrChain,
    ) -> Result<Self, Error> {
        let fee_rate = chain.fee_rate().map_err(Error::Chain)?;
        let tip = chain.tip().map_err(Error::Chain)?;
        let inputs = chain
            .decoys(funding.wallet_outputs(), tip)
            .map_err(Error::Chain)?;
        let mut proposal_salt = [0u8; 32];
        OsRng.fill_bytes(&mut proposal_salt);
        Ok(Self {
            terms_digest: signed.digest(),
            winner,
            attempt,
            proposal_salt,
            fee_rate,
            inputs,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(PROPOSAL_MAGIC, PROPOSAL_VERSION);
        w.bytes(&self.terms_digest);
        w.u8(self.winner as u8);
        w.u32(self.attempt);
        w.bytes(&self.proposal_salt);
        w.var(&self.fee_rate.serialize());
        w.u32(self.inputs.len() as u32);
        for input in &self.inputs {
            w.var(&input.serialize());
        }
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, PROPOSAL_MAGIC, PROPOSAL_VERSION)?;
        let terms_digest = r.array()?;
        let winner = Party::from_u8(r.u8()?)?;
        let attempt = r.u32()?;
        let proposal_salt = r.array()?;
        let fee_bytes = r.var(64)?;
        let mut fee_slice = fee_bytes;
        let fee_rate = FeeRate::read(&mut fee_slice).map_err(|_| Error::Malformed)?;
        if !fee_slice.is_empty() {
            return Err(Error::Malformed);
        }
        let count = r.u32()? as usize;
        if count == 0 || count > MAX_ESCROW_INPUTS {
            return Err(Error::Malformed);
        }
        let mut inputs = Vec::with_capacity(count);
        for _ in 0..count {
            let mut slice = r.var(1 << 16)?;
            let input = OutputWithDecoys::read(&mut slice).map_err(|_| Error::Malformed)?;
            if !slice.is_empty() {
                return Err(Error::Malformed);
            }
            inputs.push(input);
        }
        r.finish()?;
        Ok(Self {
            terms_digest,
            winner,
            attempt,
            proposal_salt,
            fee_rate,
            inputs,
        })
    }

    fn inputs_digest(&self) -> [u8; 32] {
        let mut body = Vec::new();
        for input in &self.inputs {
            body.extend_from_slice(&input.serialize());
        }
        tagged("ob-xmr-escrow/proposal-inputs/v1", &[&body])
    }
}

/// Verified [`SignableTransaction`] plus its exact payout and fee breakdown.
pub struct VerifiedSpend {
    pub signable: SignableTransaction,
    pub payout_piconero: u64,
    pub fee_piconero: u64,
}

/// Validate `proposal` against `signed`, the caller's own `funding` scan, `expected_winner`,
/// and `local_policy`, producing the deterministic [`SignableTransaction`] both signers must use.
pub fn build_verified_spend(
    signed: &SignedTerms,
    funding: &FundingScan,
    view_pair: &ViewPair,
    view_secret_bytes: &[u8; 32],
    proposal: &SpendProposal,
    expected_winner: Party,
    local_policy: &Policy,
) -> Result<VerifiedSpend, Error> {
    if proposal.terms_digest != signed.digest() {
        return Err(Error::BadProposal("proposal targets different signed terms"));
    }
    if proposal.winner != expected_winner {
        return Err(Error::BadProposal("proposal pays a different party than expected"));
    }
    if proposal.inputs.len() != funding.outputs.len() {
        return Err(Error::BadProposal(
            "proposal input count does not match confirmed funding",
        ));
    }
    // Every input in the proposal must match our independently scanned funding outputs
    // in exact canonical order, with a valid 16-member ring and no duplicate keys.
    let mut seen_keys = HashSet::with_capacity(proposal.inputs.len());
    for (proposed, scanned) in proposal.inputs.iter().zip(&funding.outputs) {
        let key_bytes = proposed.key().compress().to_bytes();
        if !seen_keys.insert(key_bytes) {
            return Err(Error::BadProposal("duplicate input key in proposal"));
        }
        if key_bytes != scanned.key_bytes()
            || proposed.key_offset() != scanned.output.key_offset()
            || proposed.commitment().amount != scanned.output.commitment().amount
            || proposed.commitment().mask != scanned.output.commitment().mask
            || proposed.decoys().signer_ring_members()[0].compress().to_bytes() != key_bytes
            || proposed.decoys().signer_ring_members()[1] != scanned.output.commitment().commit()
        {
            return Err(Error::BadProposal(
                "proposal input does not match confirmed escrow funding output",
            ));
        }
        if proposed.decoys().len() != usize::from(RING_LEN) {
            return Err(Error::BadProposal("proposal input has invalid decoy ring length"));
        }
    }

    let destination = *signed.terms.params.payout_for(expected_winner);
    let max_fee = signed
        .terms
        .params
        .moderator
        .policy
        .max_spend_fee_piconero
        .min(local_policy.max_spend_fee_piconero);

    let ovk = Zeroizing::new(tagged(
        "ob-xmr-escrow/ovk/v1",
        &[
            view_secret_bytes,
            &proposal.terms_digest,
            &[proposal.winner as u8],
            &proposal.attempt.to_le_bytes(),
            &proposal.proposal_salt,
            &proposal.inputs_digest(),
        ],
    ));

    // Probe exact fee for sweeping `total_piconero` to `destination` + 0-amount change to escrow ViewPair.
    let probe = SignableTransaction::new(
        RctType::ClsagBulletproofPlus,
        ovk.clone(),
        proposal.inputs.clone(),
        vec![(destination, 0)],
        Change::new(view_pair.clone(), None),
        Vec::new(),
        proposal.fee_rate,
    );
    let mut fee = match probe {
        Ok(tx) => tx.necessary_fee(),
        Err(monero_wallet::send::SendError::NotEnoughFunds {
            necessary_fee: Some(fee),
            ..
        }) => {
            if fee > max_fee {
                return Err(Error::BadProposal("spend fee is zero or above policy cap"));
            }
            return Err(Error::BadProposal("network fee exceeds escrow funding"));
        }
        Err(monero_wallet::send::SendError::NotEnoughFunds { .. }) => {
            return Err(Error::BadProposal("network fee exceeds escrow funding"));
        }
        Err(err) => {
            return Err(Error::Signing(format!(
                "constructing probe transaction: {err}"
            )))
        }
    };

    // Recompute once if the fee varint size shifts when the payout is filled in.
    for _ in 0..2 {
        if fee == 0 || fee > max_fee {
            return Err(Error::BadProposal("spend fee is zero or above policy cap"));
        }
        let payout = funding
            .total_piconero
            .checked_sub(fee)
            .filter(|&amount| amount > 0)
            .ok_or(Error::BadProposal("network fee exceeds escrow funding"))?;
        let signable = SignableTransaction::new(
            RctType::ClsagBulletproofPlus,
            ovk.clone(),
            proposal.inputs.clone(),
            vec![(destination, payout)],
            Change::new(view_pair.clone(), None),
            Vec::new(),
            proposal.fee_rate,
        )
        .map_err(|err| Error::Signing(format!("constructing signable transaction: {err}")))?;
        let actual_fee = signable.necessary_fee();
        if actual_fee == fee {
            return Ok(VerifiedSpend {
                signable,
                payout_piconero: payout,
                fee_piconero: fee,
            });
        }
        fee = actual_fee;
    }
    Err(Error::BadProposal("spend fee calculation did not converge"))
}

/// Round-1 FROSTLASS preprocess message (`attempt`-scoped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendPreprocess {
    pub attempt: u32,
    pub signer_id: u16,
    pub bytes: Vec<u8>,
}

impl SpendPreprocess {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(PREPROCESS_MAGIC, PREPROCESS_VERSION);
        w.u32(self.attempt);
        w.u32(u32::from(self.signer_id));
        w.var(&self.bytes);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, PREPROCESS_MAGIC, PREPROCESS_VERSION)?;
        let attempt = r.u32()?;
        let signer_id = u16::try_from(r.u32()?).map_err(|_| Error::Malformed)?;
        if !(1..=3).contains(&signer_id) {
            return Err(Error::Malformed);
        }
        let payload = r.var(1 << 16)?.to_vec();
        r.finish()?;
        Ok(Self {
            attempt,
            signer_id,
            bytes: payload,
        })
    }
}

/// Round-2 FROSTLASS signature-share message (`attempt`-scoped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpendShare {
    pub attempt: u32,
    pub signer_id: u16,
    pub bytes: Vec<u8>,
}

impl SpendShare {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(SHARE_MAGIC, SHARE_VERSION);
        w.u32(self.attempt);
        w.u32(u32::from(self.signer_id));
        w.var(&self.bytes);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, SHARE_MAGIC, SHARE_VERSION)?;
        let attempt = r.u32()?;
        let signer_id = u16::try_from(r.u32()?).map_err(|_| Error::Malformed)?;
        if !(1..=3).contains(&signer_id) {
            return Err(Error::Malformed);
        }
        let payload = r.var(1 << 16)?.to_vec();
        r.finish()?;
        Ok(Self {
            attempt,
            signer_id,
            bytes: payload,
        })
    }
}

/// In-memory round-1 FROSTLASS state waiting for the co-signer's [`SpendPreprocess`].
///
/// Intentionally NOT `Clone` and never persisted: nonces live only in RAM for one attempt.
pub struct SpendAwaitingPreprocess {
    attempt: u32,
    self_id: u16,
    peer_id: u16,
    machine: TransactionSignMachine,
}

/// In-memory round-2 FROSTLASS state waiting for the co-signer's [`SpendShare`].
///
/// Intentionally NOT `Clone` and never persisted.
pub struct SpendAwaitingShare {
    attempt: u32,
    peer_id: u16,
    machine: TransactionSignatureMachine,
}

/// Start a fresh FROSTLASS signing attempt (round 1 preprocess).
pub fn start_spend(
    keys: ThresholdKeys<Ed25519>,
    signable: SignableTransaction,
    peer_id: u16,
    attempt: u32,
) -> Result<(SpendAwaitingPreprocess, SpendPreprocess), Error> {
    let self_id = u16::from(keys.params().i());
    if peer_id == self_id || !(1..=3).contains(&peer_id) {
        return Err(Error::InvalidParams("invalid co-signer participant id"));
    }
    let machine = signable
        .multisig(keys)
        .map_err(|err| Error::Signing(err.to_string()))?;
    let (sign_machine, preprocess) = machine.preprocess(&mut OsRng);
    let mut bytes = Vec::new();
    preprocess
        .write(&mut bytes)
        .map_err(|err| Error::Signing(err.to_string()))?;
    Ok((
        SpendAwaitingPreprocess {
            attempt,
            self_id,
            peer_id,
            machine: sign_machine,
        },
        SpendPreprocess {
            attempt,
            signer_id: self_id,
            bytes,
        },
    ))
}

impl SpendAwaitingPreprocess {
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// Consume this preprocess machine with the co-signer's [`SpendPreprocess`] and produce our [`SpendShare`].
    pub fn sign(
        self,
        peer: &SpendPreprocess,
    ) -> Result<(SpendAwaitingShare, SpendShare), Error> {
        if peer.attempt != self.attempt {
            return Err(Error::BadProposal("preprocess attempt mismatch"));
        }
        if peer.signer_id != self.peer_id {
            return Err(Error::BadProposal("preprocess signer id mismatch"));
        }
        let mut reader = peer.bytes.as_slice();
        let peer_preprocess = self
            .machine
            .read_preprocess(&mut reader)
            .map_err(|err| Error::Signing(err.to_string()))?;
        if !reader.is_empty() {
            return Err(Error::Malformed);
        }
        let mut commitments = HashMap::with_capacity(1);
        commitments.insert(participant(self.peer_id), peer_preprocess);
        let (sig_machine, share) = self
            .machine
            .sign(commitments, &[])
            .map_err(|err| Error::Signing(err.to_string()))?;
        let mut bytes = Vec::new();
        share
            .write(&mut bytes)
            .map_err(|err| Error::Signing(err.to_string()))?;
        Ok((
            SpendAwaitingShare {
                attempt: self.attempt,
                peer_id: self.peer_id,
                machine: sig_machine,
            },
            SpendShare {
                attempt: self.attempt,
                signer_id: self.self_id,
                bytes,
            },
        ))
    }
}

impl SpendAwaitingShare {
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// Consume this signature machine with the co-signer's [`SpendShare`] to produce the signed Monero [`Transaction`].
    pub fn complete(self, peer: &SpendShare) -> Result<Transaction, Error> {
        if peer.attempt != self.attempt {
            return Err(Error::BadProposal("signature share attempt mismatch"));
        }
        if peer.signer_id != self.peer_id {
            return Err(Error::BadProposal("signature share signer id mismatch"));
        }
        let mut reader = peer.bytes.as_slice();
        let peer_share = self
            .machine
            .read_share(&mut reader)
            .map_err(|err| Error::Signing(err.to_string()))?;
        if !reader.is_empty() {
            return Err(Error::Malformed);
        }
        let mut shares = HashMap::with_capacity(1);
        shares.insert(participant(self.peer_id), peer_share);
        self.machine
            .complete(shares)
            .map_err(|err| Error::Signing(err.to_string()))
    }
}
