//! Feature-flagged hosted Card / Apple Pay -> exact-crypto checkout.
//!
//! Disabled by default (`OB_GATEWAY_FIAT_CHECKOUT=false`). When enabled with
//! `OB_GATEWAY_FIAT_PROVIDER=mock`, this module provides a complete end-to-end
//! hosted checkout flow backed by `MockFiatProvider` so the quote lock,
//! exact-amount conversion, HMAC-verified webhooks, underpay/overpay/expiry/
//! failure/refund state machine, and node watcher sync can be tested without
//! contacting or signing up with any real payment provider.
//!
//! Real payment providers must implement [`FiatCheckoutProvider`] and require
//! explicit owner approval, provider account/KYC, and credentials before they
//! can be enabled.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Default locked quote TTL (15 minutes).
pub const DEFAULT_QUOTE_TTL_SECS: u64 = 15 * 60;
/// Default extra stock-hold extension requested for a fiat session (30 minutes).
pub const DEFAULT_HOLD_EXTENSION_SECS: u64 = 30 * 60;
/// Hard cap on extra stock-hold extension to prevent hold-locking abuse (1 hour extra).
pub const MAX_HOLD_EXTENSION_SECS: u64 = 60 * 60;
/// Default per-IP fiat checkout session creations per hour.
pub const DEFAULT_MAX_SESSIONS_PER_IP_PER_HOUR: usize = 10;

/// Explicit buyer privacy and KYC disclosure required on hosted fiat checkout UI.
pub const FIAT_KYC_DISCLOSURE: &str = "Paying by card or Apple Pay uses an external payment provider. That provider will verify your identity (KYC) and can link your payment to this order's Bitcoin address. OpenBazaar never sees your card details and never holds your funds.";

/// Runtime configuration for hosted fiat checkout (OFF by default).
#[derive(Clone, Debug)]
pub struct FiatCheckoutConfig {
    /// Master feature flag. Default `false`.
    pub enabled: bool,
    /// Provider identifier (`"none"` when disabled, `"mock"` for test mode).
    pub provider: String,
    /// Shared secret for HMAC-SHA256 webhook verification.
    pub webhook_secret: String,
    /// Quote lock lifetime in seconds.
    pub quote_ttl_secs: u64,
    /// Requested stock-hold extension in seconds (capped at `MAX_HOLD_EXTENSION_SECS`).
    pub hold_extension_secs: u64,
    /// Per-IP session creation limit per hour.
    pub max_sessions_per_ip_per_hour: usize,
    /// Optional local test-only URL called by the mock provider to settle exact
    /// sats on a test/offline chain when the buyer completes mock checkout.
    pub mock_settlement_hook_url: Option<String>,
}

impl Default for FiatCheckoutConfig {
    fn default() -> Self {
        let enabled = env_flag("OB_GATEWAY_FIAT_CHECKOUT");
        let provider = std::env::var("OB_GATEWAY_FIAT_PROVIDER")
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| if enabled { "mock".into() } else { "none".into() });
        let webhook_secret = std::env::var("OB_GATEWAY_FIAT_WEBHOOK_SECRET")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(generate_ephemeral_secret);
        let quote_ttl_secs = std::env::var("OB_GATEWAY_FIAT_QUOTE_TTL_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|&v| v >= 60 && v <= 3600)
            .unwrap_or(DEFAULT_QUOTE_TTL_SECS);
        let hold_extension_secs = std::env::var("OB_GATEWAY_FIAT_HOLD_EXTENSION_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(|v| v.min(MAX_HOLD_EXTENSION_SECS))
            .unwrap_or(DEFAULT_HOLD_EXTENSION_SECS);
        let mock_settlement_hook_url = std::env::var("OB_GATEWAY_MOCK_SETTLEMENT_URL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        Self {
            enabled,
            provider,
            webhook_secret,
            quote_ttl_secs,
            hold_extension_secs,
            max_sessions_per_ip_per_hour: DEFAULT_MAX_SESSIONS_PER_IP_PER_HOUR,
            mock_settlement_hook_url,
        }
    }
}

impl FiatCheckoutConfig {
    /// Construct a mock-enabled configuration for tests and local demos.
    pub fn mock_for_tests(webhook_secret: impl Into<String>) -> Self {
        Self {
            enabled: true,
            provider: "mock".into(),
            webhook_secret: webhook_secret.into(),
            quote_ttl_secs: DEFAULT_QUOTE_TTL_SECS,
            hold_extension_secs: DEFAULT_HOLD_EXTENSION_SECS,
            max_sessions_per_ip_per_hour: DEFAULT_MAX_SESSIONS_PER_IP_PER_HOUR,
            mock_settlement_hook_url: None,
        }
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn generate_ephemeral_secret() -> String {
    let mut hasher = Sha256::new();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.update(nanos.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(b"ob-gateway-ephemeral-fiat-webhook-secret");
    to_hex_bytes(&hasher.finalize())
}

fn to_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Errors produced by the hosted fiat checkout subsystem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FiatCheckoutError {
    Disabled,
    UnsupportedProvider(String),
    InvalidRequest(String),
    RateLimited(String),
    Unauthorized(String),
    NotFound(String),
    QuoteExpired,
    ProviderFailure(String),
    InvalidTransition(String),
}

impl FiatCheckoutError {
    pub fn http_status(&self) -> u16 {
        match self {
            Self::Disabled | Self::NotFound(_) => 404,
            Self::UnsupportedProvider(_) | Self::ProviderFailure(_) => 502,
            Self::InvalidRequest(_) | Self::InvalidTransition(_) => 400,
            Self::QuoteExpired => 410,
            Self::RateLimited(_) => 429,
            Self::Unauthorized(_) => 401,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::Disabled => "Hosted fiat checkout is not enabled.".into(),
            Self::UnsupportedProvider(p) => {
                format!("Fiat checkout provider '{p}' is not configured.")
            }
            Self::InvalidRequest(m)
            | Self::RateLimited(m)
            | Self::Unauthorized(m)
            | Self::NotFound(m)
            | Self::ProviderFailure(m)
            | Self::InvalidTransition(m) => m.clone(),
            Self::QuoteExpired => "This fiat quote has expired. Request a fresh quote to continue.".into(),
        }
    }
}

/// Supported fiat currencies and their minor-unit scale.
pub fn currency_scale(currency: &str) -> Option<u64> {
    match currency.trim().to_ascii_uppercase().as_str() {
        "USD" | "EUR" | "GBP" => Some(100),
        "JPY" => Some(1),
        _ => None,
    }
}

/// Format minor units into a buyer-facing fiat string (e.g. `$42.50 USD`, `¥6,500 JPY`).
pub fn format_fiat_minor(amount_minor: u64, currency: &str) -> String {
    let code = currency.trim().to_ascii_uppercase();
    let scale = currency_scale(&code).unwrap_or(100);
    let symbol = match code.as_str() {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" => "¥",
        _ => "",
    };
    if scale == 1 {
        format!("{symbol}{} {code}", format_commas(amount_minor))
    } else {
        let major = amount_minor / scale;
        let minor = amount_minor % scale;
        format!("{symbol}{}.{minor:02} {code}", format_commas(major))
    }
}

fn format_commas(n: u64) -> String {
    let digits: Vec<char> = n.to_string().chars().collect();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = digits.len();
    for (i, ch) in digits.into_iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Default reference BTC prices used only when the order lacks an explicit rate
/// in mock/test mode.
fn mock_reference_btc_rate(currency: &str) -> Option<f64> {
    match currency.trim().to_ascii_uppercase().as_str() {
        "USD" => Some(100_000.0),
        "EUR" => Some(92_000.0),
        "GBP" => Some(79_000.0),
        "JPY" => Some(15_000_000.0),
        _ => None,
    }
}

/// Input to request an exact-crypto fiat quote.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiatQuoteRequest {
    pub order_token: String,
    pub order_id: Option<String>,
    pub destination_address: String,
    pub exact_crypto_sats: u64,
    pub rail: String,
    pub fiat_currency: String,
    /// Locked fiat order subtotal in minor units, when the seller's node already priced it.
    pub fiat_subtotal_minor: Option<u64>,
    /// BTC price in major units of `fiat_currency`, when known.
    pub btc_fiat_rate: Option<f64>,
    pub now_secs: u64,
}

/// Locked all-in fiat quote guaranteeing exact crypto delivery to the seller address.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiatQuote {
    pub quote_id: String,
    pub provider: String,
    pub is_mock: bool,
    pub fiat_currency: String,
    pub currency_scale: u64,
    pub fiat_subtotal_minor: u64,
    pub provider_fee_minor: u64,
    pub network_fee_minor: u64,
    pub fiat_total_minor: u64,
    pub exact_crypto_sats: u64,
    pub destination_address: String,
    pub rail: String,
    pub locked_rate: f64,
    pub created_at: u64,
    pub expires_at: u64,
    pub fee_breakdown_note: String,
}

impl FiatQuote {
    pub fn is_expired(&self, now: u64) -> bool {
        now >= self.expires_at
    }

    pub fn subtotal_display(&self) -> String {
        format_fiat_minor(self.fiat_subtotal_minor, &self.fiat_currency)
    }

    pub fn provider_fee_display(&self) -> String {
        format_fiat_minor(self.provider_fee_minor, &self.fiat_currency)
    }

    pub fn network_fee_display(&self) -> String {
        format_fiat_minor(self.network_fee_minor, &self.fiat_currency)
    }

    pub fn total_display(&self) -> String {
        format_fiat_minor(self.fiat_total_minor, &self.fiat_currency)
    }
}

/// Hosted checkout session returned by a provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSession {
    pub provider_session_id: String,
    pub hosted_url: String,
    pub expires_at: u64,
}

/// Provider-facing refund request.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundRequest {
    pub session_id: String,
    pub provider_session_id: String,
    pub order_token: String,
    pub fiat_currency: String,
    pub refund_fiat_minor: u64,
    pub reason: String,
    pub idempotency_key: String,
}

/// Provider refund acknowledgement.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefundResult {
    pub refund_id: String,
    pub status: String,
    pub refunded_fiat_minor: u64,
}

/// Lifecycle state of a hosted fiat checkout session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FiatPaymentState {
    Pending,
    Sent,
    Confirming,
    Paid,
    Underpaid,
    Overpaid,
    Expired,
    LatePayment,
    Cancelled,
    Failed,
    RefundPending,
    Refunded,
}

impl FiatPaymentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Sent => "sent",
            Self::Confirming => "confirming",
            Self::Paid => "paid",
            Self::Underpaid => "underpaid",
            Self::Overpaid => "overpaid",
            Self::Expired => "expired",
            Self::LatePayment => "late_payment",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::RefundPending => "refund_pending",
            Self::Refunded => "refunded",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Waiting for card payment",
            Self::Sent => "Card charged — crypto sent",
            Self::Confirming => "Crypto confirming on-chain",
            Self::Paid => "Paid (exact crypto settled)",
            Self::Underpaid => "Underpaid — action required",
            Self::Overpaid => "Paid (overpaid — excess refundable)",
            Self::Expired => "Fiat quote expired",
            Self::LatePayment => "Late payment — refund available",
            Self::Cancelled => "Card checkout cancelled",
            Self::Failed => "Card payment failed",
            Self::RefundPending => "Refund in progress",
            Self::Refunded => "Refunded",
        }
    }

    pub fn is_terminal_paid(self) -> bool {
        matches!(self, Self::Paid | Self::Overpaid)
    }
}

/// Normalized webhook event kind emitted by a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookEventKind {
    Pending,
    Sent,
    Confirming,
    Paid,
    Failed,
    Cancelled,
    Expired,
    RefundPending,
    Refunded,
}

/// Verified webhook event payload.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookEvent {
    pub event_id: String,
    pub session_id: String,
    pub kind: WebhookEventKind,
    #[serde(default)]
    pub received_sats: Option<u64>,
    #[serde(default)]
    pub txid: Option<String>,
    #[serde(default)]
    pub confirmations: Option<u32>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub refund_id: Option<String>,
    #[serde(default)]
    pub timestamp: Option<u64>,
}

/// Provider abstraction so real providers (MoonPay Checkout, Coinbase Onramp,
/// Stripe Crypto Onramp, etc.) can be plugged in once approved by the owner.
pub trait FiatCheckoutProvider: Send + Sync {
    fn id(&self) -> &str;
    fn display_name(&self) -> &str;
    fn is_mock(&self) -> bool;

    fn create_quote(&self, req: &FiatQuoteRequest) -> Result<FiatQuote, FiatCheckoutError>;

    fn create_session(
        &self,
        quote: &FiatQuote,
        origin: &str,
        return_url: &str,
        cancel_url: &str,
    ) -> Result<ProviderSession, FiatCheckoutError>;

    fn verify_webhook(
        &self,
        raw_body: &[u8],
        signature_header: Option<&str>,
    ) -> Result<WebhookEvent, FiatCheckoutError>;

    fn request_refund(&self, req: &RefundRequest) -> Result<RefundResult, FiatCheckoutError>;
}

/// Pure-Rust RFC 2104 HMAC-SHA256 over `sha2::Sha256`.
pub fn compute_hmac_sha256(secret: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if secret.len() > BLOCK_SIZE {
        let digest = Sha256::digest(secret);
        key_block[..32].copy_from_slice(&digest);
    } else {
        key_block[..secret.len()].copy_from_slice(secret);
    }
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let outer_hash = outer.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_hash);
    out
}

/// Sign a webhook body with `sha256=<hex>` using HMAC-SHA256.
pub fn sign_webhook_body(secret: &str, body: &[u8]) -> String {
    let mac = compute_hmac_sha256(secret.as_bytes(), body);
    format!("sha256={}", to_hex_bytes(&mac))
}

/// Constant-time HMAC-SHA256 webhook signature verification.
pub fn verify_webhook_signature(secret: &str, body: &[u8], header: Option<&str>) -> bool {
    let Some(header) = header else {
        return false;
    };
    let provided = header
        .trim()
        .strip_prefix("sha256=")
        .or_else(|| header.trim().strip_prefix("SHA256="));
    let Some(provided_hex) = provided else {
        return false;
    };
    if provided_hex.len() != 64 {
        return false;
    }
    let expected = to_hex_bytes(&compute_hmac_sha256(secret.as_bytes(), body));
    let a = provided_hex.as_bytes();
    let b = expected.as_bytes();
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x.to_ascii_lowercase() ^ y;
    }
    diff == 0
}

/// Local test-only mock provider. Never contacts any external service, never
/// charges a card, and never uses real API keys.
#[derive(Clone, Debug)]
pub struct MockFiatProvider {
    webhook_secret: String,
    quote_ttl_secs: u64,
    counter: Arc<Mutex<u64>>,
}

impl MockFiatProvider {
    pub fn new(webhook_secret: impl Into<String>, quote_ttl_secs: u64) -> Self {
        Self {
            webhook_secret: webhook_secret.into(),
            quote_ttl_secs,
            counter: Arc::new(Mutex::new(1)),
        }
    }

    fn next_id(&self, prefix: &str, seed: &str) -> String {
        let mut c = self.counter.lock().unwrap_or_else(|e| e.into_inner());
        let n = *c;
        *c = c.wrapping_add(1);
        let mut hasher = Sha256::new();
        hasher.update(prefix.as_bytes());
        hasher.update(seed.as_bytes());
        hasher.update(n.to_le_bytes());
        let digest = hasher.finalize();
        format!("{prefix}_{}", to_hex_bytes(&digest[..8]))
    }

    pub fn webhook_secret(&self) -> &str {
        &self.webhook_secret
    }
}

impl FiatCheckoutProvider for MockFiatProvider {
    fn id(&self) -> &str {
        "mock"
    }

    fn display_name(&self) -> &str {
        "Mock Card / Apple Pay (Test Mode)"
    }

    fn is_mock(&self) -> bool {
        true
    }

    fn create_quote(&self, req: &FiatQuoteRequest) -> Result<FiatQuote, FiatCheckoutError> {
        if !req.rail.eq_ignore_ascii_case("btc") {
            return Err(FiatCheckoutError::InvalidRequest(
                "Hosted card checkout currently supports Bitcoin (BTC) orders only.".into(),
            ));
        }
        if req.exact_crypto_sats == 0 {
            return Err(FiatCheckoutError::InvalidRequest(
                "Order crypto amount must be greater than zero.".into(),
            ));
        }
        if req.destination_address.trim().is_empty() {
            return Err(FiatCheckoutError::InvalidRequest(
                "Order destination Bitcoin address is missing.".into(),
            ));
        }
        let currency = req.fiat_currency.trim().to_ascii_uppercase();
        let Some(scale) = currency_scale(&currency) else {
            return Err(FiatCheckoutError::InvalidRequest(format!(
                "Unsupported fiat currency '{currency}'. Supported: USD, EUR, GBP, JPY."
            )));
        };

        let rate = req
            .btc_fiat_rate
            .filter(|r| r.is_finite() && *r > 0.0)
            .or_else(|| {
                req.fiat_subtotal_minor.filter(|&m| m > 0).map(|minor| {
                    let fiat_major = minor as f64 / scale as f64;
                    let btc = req.exact_crypto_sats as f64 / 100_000_000.0;
                    fiat_major / btc
                })
            })
            .or_else(|| mock_reference_btc_rate(&currency))
            .ok_or_else(|| {
                FiatCheckoutError::InvalidRequest(format!(
                    "No BTC exchange rate available for {currency}."
                ))
            })?;

        let fiat_subtotal_minor = match req.fiat_subtotal_minor {
            Some(minor) if minor > 0 => minor,
            _ => {
                let btc = req.exact_crypto_sats as f64 / 100_000_000.0;
                let exact_minor = (btc * rate * scale as f64).ceil();
                (exact_minor as u64).max(1)
            }
        };

        // Transparent mock fee model: 2.9% + fixed card fee + ~1,500 sat miner fee.
        // Fees are added on top of the buyer's fiat total so the seller ALWAYS
        // receives `exact_crypto_sats`.
        let fixed_fee_minor: u64 = match currency.as_str() {
            "USD" => 30,
            "EUR" => 30,
            "GBP" => 25,
            "JPY" => 45,
            _ => 30,
        };
        let pct_fee_minor = ((fiat_subtotal_minor as u128 * 29) + 999) / 1000;
        let provider_fee_minor = (pct_fee_minor as u64).saturating_add(fixed_fee_minor);

        let est_miner_sats: f64 = 1_500.0;
        let network_fee_minor = ((est_miner_sats / 100_000_000.0) * rate * scale as f64)
            .ceil()
            .max(1.0) as u64;

        let fiat_total_minor = fiat_subtotal_minor
            .saturating_add(provider_fee_minor)
            .saturating_add(network_fee_minor);

        let quote_id = self.next_id("mq", &req.order_token);
        Ok(FiatQuote {
            quote_id,
            provider: self.id().into(),
            is_mock: true,
            fiat_currency: currency,
            currency_scale: scale,
            fiat_subtotal_minor,
            provider_fee_minor,
            network_fee_minor,
            fiat_total_minor,
            exact_crypto_sats: req.exact_crypto_sats,
            destination_address: req.destination_address.trim().to_string(),
            rail: "btc".into(),
            locked_rate: rate,
            created_at: req.now_secs,
            expires_at: req.now_secs.saturating_add(self.quote_ttl_secs),
            fee_breakdown_note: "Mock test quote: 2.9% + fixed card fee + estimated Bitcoin network fee. Seller receives the exact BTC amount.".into(),
        })
    }

    fn create_session(
        &self,
        quote: &FiatQuote,
        origin: &str,
        _return_url: &str,
        _cancel_url: &str,
    ) -> Result<ProviderSession, FiatCheckoutError> {
        let provider_session_id = self.next_id("msess", &quote.quote_id);
        let base = origin.trim_end_matches('/');
        let hosted_url = format!("{base}/fiat-checkout/mock/{provider_session_id}");
        Ok(ProviderSession {
            provider_session_id,
            hosted_url,
            expires_at: quote.expires_at,
        })
    }

    fn verify_webhook(
        &self,
        raw_body: &[u8],
        signature_header: Option<&str>,
    ) -> Result<WebhookEvent, FiatCheckoutError> {
        if !verify_webhook_signature(&self.webhook_secret, raw_body, signature_header) {
            return Err(FiatCheckoutError::Unauthorized(
                "Invalid or missing fiat webhook signature.".into(),
            ));
        }
        serde_json::from_slice::<WebhookEvent>(raw_body).map_err(|err| {
            FiatCheckoutError::InvalidRequest(format!("Invalid webhook JSON payload: {err}"))
        })
    }

    fn request_refund(&self, req: &RefundRequest) -> Result<RefundResult, FiatCheckoutError> {
        if req.refund_fiat_minor == 0 {
            return Err(FiatCheckoutError::InvalidRequest(
                "Refund amount must be greater than zero.".into(),
            ));
        }
        let refund_id = self.next_id("mref", &req.idempotency_key);
        Ok(RefundResult {
            refund_id,
            status: "refunded".into(),
            refunded_fiat_minor: req.refund_fiat_minor,
        })
    }
}

/// Persisted-in-memory checkout session tracked by the gateway.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FiatCheckoutSession {
    pub session_id: String,
    pub provider_session_id: String,
    pub order_token: String,
    pub order_id: Option<String>,
    pub title: String,
    pub store_name: String,
    pub quote: FiatQuote,
    pub hosted_url: String,
    pub return_url: String,
    pub cancel_url: String,
    pub state: FiatPaymentState,
    pub received_sats: u64,
    pub shortfall_sats: u64,
    pub excess_sats: u64,
    pub txid: Option<String>,
    pub confirmations: u32,
    pub failure_reason: Option<String>,
    pub refund_id: Option<String>,
    pub refunded_fiat_minor: u64,
    pub hold_extension_secs: u64,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(skip)]
    pub seen_events: Vec<String>,
}

impl FiatCheckoutSession {
    pub fn to_public_json(&self) -> Value {
        json!({
            "sessionId": self.session_id,
            "providerSessionId": self.provider_session_id,
            "provider": self.quote.provider,
            "isMock": self.quote.is_mock,
            "orderToken": self.order_token,
            "orderId": self.order_id,
            "title": self.title,
            "storeName": self.store_name,
            "state": self.state.as_str(),
            "stateLabel": self.state.label(),
            "hostedUrl": self.hosted_url,
            "returnUrl": self.return_url,
            "cancelUrl": self.cancel_url,
            "quote": {
                "quoteId": self.quote.quote_id,
                "fiatCurrency": self.quote.fiat_currency,
                "currencyScale": self.quote.currency_scale,
                "fiatSubtotalMinor": self.quote.fiat_subtotal_minor,
                "providerFeeMinor": self.quote.provider_fee_minor,
                "networkFeeMinor": self.quote.network_fee_minor,
                "fiatTotalMinor": self.quote.fiat_total_minor,
                "subtotalDisplay": self.quote.subtotal_display(),
                "providerFeeDisplay": self.quote.provider_fee_display(),
                "networkFeeDisplay": self.quote.network_fee_display(),
                "totalDisplay": self.quote.total_display(),
                "exactCryptoSats": self.quote.exact_crypto_sats,
                "destinationAddress": self.quote.destination_address,
                "rail": self.quote.rail,
                "lockedRate": self.quote.locked_rate,
                "createdAt": self.quote.created_at,
                "expiresAt": self.quote.expires_at,
                "feeBreakdownNote": self.quote.fee_breakdown_note,
            },
            "receivedSats": self.received_sats,
            "shortfallSats": self.shortfall_sats,
            "excessSats": self.excess_sats,
            "txid": self.txid,
            "confirmations": self.confirmations,
            "failureReason": self.failure_reason,
            "refundId": self.refund_id,
            "refundedFiatMinor": self.refunded_fiat_minor,
            "holdExtensionSecs": self.hold_extension_secs,
            "privacyDisclosure": FIAT_KYC_DISCLOSURE,
            "createdAt": self.created_at,
            "updatedAt": self.updated_at,
        })
    }
}

struct IpRateBucket {
    hits: Vec<Instant>,
}

impl IpRateBucket {
    fn allow(&mut self, limit: usize, window: Duration) -> bool {
        let now = Instant::now();
        self.hits
            .retain(|t| now.saturating_duration_since(*t) < window);
        if self.hits.len() >= limit {
            return false;
        }
        self.hits.push(now);
        true
    }
}

struct ManagerState {
    sessions: HashMap<String, FiatCheckoutSession>,
    by_token: HashMap<String, String>,
    by_provider_id: HashMap<String, String>,
    rates: HashMap<String, IpRateBucket>,
}

/// Thread-safe coordinator for feature-flagged hosted fiat checkout sessions.
#[derive(Clone)]
pub struct FiatCheckoutManager {
    config: FiatCheckoutConfig,
    provider: Option<Arc<dyn FiatCheckoutProvider>>,
    state: Arc<Mutex<ManagerState>>,
}

impl FiatCheckoutManager {
    pub fn new(config: FiatCheckoutConfig) -> Self {
        let provider: Option<Arc<dyn FiatCheckoutProvider>> = if !config.enabled {
            None
        } else if config.provider.eq_ignore_ascii_case("mock") {
            Some(Arc::new(MockFiatProvider::new(
                config.webhook_secret.clone(),
                config.quote_ttl_secs,
            )))
        } else {
            None
        };
        Self {
            config,
            provider,
            state: Arc::new(Mutex::new(ManagerState {
                sessions: HashMap::new(),
                by_token: HashMap::new(),
                by_provider_id: HashMap::new(),
                rates: HashMap::new(),
            })),
        }
    }

    /// Construct with a custom provider implementation (for tests or future real providers).
    pub fn with_provider(
        config: FiatCheckoutConfig,
        provider: Arc<dyn FiatCheckoutProvider>,
    ) -> Self {
        Self {
            config,
            provider: Some(provider),
            state: Arc::new(Mutex::new(ManagerState {
                sessions: HashMap::new(),
                by_token: HashMap::new(),
                by_provider_id: HashMap::new(),
                rates: HashMap::new(),
            })),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled && self.provider.is_some()
    }

    pub fn config(&self) -> &FiatCheckoutConfig {
        &self.config
    }

    fn require_provider(&self) -> Result<&Arc<dyn FiatCheckoutProvider>, FiatCheckoutError> {
        if !self.config.enabled {
            return Err(FiatCheckoutError::Disabled);
        }
        self.provider
            .as_ref()
            .ok_or_else(|| FiatCheckoutError::UnsupportedProvider(self.config.provider.clone()))
    }

    /// Build a locked quote preview for a guest order without creating a session yet.
    pub fn preview_quote(
        &self,
        order_status: &Value,
        requested_currency: Option<&str>,
    ) -> Result<FiatQuote, FiatCheckoutError> {
        let provider = self.require_provider()?;
        let req = quote_request_from_order(order_status, requested_currency, now_secs())?;
        provider.create_quote(&req)
    }

    /// Create a new hosted fiat checkout session locked to the order's exact crypto amount.
    pub fn create_session(
        &self,
        order_status: &Value,
        origin: &str,
        client_ip: &str,
        requested_currency: Option<&str>,
    ) -> Result<FiatCheckoutSession, FiatCheckoutError> {
        self.create_session_at(order_status, origin, client_ip, requested_currency, now_secs())
    }

    /// Deterministic-timestamp variant for unit tests.
    pub fn create_session_at(
        &self,
        order_status: &Value,
        origin: &str,
        client_ip: &str,
        requested_currency: Option<&str>,
        now: u64,
    ) -> Result<FiatCheckoutSession, FiatCheckoutError> {
        let provider = self.require_provider()?;
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let bucket = st
                .rates
                .entry(client_ip.to_string())
                .or_insert_with(|| IpRateBucket { hits: Vec::new() });
            if !bucket.allow(
                self.config.max_sessions_per_ip_per_hour,
                Duration::from_secs(60 * 60),
            ) {
                return Err(FiatCheckoutError::RateLimited(
                    "Too many card checkout attempts from this network. Try again later.".into(),
                ));
            }
        }

        let req = quote_request_from_order(order_status, requested_currency, now)?;
        let quote = provider.create_quote(&req)?;

        let base = origin.trim_end_matches('/');
        let return_url = format!("{base}/checkout/{}?pay=fiat", req.order_token);
        let cancel_url = format!("{base}/checkout/{}?pay=fiat&cancelled=1", req.order_token);

        let prov = provider.create_session(&quote, origin, &return_url, &cancel_url)?;
        let session_id = prov.provider_session_id.clone();
        let return_url_with_session = format!(
            "{base}/checkout/{}?pay=fiat&fiat_session={session_id}",
            req.order_token
        );

        let session = FiatCheckoutSession {
            session_id: session_id.clone(),
            provider_session_id: prov.provider_session_id.clone(),
            order_token: req.order_token.clone(),
            order_id: req.order_id.clone(),
            title: order_status["title"].as_str().unwrap_or("Order").to_string(),
            store_name: order_status["storeName"]
                .as_str()
                .unwrap_or("Store")
                .to_string(),
            quote,
            hosted_url: prov.hosted_url,
            return_url: return_url_with_session,
            cancel_url,
            state: FiatPaymentState::Pending,
            received_sats: 0,
            shortfall_sats: 0,
            excess_sats: 0,
            txid: None,
            confirmations: 0,
            failure_reason: None,
            refund_id: None,
            refunded_fiat_minor: 0,
            hold_extension_secs: self.config.hold_extension_secs.min(MAX_HOLD_EXTENSION_SECS),
            created_at: now,
            updated_at: now,
            seen_events: Vec::new(),
        };

        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.by_token.insert(req.order_token, session_id.clone());
        st.by_provider_id
            .insert(prov.provider_session_id, session_id.clone());
        st.sessions.insert(session_id, session.clone());
        Ok(session)
    }

    pub fn get_session(&self, session_id: &str) -> Option<FiatCheckoutSession> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = st
            .by_provider_id
            .get(session_id)
            .cloned()
            .unwrap_or_else(|| session_id.to_string());
        let session = st.sessions.get_mut(&id)?;
        let now = now_secs();
        if session.state == FiatPaymentState::Pending && session.quote.is_expired(now) {
            session.state = FiatPaymentState::Expired;
            session.updated_at = now;
        }
        Some(session.clone())
    }

    pub fn get_session_for_token(&self, order_token: &str) -> Option<FiatCheckoutSession> {
        let id = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.by_token.get(order_token).cloned()?
        };
        self.get_session(&id)
    }

    /// Reconcile a fiat session against the upstream `ob-node` guest order status
    /// (which reflects `node/watch.rs` on-chain confirmations and `receivedSats`).
    pub fn sync_with_node_status(
        &self,
        order_token: &str,
        node_status: &Value,
    ) -> Option<FiatCheckoutSession> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = st.by_token.get(order_token)?.clone();
        let session = st.sessions.get_mut(&id)?;
        let now = now_secs();

        let node_state = node_status["status"].as_str().unwrap_or("");
        let received = node_status["receivedSats"].as_u64().unwrap_or(0);
        let due = session.quote.exact_crypto_sats;

        if received > session.received_sats {
            session.received_sats = received;
        }
        if let Some(first_tx) = node_status["txids"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|v| v.as_str())
        {
            if session.txid.is_none() {
                session.txid = Some(first_tx.to_string());
            }
        }

        if !matches!(
            session.state,
            FiatPaymentState::RefundPending | FiatPaymentState::Refunded
        ) {
            if node_state.eq_ignore_ascii_case("Paid") {
                if session.received_sats > due {
                    session.state = FiatPaymentState::Overpaid;
                    session.excess_sats = session.received_sats - due;
                    session.shortfall_sats = 0;
                } else {
                    session.state = FiatPaymentState::Paid;
                    if session.received_sats < due {
                        session.received_sats = due;
                    }
                    session.shortfall_sats = 0;
                    session.excess_sats = 0;
                }
                session.updated_at = now;
            } else if node_state.eq_ignore_ascii_case("Payment seen")
                && !session.state.is_terminal_paid()
            {
                if session.received_sats > 0 && session.received_sats < due {
                    session.state = FiatPaymentState::Underpaid;
                    session.shortfall_sats = due - session.received_sats;
                } else {
                    session.state = FiatPaymentState::Confirming;
                    session.shortfall_sats = 0;
                }
                session.updated_at = now;
            } else if session.received_sats > 0
                && session.received_sats < due
                && !session.state.is_terminal_paid()
            {
                session.state = FiatPaymentState::Underpaid;
                session.shortfall_sats = due - session.received_sats;
                session.updated_at = now;
            }
        }

        Some(session.clone())
    }

    /// Verify and apply a provider webhook. Returns `(session, was_duplicate)`.
    pub fn handle_webhook(
        &self,
        raw_body: &[u8],
        signature_header: Option<&str>,
    ) -> Result<(FiatCheckoutSession, bool), FiatCheckoutError> {
        self.handle_webhook_at(raw_body, signature_header, now_secs())
    }

    /// Deterministic-timestamp webhook handler for unit tests.
    pub fn handle_webhook_at(
        &self,
        raw_body: &[u8],
        signature_header: Option<&str>,
        now: u64,
    ) -> Result<(FiatCheckoutSession, bool), FiatCheckoutError> {
        let provider = self.require_provider()?;
        let event = provider.verify_webhook(raw_body, signature_header)?;
        self.apply_verified_event(event, now)
    }

    fn apply_verified_event(
        &self,
        event: WebhookEvent,
        now: u64,
    ) -> Result<(FiatCheckoutSession, bool), FiatCheckoutError> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = st
            .by_provider_id
            .get(&event.session_id)
            .cloned()
            .unwrap_or_else(|| event.session_id.clone());
        let Some(session) = st.sessions.get_mut(&id) else {
            return Err(FiatCheckoutError::NotFound(format!(
                "Unknown fiat checkout session '{}'.",
                event.session_id
            )));
        };

        // Idempotent duplicate webhook handling.
        if !event.event_id.is_empty() && session.seen_events.iter().any(|e| e == &event.event_id) {
            return Ok((session.clone(), true));
        }
        if !event.event_id.is_empty() {
            session.seen_events.push(event.event_id.clone());
        }

        let event_ts = event.timestamp.unwrap_or(now);
        let due = session.quote.exact_crypto_sats;

        if let Some(txid) = event.txid.filter(|t| !t.is_empty()) {
            session.txid = Some(txid);
        }
        if let Some(confs) = event.confirmations {
            session.confirmations = confs;
        }
        if let Some(sats) = event.received_sats {
            session.received_sats = sats;
        }

        match event.kind {
            WebhookEventKind::Pending => {
                // Never regress a more advanced state.
                if session.state == FiatPaymentState::Pending && session.quote.is_expired(event_ts)
                {
                    session.state = FiatPaymentState::Expired;
                }
            }
            WebhookEventKind::Expired => {
                if !session.state.is_terminal_paid()
                    && !matches!(
                        session.state,
                        FiatPaymentState::Sent
                            | FiatPaymentState::Confirming
                            | FiatPaymentState::RefundPending
                            | FiatPaymentState::Refunded
                    )
                {
                    session.state = FiatPaymentState::Expired;
                }
            }
            WebhookEventKind::Cancelled => {
                if !session.state.is_terminal_paid()
                    && !matches!(
                        session.state,
                        FiatPaymentState::RefundPending | FiatPaymentState::Refunded
                    )
                {
                    session.state = FiatPaymentState::Cancelled;
                    session.failure_reason = event
                        .reason
                        .or_else(|| Some("Buyer cancelled card checkout.".into()));
                }
            }
            WebhookEventKind::Failed => {
                if !session.state.is_terminal_paid()
                    && !matches!(
                        session.state,
                        FiatPaymentState::RefundPending | FiatPaymentState::Refunded
                    )
                {
                    session.state = FiatPaymentState::Failed;
                    session.failure_reason = event
                        .reason
                        .or_else(|| Some("Card payment was declined by the provider.".into()));
                }
            }
            WebhookEventKind::Sent | WebhookEventKind::Confirming | WebhookEventKind::Paid => {
                if matches!(
                    session.state,
                    FiatPaymentState::RefundPending | FiatPaymentState::Refunded
                ) {
                    return Ok((session.clone(), false));
                }
                let arrived_late = (session.state == FiatPaymentState::Expired
                    || (session.state == FiatPaymentState::Pending
                        && session.quote.is_expired(event_ts)))
                    && !session.state.is_terminal_paid();

                let received = event.received_sats.unwrap_or(if event.kind == WebhookEventKind::Paid {
                    due
                } else {
                    session.received_sats
                });
                session.received_sats = received;

                if arrived_late {
                    session.state = FiatPaymentState::LatePayment;
                    session.failure_reason = Some(
                        "Payment arrived after the locked quote expired. Request a refund or contact the seller.".into(),
                    );
                } else if received > 0 && received < due {
                    session.state = FiatPaymentState::Underpaid;
                    session.shortfall_sats = due - received;
                    session.excess_sats = 0;
                    session.failure_reason = Some(format!(
                        "Received {received} sats, short by {} sats.",
                        due - received
                    ));
                } else if received > due && event.kind == WebhookEventKind::Paid {
                    session.state = FiatPaymentState::Overpaid;
                    session.shortfall_sats = 0;
                    session.excess_sats = received - due;
                    session.failure_reason = None;
                } else {
                    match event.kind {
                        WebhookEventKind::Sent => {
                            if !session.state.is_terminal_paid()
                                && session.state != FiatPaymentState::Confirming
                            {
                                session.state = FiatPaymentState::Sent;
                            }
                        }
                        WebhookEventKind::Confirming => {
                            if !session.state.is_terminal_paid() {
                                session.state = FiatPaymentState::Confirming;
                            }
                        }
                        WebhookEventKind::Paid => {
                            session.state = FiatPaymentState::Paid;
                            session.shortfall_sats = 0;
                            session.excess_sats = 0;
                            session.failure_reason = None;
                        }
                        _ => {}
                    }
                }
            }
            WebhookEventKind::RefundPending => {
                if session.state != FiatPaymentState::Refunded {
                    session.state = FiatPaymentState::RefundPending;
                    if let Some(rid) = event.refund_id {
                        session.refund_id = Some(rid);
                    }
                }
            }
            WebhookEventKind::Refunded => {
                session.state = FiatPaymentState::Refunded;
                if let Some(rid) = event.refund_id {
                    session.refund_id = Some(rid);
                }
                if session.refunded_fiat_minor == 0 {
                    session.refunded_fiat_minor = session.quote.fiat_total_minor;
                }
            }
        }

        session.updated_at = now;
        Ok((session.clone(), false))
    }

    /// Initiate an order-linked refund through the configured provider.
    /// Supported for `Underpaid`, `Overpaid` (excess only), `LatePayment`,
    /// or `Paid` (seller-approved full refund). Idempotent if already refunded.
    pub fn request_refund(
        &self,
        session_id: &str,
        reason: &str,
    ) -> Result<FiatCheckoutSession, FiatCheckoutError> {
        let provider = self.require_provider()?;
        let snapshot = self
            .get_session(session_id)
            .ok_or_else(|| FiatCheckoutError::NotFound("Fiat checkout session not found.".into()))?;

        if snapshot.state == FiatPaymentState::Refunded {
            return Ok(snapshot);
        }

        let refund_fiat_minor = match snapshot.state {
            FiatPaymentState::Underpaid
            | FiatPaymentState::LatePayment
            | FiatPaymentState::Paid => snapshot.quote.fiat_total_minor,
            FiatPaymentState::Overpaid => {
                // Refund only the overpaid portion proportionally in fiat minor units.
                let ratio = snapshot.excess_sats as f64
                    / snapshot.quote.exact_crypto_sats.max(1) as f64;
                ((snapshot.quote.fiat_subtotal_minor as f64 * ratio).ceil() as u64).max(1)
            }
            _ => {
                return Err(FiatCheckoutError::InvalidTransition(format!(
                    "Cannot refund a session in state '{}'.",
                    snapshot.state.as_str()
                )));
            }
        };

        let req = RefundRequest {
            session_id: snapshot.session_id.clone(),
            provider_session_id: snapshot.provider_session_id.clone(),
            order_token: snapshot.order_token.clone(),
            fiat_currency: snapshot.quote.fiat_currency.clone(),
            refund_fiat_minor,
            reason: if reason.trim().is_empty() {
                "Order refund".into()
            } else {
                reason.trim().to_string()
            },
            idempotency_key: format!("refund:{}:{}", snapshot.session_id, snapshot.state.as_str()),
        };

        let res = provider.request_refund(&req)?;
        let now = now_secs();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let session = st
            .sessions
            .get_mut(&snapshot.session_id)
            .ok_or_else(|| FiatCheckoutError::NotFound("Fiat checkout session not found.".into()))?;
        session.refund_id = Some(res.refund_id);
        session.refunded_fiat_minor = res.refunded_fiat_minor;
        session.state = if res.status.eq_ignore_ascii_case("refunded") {
            FiatPaymentState::Refunded
        } else {
            FiatPaymentState::RefundPending
        };
        session.updated_at = now;
        Ok(session.clone())
    }

    /// Execute a mock hosted checkout action (`pay_exact`, `underpay`, `overpay`,
    /// `fail`, `cancel`) by generating and verifying a real HMAC-signed webhook.
    /// When `mock_settlement_hook_url` is configured and crypto is sent, also
    /// posts the settlement details to the local test hook so a test/offline chain
    /// can credit the seller's order address.
    pub fn execute_mock_action(
        &self,
        session_id: &str,
        action: &str,
    ) -> Result<FiatCheckoutSession, FiatCheckoutError> {
        let provider = self.require_provider()?;
        if !provider.is_mock() {
            return Err(FiatCheckoutError::InvalidRequest(
                "Mock checkout actions are only available in mock provider mode.".into(),
            ));
        }
        let session = self
            .get_session(session_id)
            .ok_or_else(|| FiatCheckoutError::NotFound("Mock checkout session not found.".into()))?;
        let now = now_secs();
        let due = session.quote.exact_crypto_sats;

        let (kind, received_sats, reason, txid) = match action {
            "pay_exact" => (
                WebhookEventKind::Paid,
                Some(due),
                None,
                Some(mock_txid(&session.session_id, due)),
            ),
            "underpay" => {
                let short = (due / 2).max(1).min(due.saturating_sub(1));
                (
                    WebhookEventKind::Sent,
                    Some(short),
                    Some("Mock underpayment simulated.".into()),
                    Some(mock_txid(&session.session_id, short)),
                )
            }
            "overpay" => {
                let over = due.saturating_add((due / 10).max(500));
                (
                    WebhookEventKind::Paid,
                    Some(over),
                    None,
                    Some(mock_txid(&session.session_id, over)),
                )
            }
            "fail" => (
                WebhookEventKind::Failed,
                None,
                Some("Mock card declined (insufficient funds).".into()),
                None,
            ),
            "cancel" => (
                WebhookEventKind::Cancelled,
                None,
                Some("Buyer cancelled mock card checkout.".into()),
                None,
            ),
            other => {
                return Err(FiatCheckoutError::InvalidRequest(format!(
                    "Unknown mock checkout action '{other}'."
                )));
            }
        };

        // Optional local test-chain settlement hook (used in E2E tests).
        if let (Some(hook_url), Some(sats)) = (&self.config.mock_settlement_hook_url, received_sats)
        {
            if sats > 0 && is_loopback_url(hook_url) {
                let payload = json!({
                    "sessionId": session.session_id,
                    "orderToken": session.order_token,
                    "orderId": session.order_id,
                    "address": session.quote.destination_address,
                    "amountSats": sats,
                    "txid": txid,
                });
                let _ = ureq::post(hook_url)
                    .timeout(Duration::from_secs(10))
                    .send_json(payload);
            }
        }

        let event = WebhookEvent {
            event_id: format!("mevt_{}_{}_{}", session.session_id, action, now),
            session_id: session.session_id.clone(),
            kind,
            received_sats,
            txid,
            confirmations: (kind == WebhookEventKind::Paid).then_some(3),
            reason,
            refund_id: None,
            timestamp: Some(now),
        };
        let raw = serde_json::to_vec(&event)
            .map_err(|e| FiatCheckoutError::ProviderFailure(e.to_string()))?;
        let sig = sign_webhook_body(&self.config.webhook_secret, &raw);
        let (updated, _) = self.handle_webhook_at(&raw, Some(&sig), now)?;
        Ok(updated)
    }
}

fn is_loopback_url(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://localhost:")
        || url.starts_with("http://[::1]:")
}

fn mock_txid(session_id: &str, sats: u64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mock-btc-tx:");
    hasher.update(session_id.as_bytes());
    hasher.update(sats.to_le_bytes());
    to_hex_bytes(&hasher.finalize())
}

fn quote_request_from_order(
    order_status: &Value,
    requested_currency: Option<&str>,
    now: u64,
) -> Result<FiatQuoteRequest, FiatCheckoutError> {
    let order_token = order_status["token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| FiatCheckoutError::InvalidRequest("Order token is missing.".into()))?
        .to_string();
    let rail = order_status["rail"].as_str().unwrap_or("btc").to_string();
    let destination_address = order_status["paymentTarget"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| order_status["address"].as_str())
        .unwrap_or("")
        .to_string();
    let exact_crypto_sats = order_status["amountSats"].as_u64().unwrap_or(0);
    let order_id = order_status["orderId"].as_str().map(str::to_string);

    let order_quote = order_status["quote"].as_object();
    let order_currency = order_quote
        .and_then(|q| q.get("currency"))
        .and_then(|v| v.as_str())
        .map(str::to_ascii_uppercase);
    let fiat_currency = requested_currency
        .map(|c| c.trim().to_ascii_uppercase())
        .filter(|c| !c.is_empty())
        .or_else(|| order_currency.clone())
        .unwrap_or_else(|| "USD".into());

    // Only reuse the order's locked fiat subtotal when the currencies match.
    let same_currency = order_currency
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(&fiat_currency));
    let fiat_subtotal_minor = if same_currency {
        order_quote
            .and_then(|q| q.get("total"))
            .and_then(|v| v.as_u64())
    } else {
        None
    };
    let btc_fiat_rate = if same_currency {
        order_quote
            .and_then(|q| q.get("rate"))
            .and_then(|v| v.as_f64())
    } else {
        None
    };

    Ok(FiatQuoteRequest {
        order_token,
        order_id,
        destination_address,
        exact_crypto_sats,
        rail,
        fiat_currency,
        fiat_subtotal_minor,
        btc_fiat_rate,
        now_secs: now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_order(currency: &str, total_minor: u64, rate: f64, sats: u64) -> Value {
        json!({
            "token": "tok_test_order_1234567890",
            "orderId": "ord_abc123",
            "title": "Charizard Holo PSA 9",
            "storeName": "Card Vault",
            "rail": "btc",
            "address": "tb1qexampleorderaddress000000000000000000000",
            "paymentTarget": "tb1qexampleorderaddress000000000000000000000",
            "amountSats": sats,
            "status": "Awaiting payment",
            "quote": {
                "currency": currency,
                "total": total_minor,
                "rate": rate,
            }
        })
    }

    #[test]
    fn disabled_by_default_and_rejects_operations() {
        let cfg = FiatCheckoutConfig {
            enabled: false,
            provider: "none".into(),
            webhook_secret: "secret".into(),
            quote_ttl_secs: DEFAULT_QUOTE_TTL_SECS,
            hold_extension_secs: DEFAULT_HOLD_EXTENSION_SECS,
            max_sessions_per_ip_per_hour: 10,
            mock_settlement_hook_url: None,
        };
        let mgr = FiatCheckoutManager::new(cfg);
        assert!(!mgr.is_enabled());
        let order = sample_order("USD", 5000, 100_000.0, 50_000);
        assert_eq!(
            mgr.preview_quote(&order, None).unwrap_err(),
            FiatCheckoutError::Disabled
        );
        assert_eq!(
            mgr.create_session(&order, "https://shop.openbazaar.org", "127.0.0.1", None)
                .unwrap_err(),
            FiatCheckoutError::Disabled
        );
        assert_eq!(
            mgr.handle_webhook(b"{}", None).unwrap_err(),
            FiatCheckoutError::Disabled
        );
    }

    #[test]
    fn quotes_lock_exact_crypto_across_usd_eur_gbp_jpy() {
        let mgr = FiatCheckoutManager::new(FiatCheckoutConfig::mock_for_tests("whsec_test"));
        for (ccy, minor, rate, sats, expected_prefix) in [
            ("USD", 5000u64, 100_000.0, 50_000u64, "$"),
            ("EUR", 4600u64, 92_000.0, 50_000u64, "€"),
            ("GBP", 3950u64, 79_000.0, 50_000u64, "£"),
            ("JPY", 7500u64, 15_000_000.0, 50_000u64, "¥"),
        ] {
            let order = sample_order(ccy, minor, rate, sats);
            let quote = mgr.preview_quote(&order, None).unwrap();
            assert_eq!(quote.fiat_currency, ccy);
            assert_eq!(quote.fiat_subtotal_minor, minor);
            assert_eq!(quote.exact_crypto_sats, sats);
            assert!(quote.provider_fee_minor > 0);
            assert!(quote.network_fee_minor > 0);
            assert_eq!(
                quote.fiat_total_minor,
                quote.fiat_subtotal_minor + quote.provider_fee_minor + quote.network_fee_minor
            );
            assert!(quote.total_display().starts_with(expected_prefix));
            assert!(quote.total_display().ends_with(ccy));
        }
    }

    #[test]
    fn forged_or_missing_webhook_signatures_are_rejected_with_401() {
        let mgr = FiatCheckoutManager::new(FiatCheckoutConfig::mock_for_tests("whsec_super_secret"));
        let order = sample_order("USD", 5000, 100_000.0, 50_000);
        let sess = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "127.0.0.1", None, 1000)
            .unwrap();
        let body = serde_json::to_vec(&json!({
            "eventId": "evt_1",
            "sessionId": sess.session_id,
            "kind": "paid",
            "receivedSats": 50_000
        }))
        .unwrap();

        let err_missing = mgr.handle_webhook_at(&body, None, 1010).unwrap_err();
        assert_eq!(err_missing.http_status(), 401);

        let err_forged = mgr
            .handle_webhook_at(
                &body,
                Some("sha256=0000000000000000000000000000000000000000000000000000000000000000"),
                1010,
            )
            .unwrap_err();
        assert_eq!(err_forged.http_status(), 401);

        let err_wrong_secret = mgr
            .handle_webhook_at(&body, Some(&sign_webhook_body("wrong_secret", &body)), 1010)
            .unwrap_err();
        assert_eq!(err_wrong_secret.http_status(), 401);
    }

    #[test]
    fn exact_payment_lifecycle_and_duplicate_webhook_idempotency() {
        let secret = "whsec_lifecycle";
        let mgr = FiatCheckoutManager::new(FiatCheckoutConfig::mock_for_tests(secret));
        let order = sample_order("USD", 5000, 100_000.0, 50_000);
        let sess = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "127.0.0.1", None, 1000)
            .unwrap();
        assert_eq!(sess.state, FiatPaymentState::Pending);

        for (eid, kind, expected) in [
            ("e1", "sent", FiatPaymentState::Sent),
            ("e2", "confirming", FiatPaymentState::Confirming),
            ("e3", "paid", FiatPaymentState::Paid),
        ] {
            let body = serde_json::to_vec(&json!({
                "eventId": eid,
                "sessionId": sess.session_id,
                "kind": kind,
                "receivedSats": 50_000,
                "txid": "tx_exact_001",
                "timestamp": 1050
            }))
            .unwrap();
            let sig = sign_webhook_body(secret, &body);
            let (updated, dup) = mgr.handle_webhook_at(&body, Some(&sig), 1050).unwrap();
            assert!(!dup);
            assert_eq!(updated.state, expected);
            assert_eq!(updated.received_sats, 50_000);
        }

        // Duplicate paid webhook is idempotent.
        let dup_body = serde_json::to_vec(&json!({
            "eventId": "e3",
            "sessionId": sess.session_id,
            "kind": "paid",
            "receivedSats": 50_000,
            "timestamp": 1060
        }))
        .unwrap();
        let (after_dup, was_dup) = mgr
            .handle_webhook_at(&dup_body, Some(&sign_webhook_body(secret, &dup_body)), 1060)
            .unwrap();
        assert!(was_dup);
        assert_eq!(after_dup.state, FiatPaymentState::Paid);

        // Out-of-order failed webhook never regresses Paid.
        let stale_fail = serde_json::to_vec(&json!({
            "eventId": "e4_stale",
            "sessionId": sess.session_id,
            "kind": "failed",
            "timestamp": 1070
        }))
        .unwrap();
        let (after_stale, _) = mgr
            .handle_webhook_at(&stale_fail, Some(&sign_webhook_body(secret, &stale_fail)), 1070)
            .unwrap();
        assert_eq!(after_stale.state, FiatPaymentState::Paid);
    }

    #[test]
    fn underpay_overpay_expiry_late_failure_and_refund_flows() {
        let secret = "whsec_edges";
        let mgr = FiatCheckoutManager::new(FiatCheckoutConfig::mock_for_tests(secret));
        let order = sample_order("EUR", 4600, 92_000.0, 50_000);

        // 1. Underpay -> refund
        let s1 = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "10.0.0.1", None, 1000)
            .unwrap();
        let under_body = serde_json::to_vec(&json!({
            "eventId": "u1",
            "sessionId": s1.session_id,
            "kind": "sent",
            "receivedSats": 35_000,
            "timestamp": 1010
        }))
        .unwrap();
        let (u, _) = mgr
            .handle_webhook_at(&under_body, Some(&sign_webhook_body(secret, &under_body)), 1010)
            .unwrap();
        assert_eq!(u.state, FiatPaymentState::Underpaid);
        assert_eq!(u.shortfall_sats, 15_000);
        let refunded = mgr.request_refund(&s1.session_id, "Underpayment refund").unwrap();
        assert_eq!(refunded.state, FiatPaymentState::Refunded);
        assert_eq!(refunded.refunded_fiat_minor, s1.quote.fiat_total_minor);
        assert!(refunded.refund_id.is_some());

        // 2. Overpay -> excess refund
        let s2 = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "10.0.0.2", None, 1000)
            .unwrap();
        let over_body = serde_json::to_vec(&json!({
            "eventId": "o1",
            "sessionId": s2.session_id,
            "kind": "paid",
            "receivedSats": 60_000,
            "timestamp": 1020
        }))
        .unwrap();
        let (o, _) = mgr
            .handle_webhook_at(&over_body, Some(&sign_webhook_body(secret, &over_body)), 1020)
            .unwrap();
        assert_eq!(o.state, FiatPaymentState::Overpaid);
        assert_eq!(o.excess_sats, 10_000);
        let excess_refund = mgr.request_refund(&s2.session_id, "Overpayment excess").unwrap();
        assert_eq!(excess_refund.state, FiatPaymentState::Refunded);
        assert!(excess_refund.refunded_fiat_minor < s2.quote.fiat_total_minor);

        // 3. Expiry -> late payment -> refund
        let s3 = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "10.0.0.3", None, 1000)
            .unwrap();
        let late_ts = s3.quote.expires_at + 60;
        let late_body = serde_json::to_vec(&json!({
            "eventId": "l1",
            "sessionId": s3.session_id,
            "kind": "paid",
            "receivedSats": 50_000,
            "timestamp": late_ts
        }))
        .unwrap();
        let (late, _) = mgr
            .handle_webhook_at(&late_body, Some(&sign_webhook_body(secret, &late_body)), late_ts)
            .unwrap();
        assert_eq!(late.state, FiatPaymentState::LatePayment);
        let late_refund = mgr.request_refund(&s3.session_id, "Late payment").unwrap();
        assert_eq!(late_refund.state, FiatPaymentState::Refunded);

        // 4. Provider failure / card declined cannot be refunded
        let s4 = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "10.0.0.4", None, 1000)
            .unwrap();
        let fail_body = serde_json::to_vec(&json!({
            "eventId": "f1",
            "sessionId": s4.session_id,
            "kind": "failed",
            "reason": "Card declined",
            "timestamp": 1030
        }))
        .unwrap();
        let (failed, _) = mgr
            .handle_webhook_at(&fail_body, Some(&sign_webhook_body(secret, &fail_body)), 1030)
            .unwrap();
        assert_eq!(failed.state, FiatPaymentState::Failed);
        assert!(mgr.request_refund(&s4.session_id, "nope").is_err());
    }

    #[test]
    fn rate_limits_session_creation_per_ip() {
        let mut cfg = FiatCheckoutConfig::mock_for_tests("whsec_rate");
        cfg.max_sessions_per_ip_per_hour = 2;
        let mgr = FiatCheckoutManager::new(cfg);
        let order = sample_order("USD", 5000, 100_000.0, 50_000);
        assert!(mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "192.0.2.10", None, 1000)
            .is_ok());
        assert!(mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "192.0.2.10", None, 1001)
            .is_ok());
        let err = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "192.0.2.10", None, 1002)
            .unwrap_err();
        assert_eq!(err.http_status(), 429);
    }

    #[test]
    fn syncs_with_node_watcher_status() {
        let mgr = FiatCheckoutManager::new(FiatCheckoutConfig::mock_for_tests("whsec_sync"));
        let order = sample_order("USD", 5000, 100_000.0, 50_000);
        let sess = mgr
            .create_session_at(&order, "http://127.0.0.1:8080", "127.0.0.1", None, 1000)
            .unwrap();

        let confirming = mgr
            .sync_with_node_status(
                &sess.order_token,
                &json!({ "status": "Payment seen", "receivedSats": 50_000, "txids": ["tx_seen"] }),
            )
            .unwrap();
        assert_eq!(confirming.state, FiatPaymentState::Confirming);
        assert_eq!(confirming.txid.as_deref(), Some("tx_seen"));

        let paid = mgr
            .sync_with_node_status(
                &sess.order_token,
                &json!({ "status": "Paid", "receivedSats": 50_000, "txids": ["tx_seen"] }),
            )
            .unwrap();
        assert_eq!(paid.state, FiatPaymentState::Paid);
    }
}
