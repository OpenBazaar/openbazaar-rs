//! Offline moderator: dispute-letter verification, share decryption, spent-output
//! verification, equivocation-preventing ruling store, and binary FROSTLASS co-signing.
//!
//! The moderator is never contacted during setup, funding, or cooperative release.
//! On a dispute, the claimant sends a self-verifying [`DisputeLetter`] (~48–53 KiB,
//! under OpenBazaar's 64 KiB tormail cap) carrying its own share half `f_X(3)` in
//! plaintext plus the counterparty's `VEnc_{K_xmr}(f_{\bar X}(3))` and partial key
//! images with DLEQ proofs.

use std::collections::HashMap;
use std::sync::Mutex;

use curve25519_dalek::scalar::Scalar;
use frost::curve::Ed25519;
use frost::dkg::ThresholdKeys;
use monero_wallet::ViewPair;
use openbazaar_xmr::XmrChain;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::crypto::{
    basepoint_mul, point_to_bytes, random_nonzero_scalar, schnorr_sign, schnorr_verify, tagged,
};
use crate::dkg::{
    build_threshold_keys, build_view_pair, check_view_secret, verify_moderator_share,
    verify_party_share, BUYER_PARTICIPANT, MODERATOR_PARTICIPANT, VENDOR_PARTICIPANT,
};
use crate::funding::{
    check_key_images_unspent, scan_funding, FundingScan, PartialKeyImage, MAX_ESCROW_INPUTS,
};
use crate::spend::{
    build_verified_spend, start_spend, SpendAwaitingPreprocess, SpendPreprocess, SpendProposal,
};
use crate::terms::{ModeratorRecord, Policy, SignedTerms};
use crate::vencrypt::VerifiableShare;
use crate::wire::{Reader, Writer, MEMO_MAX};
use crate::{Error, Party};

const LETTER_MAGIC: &[u8; 4] = b"OBXD";
const LETTER_VERSION: u8 = 1;
const RULING_MAGIC: &[u8; 4] = b"OBXG";
const RULING_VERSION: u8 = 1;
const CASE_SNAP_MAGIC: &[u8; 4] = b"OBMC";
const CASE_SNAP_VERSION: u8 = 1;
const RULED_SNAP_MAGIC: &[u8; 4] = b"OBMR";
const RULED_SNAP_VERSION: u8 = 1;

/// Moderator's long-term ruling-signing secret and XMR share-encryption secret.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct ModeratorKeys {
    ruling_secret: Scalar,
    encryption_secret: Scalar,
}

impl ModeratorKeys {
    pub fn random() -> Self {
        let ruling_secret = *random_nonzero_scalar();
        let encryption_secret = loop {
            let candidate = *random_nonzero_scalar();
            if candidate != ruling_secret {
                break candidate;
            }
        };
        Self {
            ruling_secret,
            encryption_secret,
        }
    }

    pub fn from_seed(seed: &[u8]) -> Result<Self, Error> {
        let ruling_secret = crate::crypto::tagged_scalar("ob-xmr-escrow/mod-ruling/v1", &[seed]);
        let encryption_secret = crate::crypto::tagged_scalar("ob-xmr-escrow/mod-encryption/v1", &[seed]);
        Self::from_scalars(ruling_secret, encryption_secret)
    }

    pub fn from_scalars(ruling_secret: Scalar, encryption_secret: Scalar) -> Result<Self, Error> {
        if ruling_secret == Scalar::ZERO
            || encryption_secret == Scalar::ZERO
            || ruling_secret == encryption_secret
        {
            return Err(Error::WrongKey);
        }
        Ok(Self {
            ruling_secret,
            encryption_secret,
        })
    }

    pub fn record(&self, filing_fee_piconero: u64, policy: Policy) -> Result<ModeratorRecord, Error> {
        let record = ModeratorRecord {
            ruling_key: point_to_bytes(&basepoint_mul(&self.ruling_secret)),
            encryption_key: point_to_bytes(&basepoint_mul(&self.encryption_secret)),
            filing_fee_piconero,
            policy,
        };
        record.validate()?;
        Ok(record)
    }

    pub(crate) fn encryption_secret(&self) -> &Scalar {
        &self.encryption_secret
    }

    pub(crate) fn ruling_secret(&self) -> &Scalar {
        &self.ruling_secret
    }
}

/// Unique key identifying one escrow in a [`RulingStore`]: the signed-terms digest.
///
/// Keyed only on terms (not `funding_id`) so additional outputs that reach 10 confirmations
/// after the funding deadline — or any other change to the confirmed funding set — cannot
/// open a second ruling branch for the same order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RulingKey {
    pub terms_digest: [u8; 32],
}

/// Durable or in-memory store preventing a moderator from ruling for both branches of one escrow.
pub trait RulingStore: Send + Sync {
    /// Record `winner` for `key`. Succeeds idempotently if `winner` was already recorded;
    /// returns [`Error::AlreadyRuled`] if `winner.other()` was recorded.
    fn record(&self, key: RulingKey, winner: Party) -> Result<(), Error>;
    fn get(&self, key: RulingKey) -> Result<Option<Party>, Error>;
}

/// In-memory [`RulingStore`] for tests and single-process runs.
#[derive(Default)]
pub struct MemoryRulingStore {
    inner: Mutex<HashMap<RulingKey, Party>>,
}

impl RulingStore for MemoryRulingStore {
    fn record(&self, key: RulingKey, winner: Party) -> Result<(), Error> {
        let mut map = self
            .inner
            .lock()
            .map_err(|_| Error::RulingStore("ruling store lock poisoned"))?;
        match map.get(&key).copied() {
            Some(existing) if existing == winner => Ok(()),
            Some(_) => Err(Error::AlreadyRuled),
            None => {
                map.insert(key, winner);
                Ok(())
            }
        }
    }

    fn get(&self, key: RulingKey) -> Result<Option<Party>, Error> {
        let map = self
            .inner
            .lock()
            .map_err(|_| Error::RulingStore("ruling store lock poisoned"))?;
        Ok(map.get(&key).copied())
    }
}

/// Signed binary ruling record published/returned by the moderator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeratorRuling {
    pub terms_digest: [u8; 32],
    pub funding_id: [u8; 32],
    pub winner: Party,
    pub ruling_key: [u8; 32],
    pub signature: [u8; 64],
}

impl ModeratorRuling {
    fn sign(
        keys: &ModeratorKeys,
        terms_digest: [u8; 32],
        funding_id: [u8; 32],
        winner: Party,
    ) -> Result<Self, Error> {
        let ruling_key = point_to_bytes(&basepoint_mul(keys.ruling_secret()));
        let digest = Self::digest(&terms_digest, &funding_id, winner, &ruling_key);
        let signature = schnorr_sign(keys.ruling_secret(), &digest)?;
        Ok(Self {
            terms_digest,
            funding_id,
            winner,
            ruling_key,
            signature,
        })
    }

    pub fn verify(&self) -> Result<(), Error> {
        let digest = Self::digest(
            &self.terms_digest,
            &self.funding_id,
            self.winner,
            &self.ruling_key,
        );
        schnorr_verify(&self.ruling_key, &digest, &self.signature)
    }

    /// Returns `true` if `self` and `other` are both valid signed rulings by the same moderator
    /// for the same escrow (same terms digest) that award opposite parties.
    ///
    /// `funding_id` may differ: late-confirmed outputs change the funding digest without
    /// creating a new escrow, so opposite winners under different funding ids still equivocate.
    pub fn is_equivocation(&self, other: &Self) -> bool {
        self.verify().is_ok()
            && other.verify().is_ok()
            && self.ruling_key == other.ruling_key
            && self.terms_digest == other.terms_digest
            && self.winner != other.winner
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(RULING_MAGIC, RULING_VERSION);
        w.bytes(&self.terms_digest);
        w.bytes(&self.funding_id);
        w.u8(self.winner as u8);
        w.bytes(&self.ruling_key);
        w.bytes(&self.signature);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, RULING_MAGIC, RULING_VERSION)?;
        let ruling = Self {
            terms_digest: r.array()?,
            funding_id: r.array()?,
            winner: Party::from_u8(r.u8()?)?,
            ruling_key: r.array()?,
            signature: r.array()?,
        };
        r.finish()?;
        ruling.verify()?;
        Ok(ruling)
    }

    fn digest(
        terms_digest: &[u8; 32],
        funding_id: &[u8; 32],
        winner: Party,
        ruling_key: &[u8; 32],
    ) -> [u8; 32] {
        tagged(
            "ob-xmr-escrow/ruling/v1",
            &[terms_digest, funding_id, &[winner as u8], ruling_key],
        )
    }
}

/// Build and sign a self-verifying Monero dispute letter (`OBXD`, v1).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_dispute_letter(
    signed: &SignedTerms,
    claimant: Party,
    funding_id: [u8; 32],
    view_secret: &Scalar,
    claimant_mod_share: &Scalar,
    counterparty_mod_share: &VerifiableShare,
    partial_key_images: &[PartialKeyImage],
    memo: &[u8],
    claimant_signing_secret: &Scalar,
) -> Result<Vec<u8>, Error> {
    if memo.len() > MEMO_MAX {
        return Err(Error::InvalidParams("dispute memo is too long"));
    }
    if partial_key_images.is_empty() || partial_key_images.len() > MAX_ESCROW_INPUTS {
        return Err(Error::InvalidParams("invalid partial key image count"));
    }
    let mut w = Writer::new(LETTER_MAGIC, LETTER_VERSION);
    w.var(&signed.encode());
    w.u8(claimant as u8);
    w.bytes(&funding_id);
    w.scalar(view_secret);
    w.scalar(claimant_mod_share);
    counterparty_mod_share.write(&mut w);
    w.u32(partial_key_images.len() as u32);
    for pki in partial_key_images {
        pki.write(&mut w);
    }
    w.var(memo);
    let sig = schnorr_sign(claimant_signing_secret, &letter_digest(w.as_slice()))?;
    w.bytes(&sig);
    Ok(w.finish())
}

fn letter_digest(body: &[u8]) -> [u8; 32] {
    tagged("ob-xmr-escrow/dispute-letter/v1", &[body])
}

/// Decoded, fully verified dispute case ready for the moderator to rule on.
pub struct ModeratorCase {
    signed: SignedTerms,
    claimant: Party,
    memo: Vec<u8>,
    funding: FundingScan,
    share_scalar: Zeroizing<Scalar>,
    view_secret: Zeroizing<Scalar>,
    view_pair: ViewPair,
    threshold_keys: ThresholdKeys<Ed25519>,
    reconstructed_key_images: Vec<[u8; 32]>,
}

impl ModeratorCase {
    pub fn encode_snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new(CASE_SNAP_MAGIC, CASE_SNAP_VERSION);
        w.var(&self.signed.encode());
        w.u8(self.claimant as u8);
        w.var(&self.memo);
        self.funding.write(&mut w);
        w.bytes(&self.share_scalar.to_bytes());
        w.bytes(&self.view_secret.to_bytes());
        w.u32(self.reconstructed_key_images.len() as u32);
        for ki in &self.reconstructed_key_images {
            w.bytes(ki);
        }
        w.finish()
    }

    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, CASE_SNAP_MAGIC, CASE_SNAP_VERSION)?;
        let signed = SignedTerms::decode(r.var(64 * 1024)?)?;
        let claimant = Party::from_u8(r.u8()?)?;
        let memo = r.var(MEMO_MAX)?.to_vec();
        let funding = FundingScan::read(&mut r)?;
        let share_scalar = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let view_secret = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let ki_count = r.u32()? as usize;
        if ki_count > MAX_ESCROW_INPUTS {
            return Err(Error::Malformed);
        }
        let mut reconstructed_key_images = Vec::with_capacity(ki_count);
        for _ in 0..ki_count {
            reconstructed_key_images.push(r.array()?);
        }
        r.finish()?;
        let view_pair = build_view_pair(&signed.terms, view_secret.clone())?;
        let threshold_keys = build_threshold_keys(&signed.terms, MODERATOR_PARTICIPANT, share_scalar.clone())?;
        Ok(Self {
            signed,
            claimant,
            memo,
            funding,
            share_scalar,
            view_secret,
            view_pair,
            threshold_keys,
            reconstructed_key_images,
        })
    }

    pub fn signed_terms(&self) -> &SignedTerms {
        &self.signed
    }

    pub fn claimant(&self) -> Party {
        self.claimant
    }

    pub fn memo(&self) -> &[u8] {
        &self.memo
    }

    pub fn funding(&self) -> &FundingScan {
        &self.funding
    }

    pub fn key_images(&self) -> &[[u8; 32]] {
        &self.reconstructed_key_images
    }

    pub fn ruling_key(&self) -> RulingKey {
        RulingKey {
            terms_digest: self.signed.digest(),
        }
    }

    /// Record a binary ruling (`winner = Buyer` or `Vendor`) in `store` and sign [`ModeratorRuling`].
    ///
    /// Fails with [`Error::FundingWindowOpen`] if the funding tip has not passed the funding
    /// deadline, or [`Error::AlreadyRuled`] if `store` already recorded the opposite winner.
    pub fn rule(
        self,
        keys: &ModeratorKeys,
        winner: Party,
        store: &dyn RulingStore,
    ) -> Result<(ModeratorRuledCase, ModeratorRuling), Error> {
        // Defense in depth: verify_letter already gates on tip, but refuse again here so a
        // case cannot be ruled while its observed funding tip is still inside the window.
        if self.funding.tip <= self.signed.terms.params.funding_deadline_height {
            return Err(Error::FundingWindowOpen);
        }
        let key = self.ruling_key();
        store.record(key, winner)?;
        let ruling = ModeratorRuling::sign(
            keys,
            key.terms_digest,
            self.funding.funding_id,
            winner,
        )?;
        Ok((
            ModeratorRuledCase {
                signed: self.signed,
                winner,
                funding: self.funding,
                share_scalar: self.share_scalar,
                view_secret: self.view_secret,
                view_pair: self.view_pair,
                threshold_keys: self.threshold_keys,
            },
            ruling,
        ))
    }
}

/// A ruled Monero escrow case locked to a single binary `winner`, ready to co-sign FROSTLASS with that winner.
pub struct ModeratorRuledCase {
    signed: SignedTerms,
    winner: Party,
    funding: FundingScan,
    share_scalar: Zeroizing<Scalar>,
    view_secret: Zeroizing<Scalar>,
    view_pair: ViewPair,
    threshold_keys: ThresholdKeys<Ed25519>,
}

impl ModeratorRuledCase {
    pub fn encode_snapshot(&self) -> Vec<u8> {
        let mut w = Writer::new(RULED_SNAP_MAGIC, RULED_SNAP_VERSION);
        w.var(&self.signed.encode());
        w.u8(self.winner as u8);
        self.funding.write(&mut w);
        w.bytes(&self.share_scalar.to_bytes());
        w.bytes(&self.view_secret.to_bytes());
        w.finish()
    }

    pub fn decode_snapshot(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, RULED_SNAP_MAGIC, RULED_SNAP_VERSION)?;
        let signed = SignedTerms::decode(r.var(64 * 1024)?)?;
        let winner = Party::from_u8(r.u8()?)?;
        let funding = FundingScan::read(&mut r)?;
        let share_scalar = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let view_secret = crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        r.finish()?;
        let view_pair = build_view_pair(&signed.terms, view_secret.clone())?;
        let threshold_keys = build_threshold_keys(&signed.terms, MODERATOR_PARTICIPANT, share_scalar.clone())?;
        Ok(Self {
            signed,
            winner,
            funding,
            share_scalar,
            view_secret,
            view_pair,
            threshold_keys,
        })
    }

    pub fn signed_terms(&self) -> &SignedTerms {
        &self.signed
    }

    pub fn funding(&self) -> &FundingScan {
        &self.funding
    }

    pub fn winner(&self) -> Party {
        self.winner
    }

    /// Verify `proposal` pays `self.winner` according to `self.signed` and `self.funding`,
    /// then start round 1 of FROSTLASS co-signing with the winning party.
    pub fn cosign_spend(
        &self,
        proposal: &SpendProposal,
    ) -> Result<(SpendAwaitingPreprocess, SpendPreprocess), Error> {
        let peer_id = match self.winner {
            Party::Buyer => BUYER_PARTICIPANT,
            Party::Vendor => VENDOR_PARTICIPANT,
        };
        let view_bytes = Zeroizing::new(self.view_secret.to_bytes());
        let verified = build_verified_spend(
            &self.signed,
            &self.funding,
            &self.view_pair,
            &view_bytes,
            proposal,
            self.winner,
            &self.signed.terms.params.moderator.policy,
        )?;
        start_spend(
            self.threshold_keys.clone(),
            verified.signable,
            peer_id,
            proposal.attempt,
        )
    }
}

/// Entry point for moderator dispute verification.
pub struct Moderator;

impl Moderator {
    /// Verify a [`DisputeLetter`] completely before decrypting the counterparty's share:
    /// 1. Check signatures, moderator record match, policy, and that `chain.tip()` is past the
    ///    funding deadline but not past the dispute deadline,
    /// 2. Verify `view_secret` (`a * G == A`), `claimant_mod_share` (`f_X(3) * G == X_0 + 3*X_1`),
    ///    and `counterparty_mod_share`'s `VEnc` proof against `Y_0 + 3*Y_1`,
    /// 3. Scan `created_height..=funding_deadline_height` on `chain` to verify confirmed, unlocked
    ///    funding `>= funding_piconero` matching `funding_id`,
    /// 4. Decrypt `counterparty_mod_share` -> combine `s_M`, verify `s_M * G == S_3`,
    /// 5. Verify every `PartialKeyImage` DLEQ proof, reconstruct true key images `I`, and verify
    ///    none is spent in `funding.first_height..=funding.tip` without calling `is_key_image_spent`.
    pub fn verify_letter(
        keys: &ModeratorKeys,
        record: &ModeratorRecord,
        letter_bytes: &[u8],
        chain: &dyn XmrChain,
    ) -> Result<ModeratorCase, Error> {
        record.validate()?;
        if point_to_bytes(&basepoint_mul(keys.ruling_secret())) != record.ruling_key
            || point_to_bytes(&basepoint_mul(keys.encryption_secret())) != record.encryption_key
        {
            return Err(Error::WrongKey);
        }

        let mut r = Reader::new(letter_bytes, LETTER_MAGIC, LETTER_VERSION)?;
        let signed = SignedTerms::decode(r.var(usize::MAX)?)?;
        let claimant = Party::from_u8(r.u8()?)?;
        let funding_id = r.array()?;
        let view_secret = Zeroizing::new(r.scalar()?);
        let claimant_mod_share = Zeroizing::new(r.scalar()?);
        let counterparty_mod_share = VerifiableShare::read(&mut r)?;
        let pki_count = r.u32()? as usize;
        if pki_count == 0 || pki_count > MAX_ESCROW_INPUTS {
            return Err(Error::Malformed);
        }
        let mut partial_key_images = Vec::with_capacity(pki_count);
        for _ in 0..pki_count {
            partial_key_images.push(PartialKeyImage::read(&mut r)?);
        }
        let memo = r.var(MEMO_MAX)?.to_vec();
        let body_end = r.position();
        let signature = r.array()?;
        r.finish()?;

        // 1. Validate terms, moderator match, signature, and height windows BEFORE any chain scan or decryption.
        if &signed.terms.params.moderator != record {
            return Err(Error::ModeratorMismatch);
        }
        signed.terms.validate(&record.policy)?;
        schnorr_verify(
            signed.terms.party_signing_key(claimant),
            &letter_digest(&letter_bytes[..body_end]),
            &signature,
        )?;

        let tip = chain.tip().map_err(Error::Chain)?;
        // Refuse while the funding window is still open: otherwise a letter's funding_id only
        // commits to outputs confirmed so far, and later outputs (or late 10-conf) yield a
        // different id for the same terms.
        if tip <= signed.terms.params.funding_deadline_height {
            return Err(Error::FundingWindowOpen);
        }
        if tip > signed.terms.params.dispute_deadline_height {
            return Err(Error::DisputeWindowClosed);
        }

        // 2. Verify view key, claimant's own share half, and counterparty's VEnc proof BEFORE decrypting.
        check_view_secret(&signed.terms, &view_secret)?;
        verify_party_share(
            &claimant_mod_share,
            signed.terms.party_commit(claimant),
            MODERATOR_PARTICIPANT,
        )?;
        let counterparty = claimant.other();
        verify_moderator_share(
            &counterparty_mod_share,
            signed.terms.party_commit(counterparty),
            &signed.terms.params,
            counterparty,
        )?;

        // 3. Scan funding on the moderator's own Monero daemon.
        let view_pair = build_view_pair(&signed.terms, view_secret.clone())?;
        let p = &signed.terms.params;
        let funding = scan_funding(
            chain,
            &view_pair,
            p.created_height,
            p.funding_deadline_height,
            p.funding_piconero,
        )?;
        if funding.funding_id != funding_id {
            return Err(Error::BadFunding(
                "dispute letter funding_id does not match chain funding scan",
            ));
        }
        if partial_key_images.len() != funding.outputs.len() {
            return Err(Error::BadProof);
        }

        // 4. Decrypt counterparty's share half and build moderator's 2-of-3 FROST ThresholdKeys.
        let counterparty_scalar = counterparty_mod_share.open(keys.encryption_secret())?;
        let mod_share = Zeroizing::new(*claimant_mod_share + *counterparty_scalar);
        let threshold_keys =
            build_threshold_keys(&signed.terms, MODERATOR_PARTICIPANT, mod_share.clone())?;

        // 5. Verify partial key-image DLEQ proofs, reconstruct true key images, and check unspent.
        let claimant_id = match claimant {
            Party::Buyer => BUYER_PARTICIPANT,
            Party::Vendor => VENDOR_PARTICIPANT,
        };
        let terms_digest = signed.digest();
        let mut reconstructed = Vec::with_capacity(funding.outputs.len());
        for (pki, item) in partial_key_images.iter().zip(&funding.outputs) {
            let image = pki.verify_and_reconstruct(
                &signed.terms,
                &terms_digest,
                claimant_id,
                &mod_share,
                &item.output,
            )?;
            reconstructed.push(image);
        }
        check_key_images_unspent(chain, &reconstructed, funding.first_height, funding.tip)?;

        Ok(ModeratorCase {
            signed,
            claimant,
            memo,
            funding,
            share_scalar: mod_share,
            view_secret,
            view_pair,
            threshold_keys,
            reconstructed_key_images: reconstructed,
        })
    }
}
