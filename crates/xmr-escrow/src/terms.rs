//! Escrow policy, moderator record, commercial terms, and dual-signed terms.
//!
//! All heights are Monero block heights (~2 minutes/block). Unlike Bitcoin escrow,
//! Monero has no transaction-level `nLockTime`, so there is no automatic timeout
//! refund height; instead, `funding_deadline_height` bounds funding and
//! `dispute_deadline_height` bounds when a dispute letter may be filed (also
//! enforcing a maximum escrow lifetime and optional FCMP++ activation horizon).

use curve25519_dalek::edwards::EdwardsPoint;
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use openbazaar_xmr::{MoneroAddress, XmrNetwork};

use crate::crypto::{
    basepoint_mul, point_from_bytes, point_to_bytes, schnorr_sign, schnorr_verify, tagged,
};
use crate::wire::{Reader, Writer};
use crate::{Error, Party};

const RECORD_MAGIC: &[u8; 4] = b"OBXM";
const RECORD_VERSION: u8 = 1;
const PARAMS_MAGIC: &[u8; 4] = b"OBXP";
const PARAMS_VERSION: u8 = 1;
const TERMS_MAGIC: &[u8; 4] = b"OBXE";
const TERMS_VERSION: u8 = 1;
const SIGNED_MAGIC: &[u8; 4] = b"OBXS";
const SIGNED_VERSION: u8 = 1;

/// Default minimum escrow amount: 0.001 XMR (1e9 piconero).
pub const DEFAULT_MIN_FUNDING_PICONERO: u64 = 1_000_000_000;
/// Default minimum funding window: 360 Monero blocks (~12 hours).
pub const DEFAULT_MIN_FUNDING_WINDOW: u64 = 360;
/// Default minimum delivery/dispute window: 5,040 Monero blocks (~7 days).
pub const DEFAULT_MIN_DELIVERY_WINDOW: u64 = 5_040;
/// Default maximum escrow lifetime: 32,400 Monero blocks (~45 days).
pub const DEFAULT_MAX_LIFETIME: u64 = 32_400;
/// Default safety cap on the network fee of a co-signed spend: 0.05 XMR.
pub const DEFAULT_MAX_SPEND_FEE_PICONERO: u64 = 50_000_000_000;
/// Default buffer before an announced FCMP++ hard fork height (~7 days).
pub const DEFAULT_FCMP_SAFETY_MARGIN: u64 = 5_040;
/// Maximum allowed clock/tip drift for `created_height` relative to local tip.
const MAX_FUTURE_CREATED_DRIFT: u64 = 30;

/// Acceptance policy checked by buyer, vendor, and moderator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub min_funding_piconero: u64,
    pub min_funding_window: u64,
    pub min_delivery_window: u64,
    pub max_lifetime: u64,
    pub max_spend_fee_piconero: u64,
    /// Optional FCMP++ hard-fork activation height; if set, new CLSAG escrows whose
    /// `dispute_deadline_height + fcmp_safety_margin > fcmp_fork_height` are refused.
    pub fcmp_fork_height: Option<u64>,
    pub fcmp_safety_margin: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            min_funding_piconero: DEFAULT_MIN_FUNDING_PICONERO,
            min_funding_window: DEFAULT_MIN_FUNDING_WINDOW,
            min_delivery_window: DEFAULT_MIN_DELIVERY_WINDOW,
            max_lifetime: DEFAULT_MAX_LIFETIME,
            max_spend_fee_piconero: DEFAULT_MAX_SPEND_FEE_PICONERO,
            fcmp_fork_height: None,
            fcmp_safety_margin: DEFAULT_FCMP_SAFETY_MARGIN,
        }
    }
}

impl Policy {
    pub fn validate(&self) -> Result<(), Error> {
        if self.min_funding_piconero == 0 {
            return Err(Error::InvalidParams("minimum funding must be positive"));
        }
        if self.min_funding_window == 0 || self.min_delivery_window == 0 {
            return Err(Error::InvalidParams("policy windows must be positive"));
        }
        let min_total = self
            .min_funding_window
            .checked_add(self.min_delivery_window)
            .ok_or(Error::InvalidParams("policy windows overflow"))?;
        if self.max_lifetime < min_total {
            return Err(Error::InvalidParams(
                "max_lifetime is shorter than funding + delivery windows",
            ));
        }
        if self.max_spend_fee_piconero == 0 {
            return Err(Error::InvalidParams("max spend fee must be positive"));
        }
        Ok(())
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u64(self.min_funding_piconero);
        w.u64(self.min_funding_window);
        w.u64(self.min_delivery_window);
        w.u64(self.max_lifetime);
        w.u64(self.max_spend_fee_piconero);
        match self.fcmp_fork_height {
            Some(height) => {
                w.u8(1);
                w.u64(height);
            }
            None => w.u8(0),
        }
        w.u64(self.fcmp_safety_margin);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let min_funding_piconero = r.u64()?;
        let min_funding_window = r.u64()?;
        let min_delivery_window = r.u64()?;
        let max_lifetime = r.u64()?;
        let max_spend_fee_piconero = r.u64()?;
        let fcmp_fork_height = match r.u8()? {
            0 => None,
            1 => Some(r.u64()?),
            _ => return Err(Error::Malformed),
        };
        let fcmp_safety_margin = r.u64()?;
        let policy = Self {
            min_funding_piconero,
            min_funding_window,
            min_delivery_window,
            max_lifetime,
            max_spend_fee_piconero,
            fcmp_fork_height,
            fcmp_safety_margin,
        };
        policy.validate()?;
        Ok(policy)
    }
}

/// What an XMR-capable moderator publishes and parties embed verbatim into terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModeratorRecord {
    /// Ed25519 key verifying rulings (`k_s * G`).
    pub ruling_key: [u8; 32],
    /// Ed25519 key receiving verifiably encrypted Shamir share halves (`K_xmr = k_xmr * G`).
    pub encryption_key: [u8; 32],
    /// v5 external filing fee in piconero (0 allowed; paid outside the escrow).
    pub filing_fee_piconero: u64,
    pub policy: Policy,
}

impl ModeratorRecord {
    pub fn validate(&self) -> Result<(), Error> {
        let ruling = point_from_bytes(&self.ruling_key)?;
        let encryption = point_from_bytes(&self.encryption_key)?;
        if ruling == encryption {
            return Err(Error::InvalidParams(
                "moderator ruling and encryption keys must differ",
            ));
        }
        self.policy.validate()
    }

    pub fn ruling_point(&self) -> Result<EdwardsPoint, Error> {
        point_from_bytes(&self.ruling_key)
    }

    pub fn encryption_point(&self) -> Result<EdwardsPoint, Error> {
        point_from_bytes(&self.encryption_key)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(RECORD_MAGIC, RECORD_VERSION);
        self.write(&mut w);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, RECORD_MAGIC, RECORD_VERSION)?;
        let record = Self::read(&mut r)?;
        r.finish()?;
        record.validate()?;
        Ok(record)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.bytes(&self.ruling_key);
        w.bytes(&self.encryption_key);
        w.u64(self.filing_fee_piconero);
        self.policy.write(w);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        Ok(Self {
            ruling_key: r.array()?,
            encryption_key: r.array()?,
            filing_fee_piconero: r.u64()?,
            policy: Policy::read(r)?,
        })
    }
}

/// One party's public DKG commitments `(X_0, X_1, A_X)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartyCommitment {
    /// Constant polynomial term `x_0 * G`. Also serves as this party's per-order signing key.
    pub spend_const: [u8; 32],
    /// Degree-1 polynomial coefficient `x_1 * G`.
    pub spend_coeff: [u8; 32],
    /// View-key half `a_X * G`.
    pub view_half: [u8; 32],
}

impl PartyCommitment {
    pub fn points(&self) -> Result<(EdwardsPoint, EdwardsPoint, EdwardsPoint), Error> {
        let c0 = point_from_bytes(&self.spend_const)?;
        let c1 = point_from_bytes(&self.spend_coeff)?;
        let a = point_from_bytes(&self.view_half)?;
        Ok((c0, c1, a))
    }

    /// Public evaluation `F_X(x) = X_0 + x * X_1` for `x ∈ {1, 2, 3}`.
    pub fn eval_point(&self, x: u16) -> Result<EdwardsPoint, Error> {
        let (c0, c1, _) = self.points()?;
        let pt = c0 + Scalar::from(u64::from(x)) * c1;
        if !pt.is_torsion_free() || pt.is_identity() {
            return Err(Error::WrongKey);
        }
        Ok(pt)
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.bytes(&self.spend_const);
        w.bytes(&self.spend_coeff);
        w.bytes(&self.view_half);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let commit = Self {
            spend_const: r.array()?,
            spend_coeff: r.array()?,
            view_half: r.array()?,
        };
        commit.points()?;
        Ok(commit)
    }
}

/// Commercial parameters agreed before DKG round 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscrowParams {
    pub network: XmrNetwork,
    pub order_id: [u8; 16],
    pub moderator: ModeratorRecord,
    pub funding_piconero: u64,
    pub created_height: u64,
    pub funding_deadline_height: u64,
    pub dispute_deadline_height: u64,
    pub buyer_payout: MoneroAddress,
    pub vendor_payout: MoneroAddress,
}

impl EscrowParams {
    pub fn validate(&self, policy: &Policy) -> Result<(), Error> {
        self.moderator.validate()?;
        policy.validate()?;
        self.check_policy(&self.moderator.policy)?;
        self.check_policy(policy)?;

        if self.buyer_payout.network() != self.network.address_network()
            || self.vendor_payout.network() != self.network.address_network()
        {
            return Err(Error::InvalidParams(
                "payout address does not match escrow Monero network",
            ));
        }
        if self.buyer_payout.payment_id().is_some() || self.vendor_payout.payment_id().is_some() {
            return Err(Error::InvalidParams(
                "integrated addresses with payment IDs are not supported",
            ));
        }
        if self.buyer_payout == self.vendor_payout {
            return Err(Error::InvalidParams(
                "buyer and vendor payout addresses must differ",
            ));
        }
        Ok(())
    }

    /// Check heights against a caller's current Monero tip at escrow setup.
    pub fn validate_at_setup(&self, tip: u64, policy: &Policy) -> Result<(), Error> {
        self.validate(policy)?;
        if self.created_height > tip.saturating_add(MAX_FUTURE_CREATED_DRIFT) {
            return Err(Error::HeightsOutOfRange);
        }
        if self.funding_deadline_height < tip.saturating_add(policy.min_funding_window)
            || self.funding_deadline_height
                < tip.saturating_add(self.moderator.policy.min_funding_window)
        {
            return Err(Error::HeightsOutOfRange);
        }
        Ok(())
    }

    fn check_policy(&self, policy: &Policy) -> Result<(), Error> {
        if self.funding_piconero < policy.min_funding_piconero {
            return Err(Error::InvalidParams(
                "funding amount is below the policy minimum",
            ));
        }
        if self.created_height == 0
            || self.created_height >= self.funding_deadline_height
            || self.funding_deadline_height >= self.dispute_deadline_height
        {
            return Err(Error::HeightsOutOfRange);
        }
        let funding_window = self.funding_deadline_height - self.created_height;
        let delivery_window = self.dispute_deadline_height - self.funding_deadline_height;
        let lifetime = self.dispute_deadline_height - self.created_height;
        if funding_window < policy.min_funding_window
            || delivery_window < policy.min_delivery_window
            || lifetime > policy.max_lifetime
        {
            return Err(Error::HeightsOutOfRange);
        }
        if let Some(fork_height) = policy.fcmp_fork_height {
            let cutoff = fork_height.saturating_sub(policy.fcmp_safety_margin);
            if self.dispute_deadline_height > cutoff {
                return Err(Error::HeightsOutOfRange);
            }
        }
        Ok(())
    }

    pub fn payout_for(&self, party: Party) -> &MoneroAddress {
        match party {
            Party::Buyer => &self.buyer_payout,
            Party::Vendor => &self.vendor_payout,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(PARAMS_MAGIC, PARAMS_VERSION);
        self.write(&mut w);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, PARAMS_MAGIC, PARAMS_VERSION)?;
        let params = Self::read(&mut r)?;
        r.finish()?;
        Ok(params)
    }

    pub fn digest(&self) -> [u8; 32] {
        tagged("ob-xmr-escrow/params/v1", &[&self.encode()])
    }

    pub(crate) fn write(&self, w: &mut Writer) {
        w.u8(network_to_u8(self.network));
        w.bytes(&self.order_id);
        self.moderator.write(w);
        w.u64(self.funding_piconero);
        w.u64(self.created_height);
        w.u64(self.funding_deadline_height);
        w.u64(self.dispute_deadline_height);
        w.address(&self.buyer_payout);
        w.address(&self.vendor_payout);
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, Error> {
        let network = network_from_u8(r.u8()?)?;
        let order_id = r.array()?;
        let moderator = ModeratorRecord::read(r)?;
        let funding_piconero = r.u64()?;
        let created_height = r.u64()?;
        let funding_deadline_height = r.u64()?;
        let dispute_deadline_height = r.u64()?;
        let buyer_payout = r.address(network)?;
        let vendor_payout = r.address(network)?;
        Ok(Self {
            network,
            order_id,
            moderator,
            funding_piconero,
            created_height,
            funding_deadline_height,
            dispute_deadline_height,
            buyer_payout,
            vendor_payout,
        })
    }
}

/// Complete escrow terms binding commercial parameters and both parties' DKG commitments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EscrowTerms {
    pub params: EscrowParams,
    pub buyer_commit: PartyCommitment,
    pub vendor_commit: PartyCommitment,
}

impl EscrowTerms {
    pub fn validate(&self, policy: &Policy) -> Result<(), Error> {
        self.params.validate(policy)?;
        let (b0, b1, ab) = self.buyer_commit.points()?;
        let (v0, v1, av) = self.vendor_commit.points()?;
        let ruling = self.params.moderator.ruling_point()?;
        let enc = self.params.moderator.encryption_point()?;

        let distinct = [b0, v0, ruling, enc];
        for (i, a) in distinct.iter().enumerate() {
            if distinct[i + 1..].contains(a) {
                return Err(Error::InvalidParams("escrow party and moderator keys must differ"));
            }
        }
        let spend = b0 + v0;
        let coeff = b1 + v1;
        let view = ab + av;
        if spend.is_identity() || coeff.is_identity() || view.is_identity() {
            return Err(Error::WrongKey);
        }
        // Check all three verification shares S_1, S_2, S_3 are non-identity.
        for x in 1u16..=3 {
            let share_pt = spend + Scalar::from(u64::from(x)) * coeff;
            if share_pt.is_identity() || !share_pt.is_torsion_free() {
                return Err(Error::WrongKey);
            }
        }
        Ok(())
    }

    pub fn group_spend_key(&self) -> Result<EdwardsPoint, Error> {
        let (b0, _, _) = self.buyer_commit.points()?;
        let (v0, _, _) = self.vendor_commit.points()?;
        let s = b0 + v0;
        if s.is_identity() || !s.is_torsion_free() {
            return Err(Error::WrongKey);
        }
        Ok(s)
    }

    pub fn group_view_key(&self) -> Result<EdwardsPoint, Error> {
        let (_, _, ab) = self.buyer_commit.points()?;
        let (_, _, av) = self.vendor_commit.points()?;
        let a = ab + av;
        if a.is_identity() || !a.is_torsion_free() {
            return Err(Error::WrongKey);
        }
        Ok(a)
    }

    /// Public verification share `S_x = (B_0 + V_0) + x * (B_1 + V_1)` for `x ∈ {1, 2, 3}`.
    pub fn verification_share(&self, x: u16) -> Result<EdwardsPoint, Error> {
        let s = self.buyer_commit.eval_point(x)? + self.vendor_commit.eval_point(x)?;
        if s.is_identity() || !s.is_torsion_free() {
            return Err(Error::WrongKey);
        }
        Ok(s)
    }

    pub fn party_signing_key(&self, party: Party) -> &[u8; 32] {
        match party {
            Party::Buyer => &self.buyer_commit.spend_const,
            Party::Vendor => &self.vendor_commit.spend_const,
        }
    }

    pub fn party_commit(&self, party: Party) -> &PartyCommitment {
        match party {
            Party::Buyer => &self.buyer_commit,
            Party::Vendor => &self.vendor_commit,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(TERMS_MAGIC, TERMS_VERSION);
        self.params.write(&mut w);
        self.buyer_commit.write(&mut w);
        self.vendor_commit.write(&mut w);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, TERMS_MAGIC, TERMS_VERSION)?;
        let params = EscrowParams::read(&mut r)?;
        let buyer_commit = PartyCommitment::read(&mut r)?;
        let vendor_commit = PartyCommitment::read(&mut r)?;
        r.finish()?;
        Ok(Self {
            params,
            buyer_commit,
            vendor_commit,
        })
    }

    pub fn digest(&self) -> [u8; 32] {
        tagged("ob-xmr-escrow/terms/v1", &[&self.encode()])
    }

    /// Sign the terms with `b_0` (Buyer) or `v_0` (Vendor).
    pub fn sign(&self, party: Party, secret: &Scalar) -> Result<[u8; 64], Error> {
        let expected = self.party_signing_key(party);
        if &point_to_bytes(&basepoint_mul(secret)) != expected {
            return Err(Error::WrongKey);
        }
        schnorr_sign(secret, &self.digest())
    }
}

/// Escrow terms signed by both Buyer (`b_0`) and Vendor (`v_0`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedTerms {
    pub terms: EscrowTerms,
    pub buyer_sig: [u8; 64],
    pub vendor_sig: [u8; 64],
}

impl SignedTerms {
    pub fn new(
        terms: EscrowTerms,
        buyer_sig: [u8; 64],
        vendor_sig: [u8; 64],
    ) -> Result<Self, Error> {
        let signed = Self {
            terms,
            buyer_sig,
            vendor_sig,
        };
        signed.verify_signatures()?;
        Ok(signed)
    }

    pub fn verify_signatures(&self) -> Result<(), Error> {
        let digest = self.terms.digest();
        schnorr_verify(&self.terms.buyer_commit.spend_const, &digest, &self.buyer_sig)?;
        schnorr_verify(
            &self.terms.vendor_commit.spend_const,
            &digest,
            &self.vendor_sig,
        )?;
        Ok(())
    }

    pub fn digest(&self) -> [u8; 32] {
        tagged("ob-xmr-escrow/signed-terms/v1", &[&self.encode()])
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new(SIGNED_MAGIC, SIGNED_VERSION);
        w.var(&self.terms.encode());
        w.bytes(&self.buyer_sig);
        w.bytes(&self.vendor_sig);
        w.finish()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let mut r = Reader::new(bytes, SIGNED_MAGIC, SIGNED_VERSION)?;
        let terms = EscrowTerms::decode(r.var(usize::MAX)?)?;
        let buyer_sig = r.array()?;
        let vendor_sig = r.array()?;
        r.finish()?;
        Self::new(terms, buyer_sig, vendor_sig)
    }
}

fn network_to_u8(network: XmrNetwork) -> u8 {
    match network {
        XmrNetwork::Mainnet => 0,
        XmrNetwork::Stagenet => 1,
    }
}

fn network_from_u8(byte: u8) -> Result<XmrNetwork, Error> {
    match byte {
        0 => Ok(XmrNetwork::Mainnet),
        1 => Ok(XmrNetwork::Stagenet),
        _ => Err(Error::Malformed),
    }
}
