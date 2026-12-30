//! 2-party Shamir DKG with offline-moderator verifiable share delivery.
//!
//! Buyer (participant 1) and Vendor (participant 2) each sample a degree-1
//! polynomial `f_X(x) = x_0 + x_1 * x (mod l)` and a view-key half `a_X`.
//! Combined:
//! - Spend secret: `s = b_0 + v_0`, group public spend key `S = B_0 + V_0`.
//! - Shared private view key: `a = a_B + a_V`, public view key `A = A_B + A_V`.
//! - Participant shares (`t = 2, n = 3` Lagrange):
//!   - Buyer (`x = 1`): `s_B = f_B(1) + f_V(1)`
//!   - Vendor (`x = 2`): `s_V = f_B(2) + f_V(2)`
//!   - Moderator (`x = 3`): `s_M = f_B(3) + f_V(3)`, never sent to the moderator
//!     at setup; instead each side verifiably encrypts `f_X(3)` to `K_xmr` so the
//!     counterparty verifies it before funding/shipping.

use std::collections::HashMap;

use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use dalek_ff_group as dfg;
use frost::curve::Ed25519;
use frost::dkg::{Interpolation, ThresholdKeys, ThresholdParams};
use frost::Participant;
use monero_ed25519::{Point as MoneroPoint, Scalar as MoneroScalar};
use monero_wallet::ViewPair;
use openbazaar_xmr::{MoneroAddress, XmrNetwork};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::crypto::{basepoint_mul, point_to_bytes, random_nonzero_scalar, tagged};
use crate::proofs::Pok;
use crate::terms::{EscrowParams, EscrowTerms, PartyCommitment};
use crate::vencrypt::VerifiableShare;
use crate::wire::{Reader, Writer};
use crate::{Error, Party};

pub const BUYER_PARTICIPANT: u16 = 1;
pub const VENDOR_PARTICIPANT: u16 = 2;
pub const MODERATOR_PARTICIPANT: u16 = 3;

pub fn participant(id: u16) -> Participant {
    Participant::new(id).expect("participant id is non-zero")
}

/// One party's private DKG polynomial `(x_0, x_1)` and view-key half `a_X`.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct PartySecret {
    spend_const: Scalar,
    spend_coeff: Scalar,
    view_half: Scalar,
}

impl PartySecret {
    pub fn random() -> Self {
        Self {
            spend_const: *random_nonzero_scalar(),
            spend_coeff: *random_nonzero_scalar(),
            view_half: *random_nonzero_scalar(),
        }
    }

    pub fn from_scalars(
        spend_const: Scalar,
        spend_coeff: Scalar,
        view_half: Scalar,
    ) -> Result<Self, Error> {
        if spend_const == Scalar::ZERO || spend_coeff == Scalar::ZERO || view_half == Scalar::ZERO {
            return Err(Error::WrongKey);
        }
        Ok(Self {
            spend_const,
            spend_coeff,
            view_half,
        })
    }

    pub fn spend_const(&self) -> &Scalar {
        &self.spend_const
    }

    pub fn view_half(&self) -> &Scalar {
        &self.view_half
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.bytes(&self.spend_const.to_bytes());
        w.bytes(&self.spend_coeff.to_bytes());
        w.bytes(&self.view_half.to_bytes());
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let spend_const = *crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let spend_coeff = *crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        let view_half = *crate::crypto::nonzero_scalar_from_bytes(&r.array()?)?;
        Self::from_scalars(spend_const, spend_coeff, view_half)
    }

    pub fn commitment(&self) -> PartyCommitment {
        PartyCommitment {
            spend_const: point_to_bytes(&basepoint_mul(&self.spend_const)),
            spend_coeff: point_to_bytes(&basepoint_mul(&self.spend_coeff)),
            view_half: point_to_bytes(&basepoint_mul(&self.view_half)),
        }
    }

    /// Evaluate `f_X(x) = x_0 + x * x_1 (mod l)` for `x ∈ {1, 2, 3}`.
    pub fn eval(&self, x: u16) -> Result<Zeroizing<Scalar>, Error> {
        let value = Zeroizing::new(self.spend_const + Scalar::from(u64::from(x)) * self.spend_coeff);
        if *value == Scalar::ZERO {
            return Err(Error::WrongKey);
        }
        Ok(value)
    }

    /// Prove knowledge of `(x_0, x_1, a_X)` bound to `(params_digest, party)`.
    pub fn prove_commitments(&self, params: &EscrowParams, party: Party) -> Result<CommitProofs, Error> {
        let base = commit_ctx(params, party);
        Ok(CommitProofs {
            spend_const: Pok::prove(&self.spend_const, &tagged("ob-xmr-escrow/pok-c0/v1", &[&base]))?,
            spend_coeff: Pok::prove(&self.spend_coeff, &tagged("ob-xmr-escrow/pok-c1/v1", &[&base]))?,
            view_half: Pok::prove(&self.view_half, &tagged("ob-xmr-escrow/pok-v/v1", &[&base]))?,
        })
    }

    /// Verifiably encrypt `f_X(3)` to the moderator's `K_xmr`, bound to `(params_digest, party)`.
    pub fn encrypt_moderator_share(
        &self,
        params: &EscrowParams,
        party: Party,
    ) -> Result<VerifiableShare, Error> {
        let share = self.eval(MODERATOR_PARTICIPANT)?;
        let mod_key = params.moderator.encryption_point()?;
        let ctx = mod_share_ctx(params, party);
        VerifiableShare::encrypt(&share, &mod_key, &ctx)
    }
}

/// Three Schnorr PoKs proving knowledge of `(x_0, x_1, a_X)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommitProofs {
    pub spend_const: Pok,
    pub spend_coeff: Pok,
    pub view_half: Pok,
}

impl CommitProofs {
    pub fn verify(
        &self,
        commit: &PartyCommitment,
        params: &EscrowParams,
        party: Party,
    ) -> Result<(), Error> {
        let (c0, c1, a) = commit.points()?;
        let base = commit_ctx(params, party);
        self.spend_const
            .verify(&c0, &tagged("ob-xmr-escrow/pok-c0/v1", &[&base]))?;
        self.spend_coeff
            .verify(&c1, &tagged("ob-xmr-escrow/pok-c1/v1", &[&base]))?;
        self.view_half
            .verify(&a, &tagged("ob-xmr-escrow/pok-v/v1", &[&base]))?;
        Ok(())
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        self.spend_const.write(w);
        self.spend_coeff.write(w);
        self.view_half.write(w);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            spend_const: Pok::read(r)?,
            spend_coeff: Pok::read(r)?,
            view_half: Pok::read(r)?,
        })
    }
}

pub fn commit_ctx(params: &EscrowParams, party: Party) -> [u8; 32] {
    tagged(
        "ob-xmr-escrow/dkg-commit/v1",
        &[&params.digest(), &[party as u8]],
    )
}

pub fn mod_share_ctx(params: &EscrowParams, party: Party) -> [u8; 32] {
    tagged(
        "ob-xmr-escrow/mod-share/v1",
        &[&params.digest(), &[party as u8]],
    )
}

/// Verify a party's `VEnc_{K_xmr}(f_X(3))` against its committed polynomial `X_0 + 3 * X_1`.
pub fn verify_moderator_share(
    share: &VerifiableShare,
    commit: &PartyCommitment,
    params: &EscrowParams,
    party: Party,
) -> Result<(), Error> {
    let mod_key = params.moderator.encryption_point()?;
    let expected = commit.eval_point(MODERATOR_PARTICIPANT)?;
    let ctx = mod_share_ctx(params, party);
    share.verify(&mod_key, &expected, &ctx)
}

/// Verify a counterparty's scalar share `f_Y(target_id)` against `Y_0 + target_id * Y_1`.
pub fn verify_party_share(
    share: &Scalar,
    sender_commit: &PartyCommitment,
    target_id: u16,
) -> Result<(), Error> {
    if *share == Scalar::ZERO {
        return Err(Error::WrongKey);
    }
    let expected = sender_commit.eval_point(target_id)?;
    if basepoint_mul(share) != expected {
        return Err(Error::BadProof);
    }
    Ok(())
}

/// Verify a party's revealed view-key half `a_Y` against `A_Y`.
pub fn verify_view_half(half: &Scalar, commit: &PartyCommitment) -> Result<(), Error> {
    if *half == Scalar::ZERO {
        return Err(Error::WrongKey);
    }
    let (_, _, expected) = commit.points()?;
    if basepoint_mul(half) != expected {
        return Err(Error::BadProof);
    }
    Ok(())
}

/// Construct `modular_frost::ThresholdKeys<Ed25519>` for participant `id ∈ {1, 2, 3}`
/// from the verified `EscrowTerms` and that participant's combined Shamir share `s_id`.
pub fn build_threshold_keys(
    terms: &EscrowTerms,
    id: u16,
    secret_share: Zeroizing<Scalar>,
) -> Result<ThresholdKeys<Ed25519>, Error> {
    if *secret_share == Scalar::ZERO {
        return Err(Error::WrongKey);
    }
    let expected_self = terms.verification_share(id)?;
    if basepoint_mul(&secret_share) != expected_self {
        return Err(Error::WrongKey);
    }
    let expected_group = terms.group_spend_key()?;

    let mut shares = HashMap::with_capacity(3);
    for pid in 1u16..=3 {
        let pt = terms.verification_share(pid)?;
        shares.insert(participant(pid), dfg::EdwardsPoint(pt));
    }

    let params = ThresholdParams::new(2, 3, participant(id))
        .map_err(|_| Error::InvalidParams("bad threshold params"))?;
    let keys = ThresholdKeys::<Ed25519>::new(
        params,
        Interpolation::Lagrange,
        secret_share,
        shares,
    )
    .map_err(|_| Error::InvalidParams("failed to construct FROST threshold keys"))?;

    if keys.group_key().0 != expected_group {
        return Err(Error::WrongKey);
    }
    Ok(keys)
}

/// Build the escrow's Monero `ViewPair` `(S, a)` after verifying `a * G == A`.
pub fn build_view_pair(terms: &EscrowTerms, view_secret: Zeroizing<Scalar>) -> Result<ViewPair, Error> {
    if *view_secret == Scalar::ZERO {
        return Err(Error::WrongKey);
    }
    let spend = terms.group_spend_key()?;
    let expected_view = terms.group_view_key()?;
    if basepoint_mul(&view_secret) != expected_view {
        return Err(Error::WrongKey);
    }
    ViewPair::new(
        MoneroPoint::from(spend),
        Zeroizing::new(MoneroScalar::from(*view_secret)),
    )
    .map_err(|_| Error::WrongKey)
}

/// The one-time Monero escrow address `(S, A)` on `network`.
pub fn escrow_address(view_pair: &ViewPair, network: XmrNetwork) -> MoneroAddress {
    view_pair.legacy_address(network.address_network())
}

/// Verify a combined view secret `a` matches `terms.group_view_key()` and return its point `S`.
pub fn check_view_secret(terms: &EscrowTerms, view_secret: &Scalar) -> Result<EdwardsPoint, Error> {
    if *view_secret == Scalar::ZERO {
        return Err(Error::WrongKey);
    }
    if basepoint_mul(view_secret) != terms.group_view_key()? {
        return Err(Error::WrongKey);
    }
    terms.group_spend_key()
}
