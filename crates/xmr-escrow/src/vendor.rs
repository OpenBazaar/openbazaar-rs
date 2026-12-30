//! Vendor state machine for Monero 2-of-3 FROSTLASS escrow.
//!
//! `VendorSession` -> `VendorAwaitingConfirm` -> `VendorEscrow`.
//! Strictly non-`Clone`; secrets are zeroized on drop.

use curve25519_dalek::scalar::Scalar;
use monero_wallet::ViewPair;
use openbazaar_xmr::{MoneroAddress, XmrChain};
use zeroize::Zeroizing;

use crate::buyer::{BuyerConfirm, BuyerOpen};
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
    EscrowTerms, ModeratorRecord, PartyCommitment, Policy, SignedTerms,
};
use crate::vencrypt::VerifiableShare;
use crate::wire::{Reader, Writer};
use crate::{Error, Party};

const REPLY_MAGIC: &[u8; 4] = b"OBXR";
const REPLY_VERSION: u8 = 1;
const AWAITING_SNAP_MAGIC: &[u8; 4] = b"OBVA";
const AWAITING_SNAP_VERSION: u8 = 1;
const VENDOR_SNAP_MAGIC: &[u8; 4] = b"OBVE";
const VENDOR_SNAP_VERSION: u8 = 1;

/// Round-2 message (Vendor -> Buyer).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VendorReply {
    pub vendor_commit: PartyCommitment,
    pub vendor_proofs: CommitProofs,
    pub vendor_view_half: Scalar,
    pub vendor_share_for_buyer: Scalar,
    pub vendor_mod_share: VerifiableShare,
    pub vendor_terms_sig: [u8; 64],
}

impl VendorReply {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(REPLY_MAGIC, REPLY_VERSION);
        self.vendor_commit.write(&mut w);
        self.vendor_proofs.write(&mut w);
        w.scalar(&self.vendor_view_half);
        w.scalar(&self.vendor_share_for_buyer);
        self.vendor_mod_share.write(&mut w);
        w.bytes(&self.vendor_terms_sig);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, REPLY_MAGIC, REPLY_VERSION)?;
        let vendor_commit = PartyCommitment::read(&mut r)?;
        let vendor_proofs = CommitProofs::read(&mut r)?;
        let vendor_view_half = r.scalar()?;
        let vendor_share_for_buyer = r.scalar()?;
        let vendor_mod_share = VerifiableShare::read(&mut r)?;
        let vendor_terms_sig = r.array()?;
        r.finish()?;
        Ok(Self {
            vendor_commit,
            vendor_proofs,
            vendor_view_half,
            vendor_share_for_buyer,
            vendor_mod_share,
            vendor_terms_sig,
        })
    }
}

/// Entry point for the vendor side of a Monero escrow.
pub struct VendorSession;

impl VendorSession {
    /// Process [`BuyerOpen`]: validate params, moderator record, buyer PoKs, and buyer's `VEnc`
    /// for the moderator; then sample the vendor's polynomial and reply with [`VendorReply`].
    pub fn reply(
        open: &BuyerOpen,
        expected_moderator: &ModeratorRecord,
        local_policy: &Policy,
        tip: u64,
    ) -> Result<(VendorAwaitingConfirm, VendorReply), Error> {
        Self::reply_with_secret(
            open,
            expected_moderator,
            local_policy,
            tip,
            PartySecret::random(),
        )
    }

    /// Deterministic-secret variant of [`Self::reply`].
    pub fn reply_with_secret(
        open: &BuyerOpen,
        expected_moderator: &ModeratorRecord,
        local_policy: &Policy,
        tip: u64,
        secret: PartySecret,
    ) -> Result<(VendorAwaitingConfirm, VendorReply), Error> {
        if &open.params.moderator != expected_moderator {
            return Err(Error::ModeratorMismatch);
        }
        open.params.validate_at_setup(tip, local_policy)?;
        open.buyer_proofs
            .verify(&open.buyer_commit, &open.params, Party::Buyer)?;
        verify_moderator_share(
            &open.buyer_mod_share,
            &open.buyer_commit,
            &open.params,
            Party::Buyer,
        )?;

        let vendor_commit = secret.commitment();
        let vendor_proofs = secret.prove_commitments(&open.params, Party::Vendor)?;
        let vendor_mod_share = secret.encrypt_moderator_share(&open.params, Party::Vendor)?;

        let terms = EscrowTerms {
            params: open.params.clone(),
            buyer_commit: open.buyer_commit,
            vendor_commit,
        };
        terms.validate(local_policy)?;
        let vendor_terms_sig = terms.sign(Party::Vendor, secret.spend_const())?;
        let vendor_share_for_buyer = secret.eval(BUYER_PARTICIPANT)?;

        let reply = VendorReply {
            vendor_commit,
            vendor_proofs,
            vendor_view_half: *secret.view_half(),
            vendor_share_for_buyer: *vendor_share_for_buyer,
            vendor_mod_share,
            vendor_terms_sig,
        };
        Ok((
            VendorAwaitingConfirm {
                terms,
                vendor_terms_sig,
                local_policy: *local_policy,
                secret,
                buyer_mod_share: open.buyer_mod_share.clone(),
            },
            reply,
        ))
    }
}

/// Vendor waiting for [`BuyerConfirm`] (round 3).
pub struct VendorAwaitingConfirm {
    terms: EscrowTerms,
    vendor_terms_sig: [u8; 64],
    local_policy: Policy,
    secret: PartySecret,
    buyer_mod_share: VerifiableShare,
}

impl VendorAwaitingConfirm {
    pub fn encode_snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new(AWAITING_SNAP_MAGIC, AWAITING_SNAP_VERSION);
        w.var(&self.terms.encode());
        w.bytes(&self.vendor_terms_sig);
        self.local_policy.write(&mut w);
        self.secret.write(&mut w);
        self.buyer_mod_share.write(&mut w);
        w.finish()
    }

    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, AWAITING_SNAP_MAGIC, AWAITING_SNAP_VERSION)?;
        let terms = EscrowTerms::decode(r.var(64 * 1024)?)?;
        let vendor_terms_sig = r.array()?;
        let local_policy = Policy::read(&mut r)?;
        let secret = PartySecret::read(&mut r)?;
        let buyer_mod_share = VerifiableShare::read(&mut r)?;
        r.finish()?;
        Ok(Self { terms, vendor_terms_sig, local_policy, secret, buyer_mod_share })
    }

    /// Verify `a_B`, `f_B(2)`, and `buyer_terms_sig`, then finalize [`VendorEscrow`].
    pub fn finish(self, confirm: &BuyerConfirm) -> Result<VendorEscrow, Error> {
        verify_view_half(&confirm.buyer_view_half, &self.terms.buyer_commit)?;
        verify_party_share(
            &confirm.buyer_share_for_vendor,
            &self.terms.buyer_commit,
            VENDOR_PARTICIPANT,
        )?;

        let signed = SignedTerms::new(
            self.terms,
            confirm.buyer_terms_sig,
            self.vendor_terms_sig,
        )?;

        let vendor_self_share = self.secret.eval(VENDOR_PARTICIPANT)?;
        let combined_share = Zeroizing::new(*vendor_self_share + confirm.buyer_share_for_vendor);
        let view_secret = Zeroizing::new(*self.secret.view_half() + confirm.buyer_view_half);

        let view_pair = build_view_pair(&signed.terms, view_secret.clone())?;
        let threshold_keys =
            build_threshold_keys(&signed.terms, VENDOR_PARTICIPANT, combined_share.clone())?;
        let address = escrow_address(&view_pair, signed.terms.params.network);

        Ok(VendorEscrow {
            signed,
            local_policy: self.local_policy,
            secret: self.secret,
            share_scalar: combined_share,
            view_secret,
            view_pair,
            address,
            threshold_keys,
            buyer_mod_share: self.buyer_mod_share,
        })
    }
}

/// Finalized vendor escrow state ready to watch funding, co-sign release/refund, or dispute.
pub struct VendorEscrow {
    signed: SignedTerms,
    local_policy: Policy,
    secret: PartySecret,
    share_scalar: Zeroizing<Scalar>,
    view_secret: Zeroizing<Scalar>,
    view_pair: ViewPair,
    address: MoneroAddress,
    threshold_keys: frost::dkg::ThresholdKeys<frost::curve::Ed25519>,
    buyer_mod_share: VerifiableShare,
}

impl VendorEscrow {
    pub fn encode_snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new(VENDOR_SNAP_MAGIC, VENDOR_SNAP_VERSION);
        w.var(&self.signed.encode());
        self.local_policy.write(&mut w);
        self.secret.write(&mut w);
        w.bytes(&self.share_scalar.to_bytes());
        w.bytes(&self.view_secret.to_bytes());
        self.buyer_mod_share.write(&mut w);
        w.finish()
    }

    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, VENDOR_SNAP_MAGIC, VENDOR_SNAP_VERSION)?;
        let signed = SignedTerms::decode(r.var(64 * 1024)?)?;
        let local_policy = Policy::read(&mut r)?;
        let secret = PartySecret::read(&mut r)?;
        let share_scalar = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let view_secret = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let buyer_mod_share = VerifiableShare::read(&mut r)?;
        r.finish()?;
        let view_pair = build_view_pair(&signed.terms, view_secret.clone())?;
        let threshold_keys = build_threshold_keys(&signed.terms, VENDOR_PARTICIPANT, share_scalar.clone())?;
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
            buyer_mod_share,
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

    /// Scan `chain` for confirmed, unlocked funding outputs before shipping or spending.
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

    /// Propose a spend paying `winner` (either `Vendor` for release/dispute or `Buyer` for refund).
    pub fn propose_spend(
        &self,
        funding: &FundingScan,
        winner: Party,
        attempt: u32,
        chain: &dyn XmrChain,
    ) -> Result<SpendProposal, Error> {
        SpendProposal::build(&self.signed, funding, winner, attempt, chain)
    }

    /// Start round 1 of FROSTLASS signing (`peer_id = 1` for buyer, `peer_id = 3` for moderator).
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

    /// Build a self-verifying dispute letter asking the moderator to rule for the vendor.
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
                    VENDOR_PARTICIPANT,
                    &self.share_scalar,
                    &item.output,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        build_dispute_letter(
            &self.signed,
            Party::Vendor,
            funding.funding_id,
            &self.view_secret,
            &claimant_mod_share,
            &self.buyer_mod_share,
            &partial_key_images,
            memo,
            self.secret.spend_const(),
        )
    }
}
