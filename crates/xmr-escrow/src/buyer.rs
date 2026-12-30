//! Buyer state machine for Monero 2-of-3 FROSTLASS escrow.
//!
//! `BuyerSession` -> `BuyerAwaitingReply` -> `BuyerEscrow`.
//! None of these types implement `Clone`: each step consumes the previous state
//! and secret material is zeroized on drop.

use curve25519_dalek::scalar::Scalar;
use monero_wallet::ViewPair;
use openbazaar_xmr::{MoneroAddress, XmrChain};
use zeroize::Zeroizing;

use crate::dkg::{
    build_threshold_keys, build_view_pair, escrow_address, verify_moderator_share,
    verify_party_share, verify_view_half, CommitProofs, PartySecret, BUYER_PARTICIPANT,
    MODERATOR_PARTICIPANT, VENDOR_PARTICIPANT,
};
use crate::funding::{scan_funding, FundingScan, PartialKeyImage};
use crate::moderator::build_dispute_letter;
use crate::spend::{
    build_verified_spend, start_spend, SpendAwaitingPreprocess, SpendPreprocess, SpendProposal,
};
use crate::terms::{
    EscrowParams, EscrowTerms, ModeratorRecord, PartyCommitment, Policy, SignedTerms,
};
use crate::vencrypt::VerifiableShare;
use crate::vendor::VendorReply;
use crate::wire::{Reader, Writer};
use crate::{Error, Party};

const OPEN_MAGIC: &[u8; 4] = b"OBXO";
const OPEN_VERSION: u8 = 1;
const CONFIRM_MAGIC: &[u8; 4] = b"OBXC";
const CONFIRM_VERSION: u8 = 1;
const AWAITING_SNAP_MAGIC: &[u8; 4] = b"OBBA";
const AWAITING_SNAP_VERSION: u8 = 1;
const BUYER_SNAP_MAGIC: &[u8; 4] = b"OBBE";
const BUYER_SNAP_VERSION: u8 = 1;

/// Round-1 message (Buyer -> Vendor).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuyerOpen {
    pub params: EscrowParams,
    pub buyer_commit: PartyCommitment,
    pub buyer_proofs: CommitProofs,
    pub buyer_mod_share: VerifiableShare,
}

impl BuyerOpen {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(OPEN_MAGIC, OPEN_VERSION);
        self.params.write(&mut w);
        self.buyer_commit.write(&mut w);
        self.buyer_proofs.write(&mut w);
        self.buyer_mod_share.write(&mut w);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, OPEN_MAGIC, OPEN_VERSION)?;
        let params = EscrowParams::read(&mut r)?;
        let buyer_commit = PartyCommitment::read(&mut r)?;
        let buyer_proofs = CommitProofs::read(&mut r)?;
        let buyer_mod_share = VerifiableShare::read(&mut r)?;
        r.finish()?;
        Ok(Self {
            params,
            buyer_commit,
            buyer_proofs,
            buyer_mod_share,
        })
    }
}

/// Round-3 message (Buyer -> Vendor).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuyerConfirm {
    pub buyer_view_half: Scalar,
    pub buyer_share_for_vendor: Scalar,
    pub buyer_terms_sig: [u8; 64],
}

impl BuyerConfirm {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(CONFIRM_MAGIC, CONFIRM_VERSION);
        w.scalar(&self.buyer_view_half);
        w.scalar(&self.buyer_share_for_vendor);
        w.bytes(&self.buyer_terms_sig);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, CONFIRM_MAGIC, CONFIRM_VERSION)?;
        let buyer_view_half = r.scalar()?;
        let buyer_share_for_vendor = r.scalar()?;
        let buyer_terms_sig = r.array()?;
        r.finish()?;
        Ok(Self {
            buyer_view_half,
            buyer_share_for_vendor,
            buyer_terms_sig,
        })
    }
}

/// Entry point for the buyer side of a Monero escrow.
pub struct BuyerSession;

impl BuyerSession {
    /// Start round 1: validate `params` against `expected_moderator`, `local_policy`, and `tip`,
    /// sample the buyer's DKG polynomial, and produce [`BuyerOpen`].
    pub fn open(
        params: EscrowParams,
        expected_moderator: &ModeratorRecord,
        local_policy: &Policy,
        tip: u64,
    ) -> Result<(BuyerAwaitingReply, BuyerOpen), Error> {
        Self::open_with_secret(
            params,
            expected_moderator,
            local_policy,
            tip,
            PartySecret::random(),
        )
    }

    /// Deterministic-secret variant of [`Self::open`] (useful for seed-derived keys and tests).
    pub fn open_with_secret(
        params: EscrowParams,
        expected_moderator: &ModeratorRecord,
        local_policy: &Policy,
        tip: u64,
        secret: PartySecret,
    ) -> Result<(BuyerAwaitingReply, BuyerOpen), Error> {
        if &params.moderator != expected_moderator {
            return Err(Error::ModeratorMismatch);
        }
        params.validate_at_setup(tip, local_policy)?;
        let buyer_commit = secret.commitment();
        let buyer_proofs = secret.prove_commitments(&params, Party::Buyer)?;
        let buyer_mod_share = secret.encrypt_moderator_share(&params, Party::Buyer)?;
        let msg = BuyerOpen {
            params: params.clone(),
            buyer_commit,
            buyer_proofs,
            buyer_mod_share,
        };
        Ok((
            BuyerAwaitingReply {
                params,
                local_policy: *local_policy,
                secret,
                buyer_commit,
            },
            msg,
        ))
    }
}

/// Buyer waiting for [`VendorReply`] (round 2).
pub struct BuyerAwaitingReply {
    params: EscrowParams,
    local_policy: Policy,
    secret: PartySecret,
    buyer_commit: PartyCommitment,
}

impl BuyerAwaitingReply {
    pub fn encode_snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new(AWAITING_SNAP_MAGIC, AWAITING_SNAP_VERSION);
        self.params.write(&mut w);
        self.local_policy.write(&mut w);
        self.secret.write(&mut w);
        w.finish()
    }

    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, AWAITING_SNAP_MAGIC, AWAITING_SNAP_VERSION)?;
        let params = EscrowParams::read(&mut r)?;
        let local_policy = Policy::read(&mut r)?;
        let secret = PartySecret::read(&mut r)?;
        r.finish()?;
        let buyer_commit = secret.commitment();
        Ok(Self { params, local_policy, secret, buyer_commit })
    }

    /// Process [`VendorReply`]: verify vendor PoKs, vendor's `VEnc` for the moderator,
    /// `f_V(1)`, `a_V`, and the vendor's terms signature; sign the terms and finalize
    /// the buyer's 2-of-3 [`BuyerEscrow`] before any funding occurs.
    pub fn confirm(self, reply: &VendorReply) -> Result<(BuyerEscrow, BuyerConfirm), Error> {
        reply
            .vendor_proofs
            .verify(&reply.vendor_commit, &self.params, Party::Vendor)?;
        verify_moderator_share(
            &reply.vendor_mod_share,
            &reply.vendor_commit,
            &self.params,
            Party::Vendor,
        )?;
        verify_view_half(&reply.vendor_view_half, &reply.vendor_commit)?;
        verify_party_share(
            &reply.vendor_share_for_buyer,
            &reply.vendor_commit,
            BUYER_PARTICIPANT,
        )?;

        let terms = EscrowTerms {
            params: self.params,
            buyer_commit: self.buyer_commit,
            vendor_commit: reply.vendor_commit,
        };
        terms.validate(&self.local_policy)?;

        let buyer_terms_sig = terms.sign(Party::Buyer, self.secret.spend_const())?;
        let signed = SignedTerms::new(terms, buyer_terms_sig, reply.vendor_terms_sig)?;

        let buyer_self_share = self.secret.eval(BUYER_PARTICIPANT)?;
        let combined_share = Zeroizing::new(*buyer_self_share + reply.vendor_share_for_buyer);
        let view_secret = Zeroizing::new(*self.secret.view_half() + reply.vendor_view_half);

        let view_pair = build_view_pair(&signed.terms, view_secret.clone())?;
        let threshold_keys = build_threshold_keys(&signed.terms, BUYER_PARTICIPANT, combined_share.clone())?;
        let address = escrow_address(&view_pair, signed.terms.params.network);

        let buyer_share_for_vendor = self.secret.eval(VENDOR_PARTICIPANT)?;
        let confirm = BuyerConfirm {
            buyer_view_half: *self.secret.view_half(),
            buyer_share_for_vendor: *buyer_share_for_vendor,
            buyer_terms_sig,
        };

        Ok((
            BuyerEscrow {
                signed,
                local_policy: self.local_policy,
                secret: self.secret,
                share_scalar: combined_share,
                view_secret,
                view_pair,
                address,
                threshold_keys,
                vendor_mod_share: reply.vendor_mod_share.clone(),
            },
            confirm,
        ))
    }
}

/// Finalized buyer escrow state ready for funding, cooperative release/refund, or dispute.
pub struct BuyerEscrow {
    signed: SignedTerms,
    local_policy: Policy,
    secret: PartySecret,
    share_scalar: Zeroizing<Scalar>,
    view_secret: Zeroizing<Scalar>,
    view_pair: ViewPair,
    address: MoneroAddress,
    threshold_keys: frost::dkg::ThresholdKeys<frost::curve::Ed25519>,
    vendor_mod_share: VerifiableShare,
}

impl BuyerEscrow {
    pub fn encode_snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new(BUYER_SNAP_MAGIC, BUYER_SNAP_VERSION);
        w.var(&self.signed.encode());
        self.local_policy.write(&mut w);
        self.secret.write(&mut w);
        w.bytes(&self.share_scalar.to_bytes());
        w.bytes(&self.view_secret.to_bytes());
        self.vendor_mod_share.write(&mut w);
        w.finish()
    }

    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, BUYER_SNAP_MAGIC, BUYER_SNAP_VERSION)?;
        let signed = SignedTerms::decode(r.var(64 * 1024)?)?;
        let local_policy = Policy::read(&mut r)?;
        let secret = PartySecret::read(&mut r)?;
        let share_scalar = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let view_secret = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let vendor_mod_share = VerifiableShare::read(&mut r)?;
        r.finish()?;
        let view_pair = build_view_pair(&signed.terms, view_secret.clone())?;
        let threshold_keys = build_threshold_keys(&signed.terms, BUYER_PARTICIPANT, share_scalar.clone())?;
        let address = escrow_address(&view_pair, signed.terms.params.network);
        Ok(Self {
            signed,
            local_policy,
            secret,
            share_scalar,
            view_secret,
            view_pair,
            address,
            threshold_keys,
            vendor_mod_share,
        })
    }

    pub fn signed_terms(&self) -> &SignedTerms {
        &self.signed
    }

    pub fn address(&self) -> &MoneroAddress {
        &self.address
    }

    pub fn view_pair(&self) -> &ViewPair {
        &self.view_pair
    }

    /// Scan `chain` for confirmed, unlocked funding outputs within the escrow's funding window.
    pub fn scan_funding(&self, chain: &dyn XmrChain) -> Result<FundingScan, Error> {
        let p = &self.signed.terms.params;
        scan_funding(
            chain,
            &self.view_pair,
            p.created_height,
            p.funding_deadline_height,
            p.funding_piconero,
        )
    }

    /// Propose a spend paying `winner` (either `Vendor` for release or `Buyer` for refund/dispute).
    pub fn propose_spend(
        &self,
        funding: &FundingScan,
        winner: Party,
        attempt: u32,
        chain: &dyn XmrChain,
    ) -> Result<SpendProposal, Error> {
        SpendProposal::build(&self.signed, funding, winner, attempt, chain)
    }

    /// Start round 1 of FROSTLASS signing for a cooperative release (`winner = Vendor`, `peer_id = 2`),
    /// cooperative refund (`winner = Buyer`, `peer_id = 2`), or buyer-won dispute (`winner = Buyer`, `peer_id = 3`).
    pub fn start_spend(
        &self,
        funding: &FundingScan,
        proposal: &SpendProposal,
        expected_winner: Party,
        peer_id: u16,
    ) -> Result<(SpendAwaitingPreprocess, SpendPreprocess), Error> {
        let view_bytes = Zeroizing::new(self.view_secret.to_bytes());
        let verified = build_verified_spend(
            &self.signed,
            funding,
            &self.view_pair,
            &view_bytes,
            proposal,
            expected_winner,
            &self.local_policy,
        )?;
        start_spend(
            self.threshold_keys.clone(),
            verified.signable,
            peer_id,
            proposal.attempt,
        )
    }

    /// Build a self-verifying dispute letter (~48–53 KiB, under the 64 KiB tormail cap)
    /// asking the moderator to rule for the buyer.
    pub fn build_dispute_letter(
        &self,
        funding: &FundingScan,
        memo: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let claimant_mod_share = self.secret.eval(MODERATOR_PARTICIPANT)?;
        let terms_digest = self.signed.digest();
        let partial_key_images = funding
            .outputs
            .iter()
            .map(|item| {
                PartialKeyImage::prove(
                    &terms_digest,
                    BUYER_PARTICIPANT,
                    &self.share_scalar,
                    &item.output,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        build_dispute_letter(
            &self.signed,
            Party::Buyer,
            funding.funding_id,
            &self.view_secret,
            &claimant_mod_share,
            &self.vendor_mod_share,
            &partial_key_images,
            memo,
            self.secret.spend_const(),
        )
    }
}
