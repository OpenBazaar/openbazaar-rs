//! Ed25519 prime-order group helpers, tagged hashing, Schnorr signatures, and Lagrange coefficients.
//!
//! Every public point entering from the wire is checked for:
//! 1. Valid compressed Edwards Y decompression,
//! 2. Canonical encoding (`decompressed.compress().to_bytes() == bytes`),
//! 3. Prime-order subgroup membership (`is_torsion_free()`), rejecting cofactor-8 torsion,
//! 4. Non-identity (for keys and commitments).

use curve25519_dalek::constants::ED25519_BASEPOINT_TABLE;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use monero_ed25519::Point as MoneroPoint;
use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256, Sha512};
use zeroize::Zeroizing;

use crate::Error;

const SCHNORR_TAG: &str = "ob-xmr-escrow/schnorr/v1";

/// Length-prefixed BIP-340-style tagged SHA-256.
pub fn tagged(tag: &str, parts: &[&[u8]]) -> [u8; 32] {
    let tag_hash = Sha256::digest(tag.as_bytes());
    let mut hasher = Sha256::new();
    hasher.update(tag_hash);
    hasher.update(tag_hash);
    for part in parts {
        hasher.update((part.len() as u32).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// Tagged SHA-512 wide-reduced mod `l` for unbiased Ed25519 challenges and derivations.
pub fn tagged_scalar(tag: &str, parts: &[&[u8]]) -> Scalar {
    let tag_hash = Sha512::digest(tag.as_bytes());
    let mut hasher = Sha512::new();
    hasher.update(tag_hash);
    hasher.update(tag_hash);
    for part in parts {
        hasher.update((part.len() as u32).to_le_bytes());
        hasher.update(part);
    }
    let wide: [u8; 64] = hasher.finalize().into();
    Scalar::from_bytes_mod_order_wide(&wide)
}

/// Sample a uniform non-zero Ed25519 scalar from `OsRng`.
pub fn random_nonzero_scalar() -> Zeroizing<Scalar> {
    loop {
        let mut wide = Zeroizing::new([0u8; 64]);
        OsRng.fill_bytes(wide.as_mut());
        let s = Scalar::from_bytes_mod_order_wide(&wide);
        if s != Scalar::ZERO {
            return Zeroizing::new(s);
        }
    }
}

/// Multiply the Ed25519 basepoint `G` by `s`.
pub fn basepoint_mul(s: &Scalar) -> EdwardsPoint {
    s * ED25519_BASEPOINT_TABLE
}

pub fn point_to_bytes(point: &EdwardsPoint) -> [u8; 32] {
    point.compress().to_bytes()
}

/// Decode a canonical, torsion-free, non-identity Ed25519 point.
pub fn point_from_bytes(bytes: &[u8; 32]) -> Result<EdwardsPoint, Error> {
    let compressed = CompressedEdwardsY(*bytes);
    let point = compressed.decompress().ok_or(Error::Malformed)?;
    if point.compress().to_bytes() != *bytes {
        return Err(Error::Malformed);
    }
    if !point.is_torsion_free() || point.is_identity() {
        return Err(Error::WrongKey);
    }
    Ok(point)
}

/// Decode a canonical Ed25519 scalar (`< l`).
pub fn scalar_from_bytes(bytes: &[u8; 32]) -> Result<Scalar, Error> {
    Option::from(Scalar::from_canonical_bytes(*bytes)).ok_or(Error::Malformed)
}

/// Decode a canonical non-zero Ed25519 scalar.
pub fn nonzero_scalar_from_bytes(bytes: &[u8; 32]) -> Result<Zeroizing<Scalar>, Error> {
    let scalar = scalar_from_bytes(bytes)?;
    if scalar == Scalar::ZERO {
        return Err(Error::WrongKey);
    }
    Ok(Zeroizing::new(scalar))
}

/// Monero's `hash_to_ec` (`H_p(P)`), guaranteed to lie in the prime-order subgroup.
pub fn hash_to_point(point: &EdwardsPoint) -> EdwardsPoint {
    MoneroPoint::biased_hash(point_to_bytes(point)).into()
}

/// Sign a 32-byte digest with an Ed25519 scalar under a domain-separated Schnorr signature `(R, s)`.
pub fn schnorr_sign(secret: &Scalar, digest: &[u8; 32]) -> Result<[u8; 64], Error> {
    if *secret == Scalar::ZERO {
        return Err(Error::WrongKey);
    }
    let pubkey = point_to_bytes(&basepoint_mul(secret));
    let k = random_nonzero_scalar();
    let r_point = basepoint_mul(&k);
    let r_bytes = point_to_bytes(&r_point);
    let e = tagged_scalar(SCHNORR_TAG, &[&r_bytes, &pubkey, digest]);
    let s = *k + e * *secret;
    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&r_bytes);
    sig[32..].copy_from_slice(&s.to_bytes());
    Ok(sig)
}

/// Verify a domain-separated Schnorr signature `(R, s)` against a canonical torsion-free pubkey.
pub fn schnorr_verify(
    pubkey_bytes: &[u8; 32],
    digest: &[u8; 32],
    sig: &[u8; 64],
) -> Result<(), Error> {
    let pubkey = point_from_bytes(pubkey_bytes)?;
    let r_bytes: [u8; 32] = sig[..32].try_into().map_err(|_| Error::BadSignature)?;
    let s_bytes: [u8; 32] = sig[32..].try_into().map_err(|_| Error::BadSignature)?;
    let r_point = point_from_bytes(&r_bytes).map_err(|_| Error::BadSignature)?;
    let s = scalar_from_bytes(&s_bytes).map_err(|_| Error::BadSignature)?;
    let e = tagged_scalar(SCHNORR_TAG, &[&r_bytes, pubkey_bytes, digest]);
    if basepoint_mul(&s) != r_point + e * pubkey {
        return Err(Error::BadSignature);
    }
    Ok(())
}

/// Lagrange interpolation coefficient `lambda_i` for participant `i` within signing pair `{i, other}`.
///
/// For `f(0)` from `f(i)` and `f(other)`: `lambda_i = other / (other - i) (mod l)`.
pub fn lagrange_pair(i: u16, other: u16) -> Result<Scalar, Error> {
    if i == 0 || other == 0 || i == other {
        return Err(Error::InvalidParams("invalid participant pair"));
    }
    let i_s = Scalar::from(u64::from(i));
    let other_s = Scalar::from(u64::from(other));
    Ok(other_s * (other_s - i_s).invert())
}
