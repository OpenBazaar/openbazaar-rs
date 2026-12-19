//! Non-interactive prime-order sigma proofs over Ed25519.
//!
//! * [`Pok`]: Schnorr proof of knowledge of `x` with `X = xG`.
//! * [`Dleq`]: Chaum-Pedersen proof that `A = xG` and `B = xH` for the same `x`.
//! * [`BitProof`]: Cramer-Damgård-Schoenmakers OR of two Chaum-Pedersen statements,
//!   proving an exponential ElGamal ciphertext `(A, B) = (rG, rM + bG)` encrypts `b ∈ {0, 1}`.
//!
//! All verified points must lie in the prime-order Ed25519 subgroup (`is_torsion_free()`).

use curve25519_dalek::constants::ED25519_BASEPOINT_POINT;
use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;

use crate::crypto::{basepoint_mul, point_to_bytes, random_nonzero_scalar, tagged_scalar};
use crate::wire::{Reader, Writer};
use crate::Error;

const POK_TAG: &str = "ob-xmr-escrow/pok/v1";
const DLEQ_TAG: &str = "ob-xmr-escrow/dleq/v1";
const BIT_TAG: &str = "ob-xmr-escrow/bit/v1";

fn check_group_point(p: &EdwardsPoint) -> Result<(), Error> {
    if !p.is_torsion_free() || p.is_identity() {
        return Err(Error::BadProof);
    }
    Ok(())
}

/// Schnorr proof of knowledge of `x` such that `X = xG`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pok {
    c: Scalar,
    z: Scalar,
}

impl Pok {
    pub fn prove(secret: &Scalar, ctx: &[u8; 32]) -> Result<Self, Error> {
        if *secret == Scalar::ZERO {
            return Err(Error::WrongKey);
        }
        let point = basepoint_mul(secret);
        let k = random_nonzero_scalar();
        let commit = basepoint_mul(&k);
        let c = tagged_scalar(
            POK_TAG,
            &[ctx, &point_to_bytes(&point), &point_to_bytes(&commit)],
        );
        Ok(Self {
            c,
            z: *k + c * *secret,
        })
    }

    pub fn verify(&self, point: &EdwardsPoint, ctx: &[u8; 32]) -> Result<(), Error> {
        check_group_point(point)?;
        let commit = basepoint_mul(&self.z) - self.c * *point;
        if commit.is_identity() {
            return Err(Error::BadProof);
        }
        let c = tagged_scalar(
            POK_TAG,
            &[ctx, &point_to_bytes(point), &point_to_bytes(&commit)],
        );
        if c != self.c {
            return Err(Error::BadProof);
        }
        Ok(())
    }

    pub fn write(&self, w: &mut Writer) {
        w.scalar(&self.c);
        w.scalar(&self.z);
    }

    pub fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            c: r.scalar()?,
            z: r.scalar()?,
        })
    }
}

/// Chaum-Pedersen proof that `A = xG` and `B = xH` for the same `x`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dleq {
    c: Scalar,
    z: Scalar,
}

impl Dleq {
    pub fn prove(
        secret: &Scalar,
        h: &EdwardsPoint,
        a: &EdwardsPoint,
        b: &EdwardsPoint,
        ctx: &[u8; 32],
    ) -> Result<Self, Error> {
        if *secret == Scalar::ZERO {
            return Err(Error::WrongKey);
        }
        check_group_point(h)?;
        check_group_point(a)?;
        check_group_point(b)?;
        let k = random_nonzero_scalar();
        let k1 = basepoint_mul(&k);
        let k2 = *k * *h;
        let c = Self::challenge(ctx, h, a, b, &k1, &k2);
        Ok(Self {
            c,
            z: *k + c * *secret,
        })
    }

    pub fn verify(
        &self,
        h: &EdwardsPoint,
        a: &EdwardsPoint,
        b: &EdwardsPoint,
        ctx: &[u8; 32],
    ) -> Result<(), Error> {
        check_group_point(h)?;
        check_group_point(a)?;
        check_group_point(b)?;
        let k1 = basepoint_mul(&self.z) - self.c * *a;
        let k2 = self.z * *h - self.c * *b;
        if k1.is_identity() || k2.is_identity() || Self::challenge(ctx, h, a, b, &k1, &k2) != self.c
        {
            return Err(Error::BadProof);
        }
        Ok(())
    }

    fn challenge(
        ctx: &[u8; 32],
        h: &EdwardsPoint,
        a: &EdwardsPoint,
        b: &EdwardsPoint,
        k1: &EdwardsPoint,
        k2: &EdwardsPoint,
    ) -> Scalar {
        tagged_scalar(
            DLEQ_TAG,
            &[
                ctx,
                &point_to_bytes(h),
                &point_to_bytes(a),
                &point_to_bytes(b),
                &point_to_bytes(k1),
                &point_to_bytes(k2),
            ],
        )
    }

    pub fn write(&self, w: &mut Writer) {
        w.scalar(&self.c);
        w.scalar(&self.z);
    }

    pub fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            c: r.scalar()?,
            z: r.scalar()?,
        })
    }
}

/// Proof that `(A, B) = (rG, rM + bG)` for some `r` and a bit `b ∈ {0, 1}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BitProof {
    c: [Scalar; 2],
    z: [Scalar; 2],
}

impl BitProof {
    pub fn prove(
        bit: bool,
        r: &Scalar,
        m: &EdwardsPoint,
        a: &EdwardsPoint,
        b: &EdwardsPoint,
        ctx: &[u8; 32],
        index: u32,
    ) -> Self {
        let targets = [*b, *b - ED25519_BASEPOINT_POINT];
        let real = bit as usize;
        let fake = 1 - real;
        let mut c = [Scalar::ZERO; 2];
        let mut z = [Scalar::ZERO; 2];
        let mut k1 = [ED25519_BASEPOINT_POINT; 2];
        let mut k2 = [ED25519_BASEPOINT_POINT; 2];

        c[fake] = *random_nonzero_scalar();
        z[fake] = *random_nonzero_scalar();
        k1[fake] = basepoint_mul(&z[fake]) - c[fake] * *a;
        k2[fake] = z[fake] * *m - c[fake] * targets[fake];

        let k = random_nonzero_scalar();
        k1[real] = basepoint_mul(&k);
        k2[real] = *k * *m;

        let total = Self::challenge(ctx, index, m, a, b, &k1, &k2);
        c[real] = total - c[fake];
        z[real] = *k + c[real] * *r;
        Self { c, z }
    }

    pub fn verify(
        &self,
        m: &EdwardsPoint,
        a: &EdwardsPoint,
        b: &EdwardsPoint,
        ctx: &[u8; 32],
        index: u32,
    ) -> Result<(), Error> {
        check_group_point(m)?;
        check_group_point(a)?;
        check_group_point(b)?;
        let targets = [*b, *b - ED25519_BASEPOINT_POINT];
        let mut k1 = [ED25519_BASEPOINT_POINT; 2];
        let mut k2 = [ED25519_BASEPOINT_POINT; 2];
        for j in 0..2 {
            k1[j] = basepoint_mul(&self.z[j]) - self.c[j] * *a;
            k2[j] = self.z[j] * *m - self.c[j] * targets[j];
        }
        let total = Self::challenge(ctx, index, m, a, b, &k1, &k2);
        if total != self.c[0] + self.c[1] {
            return Err(Error::BadProof);
        }
        Ok(())
    }

    fn challenge(
        ctx: &[u8; 32],
        index: u32,
        m: &EdwardsPoint,
        a: &EdwardsPoint,
        b: &EdwardsPoint,
        k1: &[EdwardsPoint; 2],
        k2: &[EdwardsPoint; 2],
    ) -> Scalar {
        tagged_scalar(
            BIT_TAG,
            &[
                ctx,
                &index.to_le_bytes(),
                &point_to_bytes(m),
                &point_to_bytes(a),
                &point_to_bytes(b),
                &point_to_bytes(&k1[0]),
                &point_to_bytes(&k2[0]),
                &point_to_bytes(&k1[1]),
                &point_to_bytes(&k2[1]),
            ],
        )
    }

    pub fn write(&self, w: &mut Writer) {
        for scalar in self.c.iter().chain(self.z.iter()) {
            w.scalar(scalar);
        }
    }

    pub fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            c: [r.scalar()?, r.scalar()?],
            z: [r.scalar()?, r.scalar()?],
        })
    }
}
