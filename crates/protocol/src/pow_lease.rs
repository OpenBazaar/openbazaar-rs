//! Renewable per-store proof-of-work publishing lease (`OBPW`).
//!
//! Free catalog discovery is permissionless, so replicas need a cheap Sybil
//! cost that is **not** a directory fee and **not** a per-announcement Hashcash
//! stamp. A store mints one lease per epoch: the challenge binds the store's
//! BIP-340 identity and the epoch, so a solved nonce cannot be replayed across
//! Sybil keys. The lease is signed by the store key and expires; renewing is
//! minting the next epoch before the current one lapses.
//!
//! ```text
//! body = "OBPW" | 0x01 | store_id [32] | epoch u64 | difficulty u8
//!      | expires_at u64 | nonce [16]
//! doc  = body | signature [64]
//! ```
//!
//! PoW: `SHA256(tagged_hash("ob/pow-lease/challenge/v1", body))` must have at
//! least `difficulty` leading zero bits. Signature tag: `ob/pow-lease/v1`.

use bitcoin::secp256k1::SecretKey;

use crate::encode::{Reader, Writer};
use crate::sign::{self, PUBKEY_LEN, SIG_LEN};
use crate::Error;

const MAGIC: [u8; 4] = *b"OBPW";
const VERSION: u8 = 1;
const TAG: &str = "ob/pow-lease/v1";
const CHALLENGE_TAG: &str = "ob/pow-lease/challenge/v1";
const NONCE_LEN: usize = 16;

/// Production default: ~2^20 hashes expected (seconds on a laptop).
pub const PRODUCTION_DIFFICULTY: u8 = 20;
/// Fast difficulty for unit and integration tests.
pub const TEST_DIFFICULTY: u8 = 4;
/// One week lease epochs in production.
pub const PRODUCTION_EPOCH_SECS: u64 = 7 * 24 * 3600;
/// Short epochs keep renewal tests snappy.
pub const TEST_EPOCH_SECS: u64 = 3_600;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishingLease {
    pub store_id: [u8; PUBKEY_LEN],
    pub epoch: u64,
    pub difficulty: u8,
    /// Unix seconds when this lease stops being accepted.
    pub expires_at: u64,
    pub nonce: [u8; NONCE_LEN],
    pub signature: [u8; SIG_LEN],
}

impl PublishingLease {
    /// Grind a nonce for `difficulty`, bind it to the current epoch window
    /// ending at `(epoch + 1) * epoch_secs`, and sign with the store key.
    pub fn mint(
        secret: &SecretKey,
        difficulty: u8,
        epoch_secs: u64,
        now: u64,
    ) -> Result<Self, Error> {
        if epoch_secs == 0 {
            return Err(Error::BadIndex("epoch length must be positive"));
        }
        let epoch = now / epoch_secs;
        let expires_at = epoch
            .checked_add(1)
            .ok_or(Error::BadIndex("epoch overflow"))?
            .checked_mul(epoch_secs)
            .ok_or(Error::BadIndex("expiry overflow"))?;
        Self::mint_epoch(secret, difficulty, epoch, expires_at)
    }

    /// Renew into the next epoch after `current`.
    pub fn renew(
        secret: &SecretKey,
        difficulty: u8,
        epoch_secs: u64,
        current: &Self,
    ) -> Result<Self, Error> {
        if epoch_secs == 0 {
            return Err(Error::BadIndex("epoch length must be positive"));
        }
        let epoch = current
            .epoch
            .checked_add(1)
            .ok_or(Error::BadIndex("epoch overflow"))?;
        let expires_at = epoch
            .checked_add(1)
            .ok_or(Error::BadIndex("epoch overflow"))?
            .checked_mul(epoch_secs)
            .ok_or(Error::BadIndex("expiry overflow"))?;
        Self::mint_epoch(secret, difficulty, epoch, expires_at)
    }

    fn mint_epoch(
        secret: &SecretKey,
        difficulty: u8,
        epoch: u64,
        expires_at: u64,
    ) -> Result<Self, Error> {
        let store_id = sign::xonly(secret);
        let mut nonce = [0u8; NONCE_LEN];
        // Deterministic grind from a seed so tests stay reproducible; bump the
        // counter in the first eight bytes until the challenge meets difficulty.
        let mut counter: u64 = 0;
        loop {
            nonce[..8].copy_from_slice(&counter.to_le_bytes());
            let draft = Self {
                store_id,
                epoch,
                difficulty,
                expires_at,
                nonce,
                signature: [0u8; SIG_LEN],
            };
            let body = draft.encode_body()?;
            if leading_zero_bits(&challenge_digest(&body)) >= difficulty {
                let signature = sign::sign(TAG, &body, secret);
                return Ok(Self { signature, ..draft });
            }
            counter = counter
                .checked_add(1)
                .ok_or(Error::BadIndex("pow nonce space exhausted"))?;
        }
    }

    pub fn verify(&self) -> Result<(), Error> {
        let body = self.encode_body()?;
        sign::verify(TAG, &body, &self.store_id, &self.signature)?;
        let bits = leading_zero_bits(&challenge_digest(&body));
        if bits < self.difficulty {
            return Err(Error::BadIndex("proof of work is insufficient"));
        }
        Ok(())
    }

    /// Verify signature + PoW, then check difficulty floor, expiry, and that
    /// the lease names `store_id` (blocks cross-store replay).
    pub fn verify_for(
        &self,
        store_id: &[u8; PUBKEY_LEN],
        min_difficulty: u8,
        now: u64,
    ) -> Result<(), Error> {
        if &self.store_id != store_id {
            return Err(Error::BadKey);
        }
        if self.difficulty < min_difficulty {
            return Err(Error::BadIndex("lease difficulty is below the floor"));
        }
        if now >= self.expires_at {
            return Err(Error::BadIndex("publishing lease has expired"));
        }
        self.verify()
    }

    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut bytes = self.encode_body()?;
        bytes.extend_from_slice(&self.signature);
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader::new(bytes);
        reader.expect_magic(&MAGIC, VERSION)?;
        let store_id = reader.array()?;
        let epoch = reader.u64()?;
        let difficulty = reader.u8()?;
        let expires_at = reader.u64()?;
        let nonce = reader.array::<NONCE_LEN>()?;
        let signature = reader.array()?;
        reader.finish()?;
        Ok(Self {
            store_id,
            epoch,
            difficulty,
            expires_at,
            nonce,
            signature,
        })
    }

    fn encode_body(&self) -> Result<Vec<u8>, Error> {
        let mut writer = Writer::new();
        writer.bytes(&MAGIC);
        writer.u8(VERSION);
        writer.bytes(&self.store_id);
        writer.u64(self.epoch);
        writer.u8(self.difficulty);
        writer.u64(self.expires_at);
        writer.bytes(&self.nonce);
        Ok(writer.finish())
    }
}

fn challenge_digest(body: &[u8]) -> [u8; 32] {
    sign::tagged_hash(CHALLENGE_TAG, body)
}

/// Count leading zero bits in a SHA-256 digest (MSB of first byte first).
pub fn leading_zero_bits(digest: &[u8; 32]) -> u8 {
    let mut bits = 0u8;
    for byte in digest {
        if *byte == 0 {
            bits = bits.saturating_add(8);
            continue;
        }
        bits = bits.saturating_add(byte.leading_zeros() as u8);
        break;
    }
    bits
}

/// Epoch index containing `now` for a given epoch length.
pub fn epoch_at(now: u64, epoch_secs: u64) -> u64 {
    now.checked_div(epoch_secs).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sign::secret_from_label;

    #[test]
    fn mint_verify_renew_and_reject_cross_store() {
        let secret = secret_from_label("pow-lease-a");
        let other = secret_from_label("pow-lease-b");
        let lease =
            PublishingLease::mint(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, 10_000).unwrap();
        lease.verify().unwrap();
        lease
            .verify_for(&sign::xonly(&secret), TEST_DIFFICULTY, 10_000)
            .unwrap();
        assert!(lease
            .verify_for(&sign::xonly(&other), TEST_DIFFICULTY, 10_000)
            .is_err());
        assert!(lease
            .verify_for(&sign::xonly(&secret), TEST_DIFFICULTY, lease.expires_at)
            .is_err());
        assert!(lease
            .verify_for(&sign::xonly(&secret), TEST_DIFFICULTY + 1, 10_000)
            .is_err());

        let renewed =
            PublishingLease::renew(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, &lease).unwrap();
        assert_eq!(renewed.epoch, lease.epoch + 1);
        renewed.verify().unwrap();

        let bytes = lease.encode().unwrap();
        let decoded = PublishingLease::decode(&bytes).unwrap();
        assert_eq!(decoded, lease);
    }

    #[test]
    fn leading_zero_bits_counts_prefix() {
        assert_eq!(leading_zero_bits(&[0xff; 32]), 0);
        let mut d = [0u8; 32];
        d[0] = 0b0001_0000;
        assert_eq!(leading_zero_bits(&d), 3);
        d[0] = 0;
        d[1] = 0b0100_0000;
        assert_eq!(leading_zero_bits(&d), 9);
    }

    #[test]
    fn challenge_binds_store_and_epoch() {
        let secret = secret_from_label("pow-bind");
        let a = PublishingLease::mint(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, 0).unwrap();
        let mut b = a.clone();
        b.epoch += 1;
        // Re-sign so signature isn't the failure mode; PoW must fail for the new body.
        let body = b.encode_body().unwrap();
        b.signature = sign::sign(TAG, &body, &secret);
        assert!(b.verify().is_err());
    }
}
