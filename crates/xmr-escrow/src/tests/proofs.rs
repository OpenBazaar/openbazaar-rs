use curve25519_dalek::constants::{ED25519_BASEPOINT_POINT, EIGHT_TORSION};
use curve25519_dalek::edwards::CompressedEdwardsY;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::Identity;

use crate::crypto::{
    basepoint_mul, point_from_bytes, point_to_bytes, random_nonzero_scalar, scalar_from_bytes,
    tagged,
};
use crate::proofs::{Dleq, Pok};
use crate::vencrypt::VerifiableShare;
use crate::wire::{Reader, Writer};
use crate::{
    BuyerConfirm, BuyerOpen, Error, EscrowParams, EscrowTerms, ModeratorRecord, ModeratorRuling,
    SignedTerms, SpendPreprocess, SpendProposal, SpendShare, VendorReply,
};

const TORMAIL_MAX_BYTES: usize = 65_536;

#[test]
fn pok_roundtrip_and_rejects_wrong_point_and_context() {
    let secret = random_nonzero_scalar();
    let point = basepoint_mul(&secret);
    let ctx = tagged("test/pok", &[b"one"]);
    let other_ctx = tagged("test/pok", &[b"two"]);

    let pok = Pok::prove(&secret, &ctx).unwrap();
    pok.verify(&point, &ctx).unwrap();
    assert_eq!(pok.verify(&point, &other_ctx), Err(Error::BadProof));
    let other_point = basepoint_mul(&random_nonzero_scalar());
    assert_eq!(pok.verify(&other_point, &ctx), Err(Error::BadProof));

    let mut w = Writer::new(b"TEST", 1);
    pok.write(&mut w);
    let bytes = w.finish();
    let mut r = Reader::new(&bytes, b"TEST", 1).unwrap();
    assert_eq!(Pok::read(&mut r).unwrap(), pok);
    r.finish().unwrap();
}

#[test]
fn dleq_roundtrip_and_rejects_wrong_base_or_context() {
    let secret = random_nonzero_scalar();
    let h = basepoint_mul(&random_nonzero_scalar());
    let a = basepoint_mul(&secret);
    let b = *secret * h;
    let ctx = tagged("test/dleq", &[b"one"]);
    let other_ctx = tagged("test/dleq", &[b"two"]);

    let proof = Dleq::prove(&secret, &h, &a, &b, &ctx).unwrap();
    proof.verify(&h, &a, &b, &ctx).unwrap();
    assert_eq!(proof.verify(&h, &a, &b, &other_ctx), Err(Error::BadProof));
    assert_eq!(
        proof.verify(&h, &a, &(b + ED25519_BASEPOINT_POINT), &ctx),
        Err(Error::BadProof)
    );
    let other_h = basepoint_mul(&random_nonzero_scalar());
    assert_eq!(proof.verify(&other_h, &a, &b, &ctx), Err(Error::BadProof));
}

#[test]
fn verifiable_share_roundtrip_random_and_boundary_scalars() {
    let mod_secret = random_nonzero_scalar();
    let mod_pub = basepoint_mul(&mod_secret);
    let ctx = tagged("test/venc", &[b"order-1"]);

    for scalar in [
        Scalar::ONE,
        Scalar::from(2u64),
        -Scalar::ONE, // l - 1, exercises top bit (bit 252)
        *random_nonzero_scalar(),
    ] {
        let share = VerifiableShare::encrypt(&scalar, &mod_pub, &ctx).unwrap();
        let expected = basepoint_mul(&scalar);
        share.verify(&mod_pub, &expected, &ctx).unwrap();

        let mut w = Writer::new(b"VENC", 1);
        share.write(&mut w);
        let bytes = w.finish();
        // Must fit comfortably under OpenBazaar's 64 KiB tormail cap.
        assert!(
            bytes.len() < 50_000 && bytes.len() < TORMAIL_MAX_BYTES,
            "VerifiableShare size {} bytes",
            bytes.len()
        );

        let mut r = Reader::new(&bytes, b"VENC", 1).unwrap();
        let decoded = VerifiableShare::read(&mut r).unwrap();
        r.finish().unwrap();
        decoded.verify(&mod_pub, &expected, &ctx).unwrap();

        let opened = decoded.open(&mod_secret).unwrap();
        assert_eq!(*opened, scalar);
    }
}

#[test]
fn verifiable_share_rejects_corrupted_bit_wrong_key_and_wrong_context() {
    let mod_secret = random_nonzero_scalar();
    let mod_pub = basepoint_mul(&mod_secret);
    let other_mod = basepoint_mul(&random_nonzero_scalar());
    let ctx = tagged("test/venc", &[b"branch-a"]);
    let wrong_ctx = tagged("test/venc", &[b"branch-b"]);
    let scalar = random_nonzero_scalar();
    let expected = basepoint_mul(&scalar);

    let mut share = VerifiableShare::encrypt(&scalar, &mod_pub, &ctx).unwrap();
    assert_eq!(share.verify(&other_mod, &expected, &ctx), Err(Error::BadProof));
    assert_eq!(share.verify(&mod_pub, &expected, &wrong_ctx), Err(Error::BadProof));
    assert_eq!(
        share.verify(&mod_pub, &(expected + ED25519_BASEPOINT_POINT), &ctx),
        Err(Error::BadProof)
    );
    assert_eq!(share.open(&random_nonzero_scalar()), Err(Error::BadProof));

    share.corrupt_bit(17);
    assert_eq!(share.verify(&mod_pub, &expected, &ctx), Err(Error::BadProof));
}

#[test]
fn ed25519_rejects_torsion_points_identity_and_non_canonical_encodings() {
    // Identity point is rejected.
    let id_bytes = curve25519_dalek::edwards::EdwardsPoint::identity()
        .compress()
        .to_bytes();
    assert_eq!(point_from_bytes(&id_bytes), Err(Error::WrongKey));

    // Every non-identity torsion point and `G + T` is rejected.
    for torsion in EIGHT_TORSION.iter().skip(1) {
        let t_bytes = point_to_bytes(torsion);
        assert_eq!(point_from_bytes(&t_bytes), Err(Error::WrongKey));
        let shifted = ED25519_BASEPOINT_POINT + *torsion;
        assert!(!shifted.is_torsion_free());
        assert_eq!(point_from_bytes(&point_to_bytes(&shifted)), Err(Error::WrongKey));

        // Pok and Dleq also reject torsioned points directly.
        let dummy = Pok::prove(&Scalar::ONE, &[1u8; 32]).unwrap();
        assert_eq!(dummy.verify(&shifted, &[1u8; 32]), Err(Error::BadProof));
    }

    // Non-canonical encoding: y = p - 1 + 19 wraps (0xff..ff with sign bit 0 or 1).
    let non_canonical = [0xffu8; 32];
    assert!(point_from_bytes(&non_canonical).is_err());

    // Non-canonical zero (y = 1, sign bit = 1): decompresses to identity in dalek,
    // but re-compresses with sign bit 0 -> canonical check catches it as Malformed.
    let mut neg_zero = [0u8; 32];
    neg_zero[0] = 1;
    neg_zero[31] = 0x80;
    if CompressedEdwardsY(neg_zero).decompress().is_some() {
        assert_eq!(point_from_bytes(&neg_zero), Err(Error::Malformed));
    }

    // Unreduced scalar (>= l) is rejected.
    assert_eq!(scalar_from_bytes(&[0xffu8; 32]), Err(Error::Malformed));
}

#[test]
fn fuzz_decoders_never_panic_on_malformed_inputs() {
    // Deterministic xorshift64* stream so CI stays fast and reproducible.
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = || -> u64 {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d)
    };

    for i in 0..2_000 {
        let len = (next() as usize) % 256;
        let mut buf = vec![0u8; len];
        for byte in &mut buf {
            *byte = next() as u8;
        }
        // Occasionally stamp valid magics so the decoder enters deeper paths.
        let magics: [&[u8; 4]; 11] = [
            b"OBXM", b"OBXP", b"OBXE", b"OBXS", b"OBXO", b"OBXR", b"OBXC", b"OBXG", b"OBSP",
            b"OBPP", b"OBSS",
        ];
        if buf.len() >= 5 && i % 2 == 0 {
            buf[..4].copy_from_slice(magics[i % magics.len()]);
            buf[4] = 1;
        }
        let _ = ModeratorRecord::decode(&buf);
        let _ = EscrowParams::decode(&buf);
        let _ = EscrowTerms::decode(&buf);
        let _ = SignedTerms::decode(&buf);
        let _ = BuyerOpen::decode(&buf);
        let _ = VendorReply::decode(&buf);
        let _ = BuyerConfirm::decode(&buf);
        let _ = ModeratorRuling::decode(&buf);
        let _ = SpendProposal::decode(&buf);
        let _ = SpendPreprocess::decode(&buf);
        let _ = SpendShare::decode(&buf);
    }
}
