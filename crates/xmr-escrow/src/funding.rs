//! Deterministic Monero escrow funding scan, partial key-image DLEQ proofs,
//! Lagrange key-image reconstruction, and block-range spent verification.
//!
//! Privacy invariant: spent verification scans blocks from the first funding
//! height to the chain tip using [`XmrChain::blocks`], never calling a daemon's
//! `is_key_image_spent` RPC endpoint.

use std::collections::HashSet;

use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use monero_wallet::transaction::Input;
use monero_wallet::{Scanner, ViewPair, WalletOutput};
use openbazaar_xmr::{XmrChain, CONFIRMATIONS};

use crate::crypto::{basepoint_mul, hash_to_point, lagrange_pair, point_to_bytes, tagged};
use crate::dkg::MODERATOR_PARTICIPANT;
use crate::proofs::Dleq;
use crate::terms::EscrowTerms;
use crate::wire::{Reader, Writer};
use crate::Error;

/// Maximum number of funding outputs swept into one escrow spend (matches `crates/xmr`).
pub const MAX_ESCROW_INPUTS: usize = 16;
const SCAN_CHUNK_BLOCKS: u64 = 500;

/// One confirmed, unlocked output received by the escrow's `(S, A)` address.
#[derive(Clone, Debug)]
pub struct ConfirmedOutput {
    pub height: u64,
    pub output: WalletOutput,
}

impl ConfirmedOutput {
    pub fn key_bytes(&self) -> [u8; 32] {
        self.output.key().compress().to_bytes()
    }

    pub fn sort_key(&self) -> (u64, [u8; 32], u64, [u8; 32]) {
        (
            self.height,
            self.output.transaction(),
            self.output.index_in_transaction(),
            self.key_bytes(),
        )
    }
}

/// Verified confirmed funding for one escrow.
#[derive(Clone, Debug)]
pub struct FundingScan {
    /// Deterministically sorted confirmed outputs (`1..=MAX_ESCROW_INPUTS`).
    pub outputs: Vec<ConfirmedOutput>,
    /// Sum of `outputs` amounts in piconero.
    pub total_piconero: u64,
    /// Height of the earliest confirmed funding output.
    pub first_height: u64,
    /// Chain tip observed during the scan.
    pub tip: u64,
    /// Canonical digest binding this exact funding set (carried in dispute letters and rulings).
    pub funding_id: [u8; 32],
}

impl FundingScan {
    pub fn wallet_outputs(&self) -> Vec<WalletOutput> {
        self.outputs.iter().map(|c| c.output.clone()).collect()
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u64(self.total_piconero);
        w.u64(self.first_height);
        w.u64(self.tip);
        w.bytes(&self.funding_id);
        w.u32(self.outputs.len() as u32);
        for c in &self.outputs {
            w.u64(c.height);
            w.var(&c.output.serialize());
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let total_piconero = r.u64()?;
        let first_height = r.u64()?;
        let tip = r.u64()?;
        let funding_id = r.array()?;
        let count = r.u32()? as usize;
        if count == 0 || count > MAX_ESCROW_INPUTS {
            return Err(Error::Malformed);
        }
        let mut outputs = Vec::with_capacity(count);
        for _ in 0..count {
            let height = r.u64()?;
            let mut slice = r.var(1 << 16)?;
            let output = WalletOutput::read(&mut slice).map_err(|_| Error::Malformed)?;
            if !slice.is_empty() {
                return Err(Error::Malformed);
            }
            outputs.push(ConfirmedOutput { height, output });
        }
        if funding_digest(&outputs) != funding_id {
            return Err(Error::Malformed);
        }
        Ok(Self {
            outputs,
            total_piconero,
            first_height,
            tip,
            funding_id,
        })
    }
}

/// Scan `from_height..=to_height` on `chain` with `view_pair` for confirmed, unlocked outputs.
///
/// Enforces:
/// - `outputs.not_additionally_locked()` (rejects non-zero `unlock_time`),
/// - Burning-bug deduplication by output key,
/// - At least [`CONFIRMATIONS`] (10) confirmations against `chain.tip()`,
/// - Deterministic canonical ordering by `(height, txid, index_in_tx, key)`,
/// - At most [`MAX_ESCROW_INPUTS`] outputs and `total >= min_amount`.
pub fn scan_funding(
    chain: &dyn XmrChain,
    view_pair: &ViewPair,
    from_height: u64,
    to_height: u64,
    min_amount: u64,
) -> Result<FundingScan, Error> {
    let tip = chain.tip().map_err(Error::Chain)?;
    if from_height > to_height {
        return Err(Error::BadFunding("funding scan window is empty"));
    }
    let scan_to = to_height.min(tip);
    if from_height > scan_to {
        return Err(Error::BadFunding("chain tip has not reached funding window"));
    }

    let mut scanner = Scanner::new(view_pair.clone());
    let mut seen_keys: HashSet<[u8; 32]> = HashSet::new();
    let mut confirmed = Vec::new();

    let mut cursor = from_height;
    while cursor <= scan_to {
        let end = scan_to.min(cursor + SCAN_CHUNK_BLOCKS - 1);
        let blocks = chain.blocks(cursor, end).map_err(Error::Chain)?;
        if blocks.len() as u64 != end - cursor + 1 {
            return Err(Error::Chain(
                "Monero daemon returned the wrong number of blocks".into(),
            ));
        }
        for (height, block) in (cursor..=end).zip(blocks) {
            let scanned = scanner
                .scan(block)
                .map_err(|err| Error::Chain(format!("scanning block {height}: {err}")))?;
            // Reject any output carrying an additional timelock (`unlock_time != 0`).
            for output in scanned.not_additionally_locked() {
                let key_pt: EdwardsPoint = output.key().into();
                if key_pt.is_identity() || !key_pt.is_torsion_free() {
                    continue;
                }
                let key_bytes = output.key().compress().to_bytes();
                // Burning-bug protection: a duplicate output key is unspendable.
                if !seen_keys.insert(key_bytes) {
                    continue;
                }
                let confirmations = (tip + 1).saturating_sub(height);
                if confirmations >= CONFIRMATIONS {
                    confirmed.push(ConfirmedOutput { height, output });
                }
            }
        }
        cursor = end + 1;
    }

    if confirmed.is_empty() {
        return Err(Error::BadFunding(
            "no confirmed unlocked funding outputs found",
        ));
    }
    confirmed.sort_by_key(ConfirmedOutput::sort_key);
    if confirmed.len() > MAX_ESCROW_INPUTS {
        return Err(Error::BadFunding("too many funding outputs for one escrow"));
    }
    let total_piconero = confirmed
        .iter()
        .try_fold(0u64, |acc, item| acc.checked_add(item.output.commitment().amount))
        .ok_or(Error::BadFunding("funding total overflows u64"))?;
    if total_piconero < min_amount {
        return Err(Error::BadFunding(
            "confirmed unlocked funding is below the agreed amount",
        ));
    }
    let first_height = confirmed[0].height;
    let funding_id = funding_digest(&confirmed);
    Ok(FundingScan {
        outputs: confirmed,
        total_piconero,
        first_height,
        tip,
        funding_id,
    })
}

/// Deterministic commitment to the sorted funding outputs.
pub fn funding_digest(outputs: &[ConfirmedOutput]) -> [u8; 32] {
    let mut body = Vec::with_capacity(outputs.len() * (8 + 32 + 8 + 32 + 8));
    for item in outputs {
        body.extend_from_slice(&item.height.to_le_bytes());
        body.extend_from_slice(&item.output.transaction());
        body.extend_from_slice(&item.output.index_in_transaction().to_le_bytes());
        body.extend_from_slice(&item.key_bytes());
        body.extend_from_slice(&item.output.commitment().amount.to_le_bytes());
    }
    tagged("ob-xmr-escrow/funding/v1", &[&body])
}

/// One party's partial key image `I_X = s_X * H_p(P)` with a Chaum-Pedersen DLEQ proof
/// binding it to `S_X = s_X * G`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartialKeyImage {
    pub output_key: [u8; 32],
    pub partial_image: EdwardsPoint,
    pub proof: Dleq,
}

impl PartialKeyImage {
    pub fn prove(
        terms_digest: &[u8; 32],
        participant_id: u16,
        secret_share: &Scalar,
        output: &WalletOutput,
    ) -> Result<Self, Error> {
        let output_pt: EdwardsPoint = output.key().into();
        let hp = hash_to_point(&output_pt);
        let pub_share = basepoint_mul(secret_share);
        let partial_image = *secret_share * hp;
        let output_key = output.key().compress().to_bytes();
        let ctx = partial_ki_ctx(terms_digest, &output_key, participant_id);
        let proof = Dleq::prove(secret_share, &hp, &pub_share, &partial_image, &ctx)?;
        Ok(Self {
            output_key,
            partial_image,
            proof,
        })
    }

    /// Verify the claimant's DLEQ proof and combine with the moderator's share `s_M`
    /// to reconstruct the true Monero key image `I` for `output`.
    pub fn verify_and_reconstruct(
        &self,
        terms: &EscrowTerms,
        terms_digest: &[u8; 32],
        claimant_id: u16,
        moderator_share: &Scalar,
        output: &WalletOutput,
    ) -> Result<[u8; 32], Error> {
        let output_key = output.key().compress().to_bytes();
        if self.output_key != output_key {
            return Err(Error::BadProof);
        }
        let output_pt: EdwardsPoint = output.key().into();
        let hp = hash_to_point(&output_pt);
        let claimant_pub = terms.verification_share(claimant_id)?;
        let ctx = partial_ki_ctx(terms_digest, &output_key, claimant_id);
        self.proof
            .verify(&hp, &claimant_pub, &self.partial_image, &ctx)?;

        let mod_partial = *moderator_share * hp;
        let lambda_x = lagrange_pair(claimant_id, MODERATOR_PARTICIPANT)?;
        let lambda_m = lagrange_pair(MODERATOR_PARTICIPANT, claimant_id)?;
        let key_offset: Scalar = output.key_offset().into();
        let image = lambda_x * self.partial_image + lambda_m * mod_partial + key_offset * hp;
        if image.is_identity() || !image.is_torsion_free() {
            return Err(Error::BadProof);
        }
        Ok(point_to_bytes(&image))
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.bytes(&self.output_key);
        w.point(&self.partial_image);
        self.proof.write(w);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            output_key: r.array()?,
            partial_image: r.point()?,
            proof: Dleq::read(r)?,
        })
    }
}

fn partial_ki_ctx(terms_digest: &[u8; 32], output_key: &[u8; 32], participant_id: u16) -> [u8; 32] {
    tagged(
        "ob-xmr-escrow/partial-ki/v1",
        &[terms_digest, output_key, &participant_id.to_le_bytes()],
    )
}

/// Verify that none of `key_images` has been spent in any block in `from_height..=to_height`.
///
/// Uses only [`XmrChain::blocks`] so a remote daemon never learns which key images are queried.
pub fn check_key_images_unspent(
    chain: &dyn XmrChain,
    key_images: &[[u8; 32]],
    from_height: u64,
    to_height: u64,
) -> Result<(), Error> {
    if key_images.is_empty() || from_height > to_height {
        return Ok(());
    }
    let watched: HashSet<[u8; 32]> = key_images.iter().copied().collect();
    let mut cursor = from_height;
    while cursor <= to_height {
        let end = to_height.min(cursor + SCAN_CHUNK_BLOCKS - 1);
        let blocks = chain.blocks(cursor, end).map_err(Error::Chain)?;
        if blocks.len() as u64 != end - cursor + 1 {
            return Err(Error::Chain(
                "Monero daemon returned the wrong number of blocks".into(),
            ));
        }
        for block in blocks {
            for tx in block.transactions {
                for input in &tx.prefix().inputs {
                    if let Input::ToKey { key_image, .. } = input {
                        if watched.contains(&key_image.to_bytes()) {
                            return Err(Error::AlreadySpent);
                        }
                    }
                }
            }
        }
        cursor = end + 1;
    }
    Ok(())
}
