//! Verifiable encryption of a moderator Shamir share half to the moderator's Ed25519 key.
//!
//! A canonical Ed25519 scalar `s < l` has at most 253 bits (since `l < 2^253`).
//! Each bit `b_i` is encrypted with exponential ElGamal under `K_xmr`:
//! `(A_i, B_i) = (r_i G, r_i K_xmr + b_i G)`, accompanied by a [`BitProof`] that `b_i ∈ {0, 1}`.
//! A [`Dleq`] proves `log_G(Σ 2^i A_i) = log_{K_xmr}(Σ 2^i B_i - T)`, binding the bits
//! to `T = sG`. Serialized size is 48,672 bytes (~47.5 KiB), leaving ample room under
//! OpenBazaar's 64 KiB `tormail` letter limit.

use curve25519_dalek::constants::ED25519_BASEPOINT_POINT;
use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::{Identity, IsIdentity};
use zeroize::Zeroizing;

use crate::crypto::{basepoint_mul, point_to_bytes, random_nonzero_scalar, tagged};
use crate::proofs::{BitProof, Dleq};
use crate::wire::{Reader, Writer};
use crate::Error;

/// Ed25519 group order `l < 2^253`, so every canonical scalar fits in 253 bits.
pub const SHARE_BITS: usize = 253;
const DIGEST_TAG: &str = "ob-xmr-escrow/vencrypt/v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiableShare {
    point: EdwardsPoint,
    ciphertexts: Vec<(EdwardsPoint, EdwardsPoint)>,
    bit_proofs: Vec<BitProof>,
    link: Dleq,
}

impl VerifiableShare {
    /// Encrypt `secret` to `moderator_key` (`K_xmr`), bound to context `ctx`.
    pub fn encrypt(
        secret: &Scalar,
        moderator_key: &EdwardsPoint,
        ctx: &[u8; 32],
    ) -> Result<Self, Error> {
        if *secret == Scalar::ZERO {
            return Err(Error::WrongKey);
        }
        if !moderator_key.is_torsion_free() || moderator_key.is_identity() {
            return Err(Error::WrongKey);
        }
        let point = basepoint_mul(secret);
        let bits = Zeroizing::new(bits_le(secret));
        let mut randomness: Vec<Zeroizing<Scalar>> = Vec::with_capacity(SHARE_BITS);
        let mut ciphertexts = Vec::with_capacity(SHARE_BITS);
        for &bit in bits.iter() {
            let (r, a, b) = loop {
                let r = random_nonzero_scalar();
                let a = basepoint_mul(&r);
                let masked = *r * *moderator_key;
                let b = if bit {
                    masked + ED25519_BASEPOINT_POINT
                } else {
                    masked
                };
                if !a.is_identity() && !b.is_identity() {
                    break (r, a, b);
                }
            };
            randomness.push(r);
            ciphertexts.push((a, b));
        }
        let digest = digest(ctx, moderator_key, &point, &ciphertexts);
        let bit_proofs = bits
            .iter()
            .zip(&randomness)
            .zip(&ciphertexts)
            .enumerate()
            .map(|(i, ((&bit, r), (a, b)))| {
                BitProof::prove(bit, r, moderator_key, a, b, &digest, i as u32)
            })
            .collect();
        let rho = Zeroizing::new(horner_scalar(&randomness));
        if *rho == Scalar::ZERO {
            return Err(Error::BadProof);
        }
        let (a_sum, target) = link_points(&ciphertexts, &point)?;
        let link = Dleq::prove(&rho, moderator_key, &a_sum, &target, &digest)?;
        Ok(Self {
            point,
            ciphertexts,
            bit_proofs,
            link,
        })
    }

    /// Public commitment `T = sG` for the encrypted scalar.
    pub fn point(&self) -> EdwardsPoint {
        self.point
    }

    /// Verify every bit proof, the DLEQ link, and that the encrypted scalar commits to `expected_point`.
    pub fn verify(
        &self,
        moderator_key: &EdwardsPoint,
        expected_point: &EdwardsPoint,
        ctx: &[u8; 32],
    ) -> Result<(), Error> {
        if !moderator_key.is_torsion_free() || moderator_key.is_identity() {
            return Err(Error::WrongKey);
        }
        if !self.point.is_torsion_free() || self.point.is_identity() || self.point != *expected_point
        {
            return Err(Error::BadProof);
        }
        if self.ciphertexts.len() != SHARE_BITS || self.bit_proofs.len() != SHARE_BITS {
            return Err(Error::BadProof);
        }
        let digest = digest(ctx, moderator_key, &self.point, &self.ciphertexts);
        for (i, ((a, b), proof)) in self.ciphertexts.iter().zip(&self.bit_proofs).enumerate() {
            proof.verify(moderator_key, a, b, &digest, i as u32)?;
        }
        let (a_sum, target) = link_points(&self.ciphertexts, &self.point)?;
        self.link.verify(moderator_key, &a_sum, &target, &digest)
    }

    /// Decrypt with the moderator's encryption secret `k_xmr`. Always call [`Self::verify`] first.
    pub fn open(&self, moderator_secret: &Scalar) -> Result<Zeroizing<Scalar>, Error> {
        if *moderator_secret == Scalar::ZERO {
            return Err(Error::WrongKey);
        }
        if self.ciphertexts.len() != SHARE_BITS {
            return Err(Error::BadProof);
        }
        let mut acc = Zeroizing::new(Scalar::ZERO);
        for (a, b) in self.ciphertexts.iter().rev() {
            let plain = *b - *moderator_secret * *a;
            *acc = *acc + *acc;
            if plain == ED25519_BASEPOINT_POINT {
                *acc += Scalar::ONE;
            } else if !plain.is_identity() {
                return Err(Error::BadProof);
            }
        }
        if *acc == Scalar::ZERO || basepoint_mul(&acc) != self.point {
            return Err(Error::BadProof);
        }
        Ok(acc)
    }

    pub fn write(&self, w: &mut Writer) {
        w.point(&self.point);
        for ((a, b), proof) in self.ciphertexts.iter().zip(&self.bit_proofs) {
            w.point(a);
            w.point(b);
            proof.write(w);
        }
        self.link.write(w);
    }

    pub fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let point = r.point()?;
        let mut ciphertexts = Vec::with_capacity(SHARE_BITS);
        let mut bit_proofs = Vec::with_capacity(SHARE_BITS);
        for _ in 0..SHARE_BITS {
            ciphertexts.push((r.point()?, r.point()?));
            bit_proofs.push(BitProof::read(r)?);
        }
        Ok(Self {
            point,
            ciphertexts,
            bit_proofs,
            link: Dleq::read(r)?,
        })
    }

    #[cfg(test)]
    pub(crate) fn corrupt_bit(&mut self, index: usize) {
        let (a, b) = self.ciphertexts[index];
        self.ciphertexts[index] = (a, b + ED25519_BASEPOINT_POINT);
    }
}

fn bits_le(secret: &Scalar) -> [bool; SHARE_BITS] {
    let bytes = Zeroizing::new(secret.to_bytes());
    let mut bits = [false; SHARE_BITS];
    for (i, bit) in bits.iter_mut().enumerate() {
        *bit = ((bytes[i / 8] >> (i % 8)) & 1) == 1;
    }
    bits
}

/// `Σ 2^i x_i`, most significant term first.
fn horner_scalar(values: &[Zeroizing<Scalar>]) -> Scalar {
    values
        .iter()
        .rev()
        .fold(Scalar::ZERO, |acc, value| acc + acc + **value)
}

fn horner_point(points: impl DoubleEndedIterator<Item = EdwardsPoint>) -> EdwardsPoint {
    points
        .rev()
        .fold(EdwardsPoint::identity(), |acc, point| acc + acc + point)
}

/// `(Σ 2^i A_i, Σ 2^i B_i - T)`.
fn link_points(
    ciphertexts: &[(EdwardsPoint, EdwardsPoint)],
    point: &EdwardsPoint,
) -> Result<(EdwardsPoint, EdwardsPoint), Error> {
    let a_sum = horner_point(ciphertexts.iter().map(|(a, _)| *a));
    let target = horner_point(ciphertexts.iter().map(|(_, b)| *b)) - *point;
    if a_sum.is_identity() || target.is_identity() {
        return Err(Error::BadProof);
    }
    Ok((a_sum, target))
}

fn digest(
    ctx: &[u8; 32],
    moderator_key: &EdwardsPoint,
    point: &EdwardsPoint,
    ciphertexts: &[(EdwardsPoint, EdwardsPoint)],
) -> [u8; 32] {
    let mut body = Vec::with_capacity(ciphertexts.len() * 64);
    for (a, b) in ciphertexts {
        body.extend_from_slice(&point_to_bytes(a));
        body.extend_from_slice(&point_to_bytes(b));
    }
    tagged(
        DIGEST_TAG,
        &[
            ctx,
            &point_to_bytes(moderator_key),
            &point_to_bytes(point),
            &body,
        ],
    )
}
