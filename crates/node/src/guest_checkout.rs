//! Clearnet guest checkout for `ob-gateway`.
//!
//! The gateway posts a guest order here (`POST /public/guest-order`). This node
//! generates an ephemeral buyer identity, seals a pull-mode order letter to the
//! seller's mailbox key, dials the seller over Tor (or an optional loopback /
//! internal store endpoint override), and returns the seller-minted payment
//! address plus amount. Status is pulled later with the same ephemeral keys
//! (`GET /public/guest-order/{token}`).
//!
//! Non-custodial invariants:
//! - This node never holds buyer funds or generates the seller receive address/invoice.
//! - The seller's `ob-node` mints the payment target (BTC / Lightning / XMR / ZEC)
//!   via the normal `/mail` sale path for the requested rail.
//! - Status responses omit raw shipping addresses and contact PII.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use bitcoin::secp256k1::{Keypair, Secp256k1, SecretKey};
use openbazaar_protocol::{Listing, ListingKind, StoreId, VariantId};
use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use serde_json::{json, Value};
use tormail::letter::derive_secret;
use tormail::{
    open_reply, seal_order, ListingHash, Order, OrderTerms, PaymentRail, ReplyPath, SealedLetter,
    SealedReply, StoreKey, TermsLine, NO_SERVICE,
};

use crate::buyer_light::{build_pull_request, open_pull_response, BuyerSeed};
use crate::escrow_mail::{hex, unhex};
use crate::http::{json_error, public_json};
use crate::http_parse;
use crate::network::NetworkMode;
use crate::order_mail::{PULL_MAIL, STORE_MAIL};
use crate::public_http::refuse_pages;
use crate::watch::{AWAITING_PAYMENT, COMPLETED, PAID, PAYMENT_SEEN, SHIPPED};
use crate::{http::Client, Node};

const TOKEN_BYTES: usize = 32;
const MAX_SESSIONS: usize = 50_000;
const SESSION_TTL: Duration = Duration::from_secs(60 * 60 * 24 * 14);
const CREATE_WINDOW: Duration = Duration::from_secs(60 * 60);
const CREATE_PER_IP: usize = 20;
const CREATE_PER_STORE: usize = 60;
const PULL_COOLDOWN: Duration = Duration::from_secs(8);
/// Order creation may wait on a cold Tor circuit to the seller.
const MAIL_TIMEOUT: Duration = Duration::from_secs(45);
/// Status refresh must stay short so HTML/API never hang; fall back to cache.
const STATUS_PULL_TIMEOUT: Duration = Duration::from_secs(3);
const MAIL_MAX: usize = 64 * 1024;

/// Optional `storeIdHex=http://host:port` overrides (comma/space/semicolon separated).
/// Used for Railway private networking when a store onion is unreachable from the seed.
fn store_endpoint_overrides() -> HashMap<String, String> {
    let raw = std::env::var("OB_GUEST_STORE_ENDPOINTS").unwrap_or_default();
    let mut map = HashMap::new();
    for part in raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((id, url)) = part.split_once('=') else {
            continue;
        };
        let id = id.trim().to_ascii_lowercase();
        let url = url.trim().trim_end_matches('/').to_string();
        if id.len() == 64 && (url.starts_with("http://") || url.starts_with("https://")) {
            map.insert(id, url);
        }
    }
    map
}

fn guest_enabled() -> bool {
    !matches!(
        std::env::var("OB_GUEST_CHECKOUT").ok().as_deref(),
        Some("0") | Some("false") | Some("off") | Some("no")
    )
}

struct RateBucket {
    hits: Vec<Instant>,
}

impl RateBucket {
    fn allow(&mut self, limit: usize, window: Duration) -> bool {
        let now = Instant::now();
        self.hits.retain(|t| now.saturating_duration_since(*t) < window);
        if self.hits.len() >= limit {
            return false;
        }
        self.hits.push(now);
        true
    }
}

struct GuestRates {
    by_ip: HashMap<String, RateBucket>,
    by_store: HashMap<String, RateBucket>,
}

impl GuestRates {
    fn allow(&mut self, ip: &str, store: &str) -> Result<(), &'static str> {
        if !self
            .by_ip
            .entry(ip.to_string())
            .or_insert_with(|| RateBucket { hits: Vec::new() })
            .allow(CREATE_PER_IP, CREATE_WINDOW)
        {
            return Err("Too many guest orders from this network. Try again later.");
        }
        if !self
            .by_store
            .entry(store.to_string())
            .or_insert_with(|| RateBucket { hits: Vec::new() })
            .allow(CREATE_PER_STORE, CREATE_WINDOW)
        {
            return Err("This store is receiving too many guest orders right now. Try again shortly.");
        }
        Ok(())
    }
}

static RATES: std::sync::LazyLock<Mutex<GuestRates>> = std::sync::LazyLock::new(|| {
    Mutex::new(GuestRates {
        by_ip: HashMap::new(),
        by_store: HashMap::new(),
    })
});

static PULL_TIMES: std::sync::LazyLock<Mutex<HashMap<String, Instant>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone)]
struct GuestSession {
    token: String,
    created: u64,
    store_id: String,
    store_name: String,
    sale_url: String,
    listing_hash: String,
    listing_title: String,
    variant_label: String,
    quantity: u32,
    service_label: String,
    items_sats: u64,
    shipping_sats: u64,
    amount_sats: u64,
    /// On-chain BTC address when `rail == "btc"`; empty for other rails.
    address: String,
    /// `btc` | `ln` | `xmr` | `zec`
    rail: String,
    /// Normalized seller payment object (invoice / subaddress / zcash / bip21).
    payment: Value,
    network: String,
    quote: Value,
    status: String,
    received_sats: u64,
    confirmations: u64,
    fulfillment: Value,
    phrase: String,
    checkout_id: String,
    sale_id: String,
    pinned_seller: Option<String>,
}

impl GuestSession {
    fn public_json(&self) -> Value {
        let display = payment_display(&self.rail, self.amount_sats, &self.address, &self.payment);
        let mut out = json!({
            "token": self.token,
            "storeId": self.store_id,
            "storeName": self.store_name,
            "listingHash": self.listing_hash,
            "title": self.listing_title,
            "variantLabel": self.variant_label,
            "quantity": self.quantity,
            "serviceLabel": self.service_label,
            "itemsSats": self.items_sats,
            "shippingSats": self.shipping_sats,
            "amountSats": self.amount_sats,
            "address": self.address,
            "rail": self.rail,
            "railLabel": rail_label(&self.rail),
            "paymentTarget": display.target,
            "paymentTargetLabel": display.target_label,
            "amountPrimary": display.amount_primary,
            "amountSecondary": display.amount_secondary,
            "amountCopy": display.amount_copy,
            "uri": display.uri,
            "bip21": display.bip21,
            "network": self.network,
            "quote": self.quote,
            "status": self.status,
            "statusLabel": status_label(&self.status),
            "receivedSats": self.received_sats,
            "confirmations": self.confirmations,
            "fulfillment": self.fulfillment,
            "payment": self.payment,
            "created": self.created,
            // shipTo / email / note intentionally omitted
        });
        if self.rail == "ln" {
            out["invoice"] = json!(self.payment["invoice"].as_str().unwrap_or(""));
        }
        out
    }

    fn to_disk(&self) -> Value {
        json!({
            "token": self.token,
            "created": self.created,
            "storeId": self.store_id,
            "storeName": self.store_name,
            "saleUrl": self.sale_url,
            "listingHash": self.listing_hash,
            "listingTitle": self.listing_title,
            "variantLabel": self.variant_label,
            "quantity": self.quantity,
            "serviceLabel": self.service_label,
            "itemsSats": self.items_sats,
            "shippingSats": self.shipping_sats,
            "amountSats": self.amount_sats,
            "address": self.address,
            "rail": self.rail,
            "payment": self.payment,
            "network": self.network,
            "quote": self.quote,
            "status": self.status,
            "receivedSats": self.received_sats,
            "confirmations": self.confirmations,
            "fulfillment": self.fulfillment,
            "phrase": self.phrase,
            "checkoutId": self.checkout_id,
            "saleId": self.sale_id,
            "pinnedSeller": self.pinned_seller,
        })
    }

    fn from_disk(value: &Value) -> Option<Self> {
        Some(Self {
            token: value["token"].as_str()?.to_string(),
            created: value["created"].as_u64()?,
            store_id: value["storeId"].as_str()?.to_string(),
            store_name: value["storeName"].as_str()?.to_string(),
            sale_url: value["saleUrl"].as_str()?.to_string(),
            listing_hash: value["listingHash"].as_str()?.to_string(),
            listing_title: value["listingTitle"].as_str()?.to_string(),
            variant_label: value["variantLabel"].as_str().unwrap_or("").to_string(),
            quantity: value["quantity"].as_u64()? as u32,
            service_label: value["serviceLabel"].as_str().unwrap_or("").to_string(),
            items_sats: value["itemsSats"].as_u64()?,
            shipping_sats: value["shippingSats"].as_u64()?,
            amount_sats: value["amountSats"].as_u64()?,
            address: value["address"].as_str().unwrap_or("").to_string(),
            rail: value["rail"].as_str().unwrap_or("btc").to_ascii_lowercase(),
            payment: value.get("payment").cloned().unwrap_or(Value::Null),
            network: value["network"].as_str()?.to_string(),
            quote: value.get("quote").cloned().unwrap_or(Value::Null),
            status: value["status"].as_str()?.to_string(),
            received_sats: value["receivedSats"].as_u64().unwrap_or(0),
            confirmations: value["confirmations"].as_u64().unwrap_or(0),
            fulfillment: value.get("fulfillment").cloned().unwrap_or(Value::Null),
            phrase: value["phrase"].as_str()?.to_string(),
            checkout_id: value["checkoutId"].as_str()?.to_string(),
            sale_id: value["saleId"].as_str()?.to_string(),
            pinned_seller: value["pinnedSeller"].as_str().map(str::to_string),
        })
    }
}

struct PaymentDisplay {
    target: String,
    target_label: String,
    amount_primary: String,
    amount_secondary: String,
    amount_copy: String,
    uri: String,
    bip21: String,
}

fn payment_display(rail: &str, amount_sats: u64, address: &str, payment: &Value) -> PaymentDisplay {
    match rail {
        "ln" => {
            let invoice = payment["invoice"].as_str().unwrap_or("").to_string();
            let uri = payment["uri"]
                .as_str()
                .map(str::to_string)
                .filter(|u| !u.is_empty())
                .unwrap_or_else(|| {
                    if invoice.is_empty() {
                        String::new()
                    } else {
                        format!("lightning:{}", invoice.to_uppercase())
                    }
                });
            PaymentDisplay {
                target: invoice,
                target_label: "Lightning invoice".into(),
                amount_primary: format_sats_commas(amount_sats),
                amount_secondary: format!("{} BTC", format_btc_amount(amount_sats)),
                amount_copy: amount_sats.to_string(),
                uri,
                bip21: String::new(),
            }
        }
        "xmr" => {
            let sub = payment["subaddress"].as_str().unwrap_or("").to_string();
            let amount_xmr = payment["amountXmr"].as_str().unwrap_or("").to_string();
            let uri = payment["uri"].as_str().unwrap_or("").to_string();
            PaymentDisplay {
                target: sub,
                target_label: "Monero address".into(),
                amount_primary: if amount_xmr.is_empty() {
                    format_sats_commas(amount_sats)
                } else {
                    format!("{amount_xmr} XMR")
                },
                amount_secondary: format_sats_commas(amount_sats),
                amount_copy: if amount_xmr.is_empty() {
                    amount_sats.to_string()
                } else {
                    amount_xmr
                },
                uri,
                bip21: String::new(),
            }
        }
        "zec" => {
            let zaddr = payment["zcashAddress"].as_str().unwrap_or("").to_string();
            let amount_zec = payment["amountZec"].as_str().unwrap_or("").to_string();
            let uri = payment["uri"].as_str().unwrap_or("").to_string();
            PaymentDisplay {
                target: zaddr,
                target_label: "Zcash address".into(),
                amount_primary: if amount_zec.is_empty() {
                    format_sats_commas(amount_sats)
                } else {
                    format!("{amount_zec} ZEC")
                },
                amount_secondary: format_sats_commas(amount_sats),
                amount_copy: if amount_zec.is_empty() {
                    amount_sats.to_string()
                } else {
                    amount_zec
                },
                uri,
                bip21: String::new(),
            }
        }
        _ => {
            let bip21 = if address.is_empty() {
                String::new()
            } else {
                format!("bitcoin:{address}?amount={}", format_btc_amount(amount_sats))
            };
            let uri = payment["bip21"]
                .as_str()
                .filter(|u| !u.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| bip21.clone());
            PaymentDisplay {
                target: address.to_string(),
                target_label: "Payment address".into(),
                amount_primary: format!("{} BTC", format_btc_amount(amount_sats)),
                amount_secondary: format_sats_commas(amount_sats),
                amount_copy: amount_sats.to_string(),
                uri,
                bip21,
            }
        }
    }
}

fn rail_label(rail: &str) -> &'static str {
    match rail {
        "ln" => "Lightning",
        "xmr" => "Monero",
        "zec" => "Zcash",
        _ => "Bitcoin",
    }
}

fn format_sats_commas(sats: u64) -> String {
    let digits: Vec<char> = sats.to_string().chars().collect();
    let mut out = String::new();
    let len = digits.len();
    for (i, ch) in digits.into_iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{out} sats")
}

/// Normalize guest `rail` form field: `btc` (default), `ln`, `xmr`, `zec`.
fn parse_guest_rail(raw: Option<&Value>) -> Result<&'static str, String> {
    let text = raw
        .and_then(|v| v.as_str())
        .unwrap_or("btc")
        .trim()
        .to_ascii_lowercase();
    match text.as_str() {
        "" | "btc" | "bitcoin" | "onchain" | "on-chain" => Ok("btc"),
        "ln" | "lightning" => Ok("ln"),
        "xmr" | "monero" => Ok("xmr"),
        "zec" | "zcash" => Ok("zec"),
        _ => Err("Choose a payment method: Bitcoin, Lightning, Monero, or Zcash.".into()),
    }
}

fn format_btc_amount(sats: u64) -> String {
    let whole = sats / 100_000_000;
    let fraction = sats % 100_000_000;
    if fraction == 0 {
        whole.to_string()
    } else {
        let digits = format!("{fraction:08}");
        format!("{whole}.{}", digits.trim_end_matches('0'))
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        s if s == AWAITING_PAYMENT => "Waiting for payment",
        s if s == PAYMENT_SEEN => "Payment detected",
        s if s == PAID => "Confirmed / Paid",
        s if s == SHIPPED => "Fulfilled / Tracking",
        s if s == COMPLETED => "Completed",
        "Declined" => "Declined",
        _ => "Updating…",
    }
}

fn client_ip(head: &str) -> String {
    http_parse::header(head, "X-Forwarded-For")
        .or_else(|| http_parse::header(head, "X-Real-IP"))
        .map(|v| v.split(',').next().unwrap_or(v).trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

fn random_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    StdRng::from_os_rng().fill_bytes(&mut bytes);
    hex(&bytes)
}

fn random_checkout_id() -> String {
    let mut bytes = [0u8; 16];
    StdRng::from_os_rng().fill_bytes(&mut bytes);
    hex(&bytes)
}

struct GuestSealPlan {
    quantity: u32,
    variant: VariantId,
    service: u8,
    ship_to: String,
}

fn review_pubkey(seed: &BuyerSeed, checkout_id: &str, store: &[u8; 32]) -> [u8; 32] {
    let conversation = [checkout_id.as_bytes(), store.as_slice()].concat();
    let root = seed.letter_root();
    let secret = (0..8)
        .find_map(|n| SecretKey::from_slice(&derive_secret(&root, "review-key", &conversation, n)).ok())
        .expect("review key");
    Keypair::from_secret_key(&Secp256k1::new(), &secret)
        .x_only_public_key()
        .0
        .serialize()
}

fn format_ship_to(body: &Value) -> Result<String, String> {
    let ship = body.get("shipTo").ok_or("Enter a shipping address.")?;
    let name = ship["name"].as_str().unwrap_or("").trim();
    let street = ship["street"].as_str().unwrap_or("").trim();
    let street2 = ship["street2"].as_str().unwrap_or("").trim();
    let city = ship["city"].as_str().unwrap_or("").trim();
    let region = ship["region"].as_str().unwrap_or("").trim();
    let postal = ship["postalCode"].as_str().unwrap_or("").trim();
    let country = ship["country"].as_str().unwrap_or("").trim();
    for field in [name, street, city, region, postal] {
        if field.is_empty() {
            return Err("Enter the full name, street, city, region/state, and postal code.".into());
        }
        if field.len() > 200 || field.contains('\0') {
            return Err("That address field is too long.".into());
        }
    }
    if country.len() > 200 || country.contains('\0') {
        return Err("That country field is too long.".into());
    }
    if !street2.is_empty() && (street2.len() > 200 || street2.contains('\0')) {
        return Err("That address field is too long.".into());
    }
    let mut lines = vec![name.to_string(), street.to_string()];
    if !street2.is_empty() {
        lines.push(street2.to_string());
    }
    lines.push(format!("{city}, {region} {postal}"));
    if !country.is_empty() {
        lines.push(country.to_string());
    }
    let email = body["email"].as_str().unwrap_or("").trim();
    let note = body["note"].as_str().unwrap_or("").trim();
    if email.len() > 200 || note.len() > 500 {
        return Err("That contact note is too long.".into());
    }
    if !email.is_empty() {
        lines.push(format!("Email: {email}"));
    }
    if !note.is_empty() {
        lines.push(format!("Note: {note}"));
    }
    Ok(lines.join("\n"))
}

fn parse_variant(listing: &Listing, value: Option<&Value>) -> Result<(VariantId, String), String> {
    let commerce = listing.commerce.as_ref();
    let has_variants = commerce.is_some_and(|c| !c.variants.is_empty());
    match value {
        None | Some(Value::Null) if !has_variants => Ok((VariantId::NONE, String::new())),
        None | Some(Value::Null) => Err("Choose a product option.".into()),
        Some(Value::String(text)) => {
            let id = VariantId(
                unhex(text)
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .ok_or_else(|| "Choose a product option.".to_string())?,
            );
            let commerce = commerce.ok_or_else(|| "Choose a product option.".to_string())?;
            let variant = commerce
                .variants
                .get(id)
                .ok_or_else(|| "That option is not offered.".to_string())?;
            let label: Vec<String> = commerce.variants.describe(variant).into_iter().map(|(_, v)| v).collect();
            Ok((id, label.join(" / ")))
        }
        _ => Err("Choose a product option.".into()),
    }
}

fn parse_service(listing: &Listing, value: Option<&Value>) -> Result<(u8, String), String> {
    if listing.kind != ListingKind::Physical {
        return Ok((NO_SERVICE, "Digital delivery".into()));
    }
    let services = listing
        .commerce
        .as_ref()
        .map(|c| c.shipping.services.as_slice())
        .unwrap_or(&[]);
    if services.is_empty() {
        // Flat shipping on the listing itself.
        return Ok((0, "Standard shipping".into()));
    }
    match value {
        Some(Value::String(text)) if text == "pickup" => {
            if listing.commerce.as_ref().and_then(|c| c.shipping.pickup.as_ref()).is_some() {
                Ok((NO_SERVICE, "Local pickup".into()))
            } else {
                Err("Pickup is not offered for this listing.".into())
            }
        }
        Some(Value::Number(n)) => {
            let idx = n.as_u64().ok_or_else(|| "Choose a shipping option.".to_string())? as usize;
            let service = services
                .get(idx)
                .ok_or_else(|| "That shipping option is not offered.".to_string())?;
            Ok((idx as u8, service.name.clone()))
        }
        Some(Value::String(text)) => {
            let idx: usize = text
                .parse()
                .map_err(|_| "Choose a shipping option.".to_string())?;
            let service = services
                .get(idx)
                .ok_or_else(|| "That shipping option is not offered.".to_string())?;
            Ok((idx as u8, service.name.clone()))
        }
        _ => Err("Choose a shipping option.".into()),
    }
}

fn resolve_sale_url(node: &Node, store_id: &StoreId) -> Result<String, String> {
    let hex_id = store_id.to_hex();
    if let Some(url) = store_endpoint_overrides().get(&hex_id.to_ascii_lowercase()) {
        let trimmed = url.trim().trim_end_matches('/');
        // Prefer Tor/loopback validation; allow clearnet/internal HTTP for Railway overrides.
        if let Ok(base) = crate::peer_http::sale_base(trimmed) {
            return Ok(base);
        }
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return Ok(trimmed.to_string());
        }
        return Err(format!("{url} is not a valid store endpoint"));
    }
    if let Some(url) = node.replicas().url_of(store_id).map(str::to_string) {
        return Ok(url);
    }
    if let Some(url) = node.directory_sale_url(store_id) {
        return Ok(url);
    }
    let catalog = node.catalog();
    let store = catalog
        .stores
        .iter()
        .find(|s| s.id == *store_id)
        .ok_or_else(|| "That store is not in this catalog.".to_string())?;
    let onion = store
        .details
        .as_ref()
        .map(|d| d.onion.as_str())
        .unwrap_or("");
    crate::directory::sale_url(onion).ok_or_else(|| {
        "This store has no reachable sale address yet. Try again when the store onion is published."
            .into()
    })
}

impl Node {
    fn guest_dir(&self) -> PathBuf {
        self.data_dir.join(self.network.as_str()).join("guest-orders")
    }

    fn save_guest_session(&self, session: &GuestSession) -> Result<(), String> {
        let dir = self.guest_dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // Bound growth: drop oldest files when over cap.
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut files: Vec<_> = entries.filter_map(|e| e.ok()).collect();
            if files.len() >= MAX_SESSIONS {
                files.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
                let prune = (files.len() / 10).max(100);
                for old in files.into_iter().take(prune) {
                    let _ = fs::remove_file(old.path());
                }
            }
        }
        let path = dir.join(format!("{}.json", session.token));
        let body = serde_json::to_vec_pretty(&session.to_disk()).map_err(|e| e.to_string())?;
        fs::write(path, body).map_err(|e| e.to_string())
    }

    fn load_guest_session(&self, token: &str) -> Option<GuestSession> {
        if !token.chars().all(|c| c.is_ascii_hexdigit()) || token.len() != TOKEN_BYTES * 2 {
            return None;
        }
        let path = self.guest_dir().join(format!("{token}.json"));
        let bytes = fs::read(path).ok()?;
        let value: Value = serde_json::from_slice(&bytes).ok()?;
        let session = GuestSession::from_disk(&value)?;
        let age = crate::escrow_outbox::now_secs().saturating_sub(session.created);
        if age > SESSION_TTL.as_secs() {
            return None;
        }
        Some(session)
    }

    fn seal_guest_order(
        &self,
        seed: &BuyerSeed,
        checkout_id: &str,
        listing: &Listing,
        plan: GuestSealPlan,
        mailbox: &StoreKey,
        rail: &str,
    ) -> Result<SealedLetter, String> {
        let store = *listing.store_id.as_bytes();
        let keys = seed.order_keys(checkout_id, &store);
        let hash = listing.content_hash().map_err(|e| e.to_string())?;
        let mut options = BTreeMap::new();
        options.insert("settlement".into(), "direct".into());
        options.insert("replyMode".into(), "pull".into());
        if rail != "btc" {
            options.insert("rail".into(), rail.into());
        }
        let needs_terms =
            listing.commerce.is_some() || plan.variant != VariantId::NONE || plan.service != 0;
        let order = Order::new(
            ListingHash(*hash.as_bytes()),
            plan.quantity,
            options,
            plan.ship_to,
            PaymentRail::Lightning,
            ReplyPath::sealed_only(keys.reply_public, keys.drop_id),
        )
        .map_err(|e| e.to_string())?;
        let order = if needs_terms {
            let terms = OrderTerms {
                lines: vec![TermsLine {
                    listing_hash: ListingHash(*hash.as_bytes()),
                    variant_id: plan.variant.0,
                    quantity: plan.quantity,
                    offer: Vec::new(),
                }],
                service: plan.service,
                coupon: Vec::new(),
                review_key: review_pubkey(seed, checkout_id, &store),
            };
            order.with_terms(terms).map_err(|e| e.to_string())?
        } else {
            order
        };
        seal_order(&order, mailbox, &keys.sender).map_err(|e| e.to_string())
    }

    /// Create a guest order: seal → seller `/mail` → open terms → persist session.
    pub(crate) fn create_guest_order(&self, body: &Value, client_ip: &str) -> Result<Value, GuestError> {
        if !guest_enabled() {
            return Err(GuestError::Refused("Guest checkout is disabled on this node.".into()));
        }
        let store_id_hex = body["storeId"]
            .as_str()
            .ok_or_else(|| GuestError::Refused("Choose a store.".into()))?
            .to_ascii_lowercase();
        let store_bytes = crate::stores::unhex32(&store_id_hex)
            .ok_or_else(|| GuestError::Refused("That store id is not valid.".into()))?;
        let store_id = StoreId::from_bytes(store_bytes);

        {
            let mut rates = RATES.lock().unwrap_or_else(|e| e.into_inner());
            rates.allow(client_ip, &store_id_hex).map_err(|m| GuestError::Refused(m.into()))?;
        }

        let listing_hash = body["listingHash"]
            .as_str()
            .ok_or_else(|| GuestError::Refused("Choose a listing.".into()))?;
        let quantity = body["quantity"].as_u64().unwrap_or(1);
        if !(1..=99).contains(&quantity) {
            return Err(GuestError::Refused("Enter a quantity between 1 and 99.".into()));
        }
        let quantity = quantity as u32;

        let catalog = self.catalog();
        let listing = catalog
            .listings
            .iter()
            .find(|l| {
                l.store_id == store_id
                    && l.content_hash()
                        .ok()
                        .is_some_and(|h| h.to_hex().eq_ignore_ascii_case(listing_hash))
            })
            .cloned()
            .ok_or_else(|| GuestError::Refused("That listing is not in this catalog.".into()))?;
        let store = catalog
            .stores
            .iter()
            .find(|s| s.id == store_id)
            .cloned()
            .ok_or_else(|| GuestError::Refused("That store is not in this catalog.".into()))?;
        drop(catalog);

        let (variant, variant_label) = parse_variant(&listing, body.get("variant")).map_err(GuestError::Refused)?;
        let (service, service_label) = parse_service(&listing, body.get("service")).map_err(GuestError::Refused)?;
        let rail = parse_guest_rail(body.get("rail")).map_err(GuestError::Refused)?;
        self.ensure_guest_rail(&store, rail)
            .map_err(|e| GuestError::Refused(e.to_string()))?;

        let ship_to = if listing.kind == ListingKind::Physical {
            format_ship_to(body).map_err(GuestError::Refused)?
        } else {
            let note = body["note"].as_str().unwrap_or("").trim();
            let email = body["email"].as_str().unwrap_or("").trim();
            let mut text = String::new();
            if !email.is_empty() {
                text.push_str(email);
            }
            if !note.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(note);
            }
            if text.is_empty() {
                text = "Digital delivery".into();
            }
            text
        };

        let mailbox = crate::stores::mailbox_key(&store).map_err(GuestError::Failed)?;
        let sale_url = resolve_sale_url(self, &store_id).map_err(GuestError::Failed)?;

        // Estimate for early feedback; seller terms are authoritative.
        let plan = crate::checkout_terms::TermsPlan {
            variants: vec![variant],
            service,
            coupon: String::new(),
        };
        let (est_items, est_shipping, quote) = if listing.commerce.is_some() {
            self.terms_estimate(&[(&listing, quantity)], &plan)
                .map_err(|e| GuestError::Refused(e.to_string()))?
        } else {
            let (items, shipping) = self
                .remote_estimate(&[(&listing, quantity)])
                .map_err(|e| GuestError::Refused(e.to_string()))?;
            (items, shipping, Value::Null)
        };

        let network = match self.network {
            NetworkMode::Mainnet => NetworkMode::Mainnet,
            _ => NetworkMode::Testnet4,
        };
        let (phrase, seed) = BuyerSeed::generate(network).map_err(|e| GuestError::Failed(e.to_string()))?;
        let checkout_id = random_checkout_id();
        let letter = self
            .seal_guest_order(
                &seed,
                &checkout_id,
                &listing,
                GuestSealPlan {
                    quantity,
                    variant,
                    service,
                    ship_to,
                },
                &mailbox,
                rail,
            )
            .map_err(GuestError::Failed)?;

        let target = format!("{sale_url}{STORE_MAIL}");
        let answer = post_mail(&self.peers, &target, &letter.to_bytes(), MAIL_TIMEOUT).map_err(GuestError::Failed)?;
        if !(200..300).contains(&answer.status) {
            let msg = String::from_utf8_lossy(&answer.body);
            return Err(GuestError::Failed(format!(
                "The seller's node refused the order ({}). {msg}",
                answer.status
            )));
        }
        let parsed: Value = serde_json::from_slice(&answer.body)
            .map_err(|_| GuestError::Failed("The seller's node returned a bad reply.".into()))?;
        let reply_hex = parsed["reply"]
            .as_str()
            .ok_or_else(|| GuestError::Failed("The seller did not return payment terms.".into()))?;
        let reply_bytes = unhex(reply_hex).map_err(|_| GuestError::Failed("The seller's terms were malformed.".into()))?;
        let keys = seed.order_keys(&checkout_id, listing.store_id.as_bytes());
        let sealed = SealedReply::from_bytes(&reply_bytes)
            .map_err(|_| GuestError::Failed("The seller's terms were malformed.".into()))?;
        let opened = open_reply(&sealed, &keys.reply_secret)
            .map_err(|_| GuestError::Failed("The seller's terms could not be opened.".into()))?;
        let terms: Value = serde_json::from_slice(&opened.body)
            .map_err(|_| GuestError::Failed("The seller's terms could not be read.".into()))?;
        crate::buyer_light::check_pull_text(&terms).map_err(GuestError::Failed)?;
        if terms["kind"].as_str() == Some("declined") {
            let reason = terms["reason"].as_str().unwrap_or("The seller declined this order.");
            return Err(GuestError::Refused(reason.into()));
        }
        if terms["kind"].as_str() != Some("terms") {
            return Err(GuestError::Failed("The seller did not return payment terms.".into()));
        }
        let amount_sats = terms["amountSats"].as_u64().unwrap_or(est_items.saturating_add(est_shipping));
        let items_sats = terms["itemsSats"].as_u64().unwrap_or(est_items);
        let shipping_sats = terms["shippingSats"].as_u64().unwrap_or(est_shipping);
        let payment = guest_payment_from_terms(&terms, rail, amount_sats, network).map_err(GuestError::Failed)?;
        let address = payment["address"]
            .as_str()
            .or_else(|| payment["onchain"].as_str())
            .unwrap_or("")
            .to_string();
        let sale_id = hex(&keys.drop_id.0);
        let token = random_token();
        let session = GuestSession {
            token: token.clone(),
            created: crate::escrow_outbox::now_secs(),
            store_id: store_id_hex,
            store_name: store.name.clone(),
            sale_url,
            listing_hash: listing.content_hash().map(|h| h.to_hex()).unwrap_or_default(),
            listing_title: listing.title.clone(),
            variant_label,
            quantity,
            service_label,
            items_sats,
            shipping_sats,
            amount_sats,
            address,
            rail: rail.to_string(),
            payment,
            network: self.network.as_str().to_string(),
            quote: terms.get("quote").cloned().unwrap_or(quote),
            status: AWAITING_PAYMENT.to_string(),
            received_sats: 0,
            confirmations: 0,
            fulfillment: Value::Null,
            phrase,
            checkout_id,
            sale_id,
            pinned_seller: Some(hex(&opened.sender.0)),
        };
        self.save_guest_session(&session).map_err(GuestError::Failed)?;
        Ok(session.public_json())
    }

    /// Refuse rails the store does not accept, this node has switched off, or this node cannot relay.
    fn ensure_guest_rail(&self, store: &openbazaar_protocol::Store, rail: &str) -> Result<(), crate::orders::OrderError> {
        if !self.rail_on(rail) {
            let message = match rail {
                "btc" => "Bitcoin is off on this node.",
                "ln" => "Lightning is off on this node.",
                "xmr" => "Monero is off on this node.",
                "zec" => "Zcash is off on this node.",
                _ => "Choose a payment method: Bitcoin, Lightning, Monero, or Zcash.",
            };
            return Err(crate::orders::OrderError::Invalid(message));
        }
        match rail {
            "btc" => {
                let accepts = store.details.as_ref().map_or(true, |details| details.accepts_bitcoin);
                if accepts {
                    Ok(())
                } else {
                    Err(crate::orders::OrderError::Invalid("This store does not accept Bitcoin."))
                }
            }
            "ln" => self.ln_ready(&store.name),
            "xmr" => self.xmr_ready(&store.name),
            "zec" => self.zec_ready(&store.name),
            _ => Err(crate::orders::OrderError::Invalid(
                "Choose a payment method: Bitcoin, Lightning, Monero, or Zcash.",
            )),
        }
    }

    /// Return the public guest-order summary.
    ///
    /// By default this is **cache-only** (instant): payment address, amount, and
    /// last known status come from the saved session so `/checkout/<token>` never
    /// blocks on Tor. Pass `refresh = true` to attempt a short-timeout seller
    /// pull; on timeout or failure the cached session is still returned.
    pub(crate) fn guest_order_status(&self, token: &str, refresh: bool) -> Result<Value, GuestError> {
        if !guest_enabled() {
            return Err(GuestError::Refused("Guest checkout is disabled on this node.".into()));
        }
        let mut session = self
            .load_guest_session(token)
            .ok_or_else(|| GuestError::NotFound("That checkout was not found.".into()))?;

        if refresh {
            let should_pull = {
                let mut times = PULL_TIMES.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                let due = times
                    .get(&session.token)
                    .is_none_or(|last| now.saturating_duration_since(*last) >= PULL_COOLDOWN);
                if due {
                    times.insert(session.token.clone(), now);
                }
                due
            };
            if should_pull {
                if let Ok(updated) = self.pull_guest_status(&session) {
                    session = updated;
                    let _ = self.save_guest_session(&session);
                }
            }
        }
        Ok(session.public_json())
    }

    fn pull_guest_status(&self, session: &GuestSession) -> Result<GuestSession, String> {
        let store_bytes = crate::stores::unhex32(&session.store_id).ok_or("bad store id")?;
        let catalog = self.catalog();
        let store = catalog
            .stores
            .iter()
            .find(|s| s.id.as_bytes() == &store_bytes)
            .ok_or("store missing from catalog")?;
        let mailbox = crate::stores::mailbox_key(store)?;
        drop(catalog);

        let network = match session.network.as_str() {
            "mainnet" => NetworkMode::Mainnet,
            _ => NetworkMode::Testnet4,
        };
        let seed = BuyerSeed::from_phrase(&session.phrase, network).map_err(|e| e.to_string())?;
        let keys = seed.order_keys(&session.checkout_id, &store_bytes);
        let mut nonce = [0u8; 16];
        StdRng::from_os_rng().fill_bytes(&mut nonce);
        let drop: [u8; 16] = unhex(&session.sale_id)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or("bad sale id")?;
        let letter = build_pull_request(&drop, &keys.sender, &mailbox, &nonce)?;
        let target = format!("{}{PULL_MAIL}", session.sale_url);
        let answer = post_mail(&self.peers, &target, &letter.to_bytes(), STATUS_PULL_TIMEOUT)?;
        if !(200..300).contains(&answer.status) {
            return Err(format!("pull status {}", answer.status));
        }
        let parsed: Value = serde_json::from_slice(&answer.body).map_err(|e| e.to_string())?;
        let reply_hex = parsed["reply"].as_str().ok_or("no sealed status")?;
        let reply_bytes = unhex(reply_hex).map_err(|_| "bad status hex".to_string())?;
        let (seller, body) = open_pull_response(
            &reply_bytes,
            &keys.reply_secret,
            &nonce,
            session.pinned_seller.as_deref(),
        )?;

        let mut updated = session.clone();
        updated.pinned_seller = Some(seller);
        if let Some(status) = body["status"].as_str() {
            updated.status = status.to_string();
        }
        if let Some(v) = body["receivedSats"].as_u64() {
            updated.received_sats = v;
        }
        if let Some(v) = body["confirmations"].as_u64() {
            updated.confirmations = v;
        }
        if let Some(v) = body["amountSats"].as_u64() {
            updated.amount_sats = v;
        }
        // Refresh payment fields for the active rail when the seller includes them.
        if let Ok(payment) = guest_payment_from_terms(&body, &updated.rail, updated.amount_sats, network) {
            if updated.rail == "btc" {
                if let Some(addr) = payment["address"].as_str().or_else(|| payment["onchain"].as_str()) {
                    updated.address = addr.to_string();
                }
            }
            updated.payment = payment;
        } else if updated.rail == "btc" {
            if let Some(addr) = body["address"].as_str().filter(|a| !a.is_empty()) {
                updated.address = addr.to_string();
            }
        }
        if !body["fulfillment"].is_null() {
            updated.fulfillment = body["fulfillment"].clone();
        } else if !body["tracking"].is_null() {
            updated.fulfillment = body["tracking"].clone();
        }
        Ok(updated)
    }
}

/// Build a normalized payment object from seller terms for the requested rail.
fn guest_payment_from_terms(
    terms: &Value,
    rail: &str,
    amount_sats: u64,
    network: NetworkMode,
) -> Result<Value, String> {
    match rail {
        "ln" => crate::lightning::payment_from_terms(terms, network),
        "xmr" => crate::xmr::payment_from_terms(terms, network.monero()),
        "zec" => crate::zec::payment_from_terms(terms, network.zcash()),
        _ => {
            let address = terms["address"]
                .as_str()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| "The seller did not provide a Bitcoin address.".to_string())?;
            let parsed = crate::network::address_for(address, network)
                .map_err(|_| "The seller's payment address is not valid here.".to_string())?;
            let amount = terms["amountSats"].as_u64().unwrap_or(amount_sats);
            Ok(json!({
                "rail": "btc",
                "network": network.as_str(),
                "onchain": parsed.to_string(),
                "address": parsed.to_string(),
                "amountSats": amount,
                "bip21": crate::network::bip21(&parsed, bitcoin::Amount::from_sat(amount)),
                "uri": crate::network::bip21(&parsed, bitcoin::Amount::from_sat(amount)),
                "watched": ["onchain"],
            }))
        }
    }
}

fn post_mail(
    peers: &crate::peer_http::PeerLink,
    url: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<crate::peer_http::Answer, String> {
    // Loopback and onions go through peer_http (Tor-aware, no redirects).
    // Clearnet/internal overrides (Railway private HTTP) use ureq.
    if crate::peer_http::sale_base(url.trim_end_matches(STORE_MAIL).trim_end_matches(PULL_MAIL).trim_end_matches('/')).is_ok()
        || url.contains(".onion")
    {
        return crate::peer_http::call(
            peers,
            "POST",
            url,
            Some(body),
            Some("application/octet-stream"),
            timeout,
            MAIL_MAX,
        );
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3).min(timeout))
        .timeout_read(timeout)
        .build();
    match agent
        .post(url)
        .set("Content-Type", "application/octet-stream")
        .send_bytes(body)
    {
        Ok(resp) => {
            let status = resp.status();
            let mut bytes = Vec::new();
            resp.into_reader()
                .take(MAIL_MAX as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            if bytes.len() > MAIL_MAX {
                return Err("the peer's answer is too large".into());
            }
            Ok(crate::peer_http::Answer { status, body: bytes })
        }
        Err(ureq::Error::Status(status, resp)) => {
            let mut bytes = Vec::new();
            let _ = resp.into_reader().take(MAIL_MAX as u64).read_to_end(&mut bytes);
            Ok(crate::peer_http::Answer { status, body: bytes })
        }
        Err(err) => Err(err.to_string()),
    }
}

use std::io::Read;

#[derive(Debug)]
pub(crate) enum GuestError {
    Refused(String),
    NotFound(String),
    Failed(String),
}

impl GuestError {
    fn status(&self) -> &'static str {
        match self {
            Self::Refused(_) => "400 Bad Request",
            Self::NotFound(_) => "404 Not Found",
            Self::Failed(_) => "503 Service Unavailable",
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Refused(m) | Self::NotFound(m) | Self::Failed(m) => m,
        }
    }
}

/// HTTP entry for guest checkout routes.
pub(crate) fn response(
    node: &Node,
    _client: &Client,
    head: &str,
    method: &str,
    path: &str,
    body: &[u8],
    _origin: Option<&str>,
) -> Option<Vec<u8>> {
    if path == "/public/guest-order" && method == "POST" {
        if let Some(blocked) = refuse_pages(head) {
            return Some(blocked);
        }
        let value: Value = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return Some(json_error("400 Bad Request", "The order could not be read.", None)),
        };
        let ip = client_ip(head);
        return Some(match node.create_guest_order(&value, &ip) {
            Ok(session) => public_json("200 OK", &session),
            Err(err) => public_json(err.status(), &json!({ "error": err.message() })),
        });
    }
    if let Some(token) = path.strip_prefix("/public/guest-order/") {
        if method == "GET" && !token.is_empty() && !token.contains('/') {
            if let Some(blocked) = refuse_pages(head) {
                return Some(blocked);
            }
            // Default: cache-only (instant). `?refresh=1` tries a short seller pull.
            let refresh = request_wants_refresh(head);
            return Some(match node.guest_order_status(token, refresh) {
                Ok(session) => public_json("200 OK", &session),
                Err(err) => public_json(err.status(), &json!({ "error": err.message() })),
            });
        }
    }
    None
}

/// `?refresh=1` on the request target (path is already query-stripped by the parser).
fn request_wants_refresh(head: &str) -> bool {
    let line = head.lines().next().unwrap_or("");
    let target = line.split_whitespace().nth(1).unwrap_or("");
    let Some((_, query)) = target.split_once('?') else {
        return false;
    };
    query.split('&').any(|p| matches!(p, "refresh=1" | "refresh=true"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{request, ship_to, MockChain, Peer};
    use crate::seller_store_tests::open_store;
    use crate::EscrowConfig;

    #[test]
    fn parse_guest_rail_aliases() {
        assert_eq!(parse_guest_rail(None).unwrap(), "btc");
        assert_eq!(parse_guest_rail(Some(&json!("bitcoin"))).unwrap(), "btc");
        assert_eq!(parse_guest_rail(Some(&json!("Lightning"))).unwrap(), "ln");
        assert_eq!(parse_guest_rail(Some(&json!("xmr"))).unwrap(), "xmr");
        assert_eq!(parse_guest_rail(Some(&json!("zcash"))).unwrap(), "zec");
        assert!(parse_guest_rail(Some(&json!("doge"))).is_err());
    }

    #[test]
    fn payment_display_builds_native_wallet_uris() {
        let addr = "bc1psss48gatk3tde733z88hv74yu7tuum9sc6muskgq6lp2fa6dahmszp7z5v";
        let btc = payment_display("btc", 130_473, addr, &json!({}));
        assert!(btc.uri.starts_with("bitcoin:"), "{}", btc.uri);
        assert!(btc.uri.contains(addr));
        assert!(btc.uri.contains("amount="));
        assert_eq!(btc.bip21, btc.uri);
        assert_eq!(btc.amount_primary, "0.00130473 BTC");
        assert_eq!(btc.amount_secondary, "130,473 sats");

        let ln = payment_display(
            "ln",
            50_000,
            "",
            &json!({
                "invoice": "lnbc1testinvoice",
                "uri": "lightning:LNBC1TESTINVOICE"
            }),
        );
        assert_eq!(ln.uri, "lightning:LNBC1TESTINVOICE");
        assert_eq!(ln.target, "lnbc1testinvoice");
        assert!(ln.amount_primary.contains("50,000"));

        let xmr = payment_display(
            "xmr",
            100_000,
            "",
            &json!({
                "subaddress": "83abcXmrSubaddressExample",
                "amountXmr": "0.012345678901",
                "uri": "monero:83abcXmrSubaddressExample?tx_amount=0.012345678901"
            }),
        );
        assert!(xmr.uri.starts_with("monero:"));
        assert!(xmr.amount_primary.contains("XMR"));

        let zec = payment_display(
            "zec",
            100_000,
            "",
            &json!({
                "zcashAddress": "u1zcashexample",
                "amountZec": "0.25",
                "uri": "zcash:u1zcashexample?amount=0.25"
            }),
        );
        assert!(zec.uri.starts_with("zcash:"));
        assert!(zec.amount_primary.contains("ZEC"));
    }

    #[test]
    fn guest_order_refuses_unsupported_rail() {
        let chain = MockChain::new();
        let seller = Peer::spawn_with(&chain, 1, |url| EscrowConfig {
            mailbox_url: Some(url),
            ..EscrowConfig::default()
        });
        let listing = open_store(&seller.node);
        let listing_hash = listing["hash"].as_str().unwrap().to_string();
        let store_id = seller.node.own_record().unwrap().id.to_hex();

        let relay = Peer::spawn_with(&chain, 1, |_| EscrowConfig::default());
        let (status, _) = request(
            &relay.node,
            "POST",
            "/follows",
            &json!({ "url": seller.url }).to_string(),
        );
        assert!(status.contains("200"), "{status}");
        std::env::set_var(
            "OB_GUEST_STORE_ENDPOINTS",
            format!("{store_id}={}", seller.url.trim_end_matches('/')),
        );

        let body = json!({
            "storeId": store_id,
            "listingHash": listing_hash,
            "quantity": 1,
            "rail": "xmr",
            "shipTo": ship_to(),
        });
        let raw = format!(
            "POST /public/guest-order HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: 203.0.113.55\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.to_string().len(),
            body
        );
        let response = String::from_utf8_lossy(&crate::http::dispatch(&relay.node, raw.as_bytes())).to_string();
        assert!(
            response.contains("400") || response.contains("does not accept Monero"),
            "{response}"
        );
        std::env::remove_var("OB_GUEST_STORE_ENDPOINTS");
    }

    #[test]
    fn guest_order_refuses_bitcoin_when_the_node_or_store_declines_it() {
        let chain = MockChain::new();
        let dir = crate::harness::TempDir::new();
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(
            dir.0.join("coins.json"),
            r#"{"bitcoin":false,"lightning":false,"monero":true,"zcash":false}"#,
        )
        .unwrap();
        let node = crate::harness::open_node(&dir.0, crate::network::NetworkMode::Testnet4, &chain, 1, EscrowConfig::default());
        let listing = open_store(&node);
        let body = json!({
            "storeId": node.own_record().unwrap().id.to_hex(),
            "listingHash": listing["hash"].as_str().unwrap(),
            "quantity": 1,
            "rail": "btc",
            "shipTo": ship_to(),
        });
        let raw = format!(
            "POST /public/guest-order HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: 203.0.113.56\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.to_string().len(),
            body
        );
        let response = String::from_utf8_lossy(&crate::http::dispatch(&node, raw.as_bytes())).to_string();
        assert!(response.contains("Bitcoin is off"), "{response}");
    }

    #[test]
    fn format_ship_to_includes_optional_email() {
        let body = json!({
            "shipTo": {
                "name": "Ada",
                "street": "1 Main",
                "city": "Portland",
                "region": "OR",
                "postalCode": "97202",
                "country": "US"
            },
            "email": "ada@example.com",
            "note": "Leave at door"
        });
        let text = format_ship_to(&body).unwrap();
        assert!(text.contains("Ada"));
        assert!(text.contains("Email: ada@example.com"));
        assert!(text.contains("Note: Leave at door"));
    }

    #[test]
    fn rate_bucket_limits() {
        let mut bucket = RateBucket { hits: Vec::new() };
        for _ in 0..CREATE_PER_IP {
            assert!(bucket.allow(CREATE_PER_IP, CREATE_WINDOW));
        }
        assert!(!bucket.allow(CREATE_PER_IP, CREATE_WINDOW));
    }

    #[test]
    fn guest_checkout_creates_sale_with_payment_address() {
        let chain = MockChain::new();
        let seller = Peer::spawn_with(&chain, 1, |url| EscrowConfig {
            mailbox_url: Some(url),
            ..EscrowConfig::default()
        });
        let listing = open_store(&seller.node);
        let listing_hash = listing["hash"].as_str().unwrap().to_string();
        let store_id = seller.node.own_record().unwrap().id.to_hex();

        let relay = Peer::spawn_with(&chain, 1, |_| EscrowConfig::default());
        let (status, follows) = request(
            &relay.node,
            "POST",
            "/follows",
            &json!({ "url": seller.url }).to_string(),
        );
        assert!(status.contains("200"), "{status} {follows}");

        // Point guest routing at the seller's loopback URL.
        std::env::set_var(
            "OB_GUEST_STORE_ENDPOINTS",
            format!("{store_id}={}", seller.url.trim_end_matches('/')),
        );

        let body = json!({
            "storeId": store_id,
            "listingHash": listing_hash,
            "quantity": 1,
            "shipTo": ship_to(),
            "email": "buyer@example.com",
        });
        let raw = format!(
            "POST /public/guest-order HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: 203.0.113.10\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.to_string().len(),
            body
        );
        let response = String::from_utf8_lossy(&crate::http::dispatch(&relay.node, raw.as_bytes())).to_string();
        let (head, resp_body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("200"), "{head} {resp_body}");
        let placed: Value = serde_json::from_str(resp_body).unwrap();
        let address = placed["address"].as_str().unwrap();
        assert!(address.starts_with("tb1"), "{address}");
        assert!(placed["amountSats"].as_u64().unwrap() > 0);
        assert_eq!(placed["rail"], "btc");
        assert_eq!(placed["railLabel"], "Bitcoin");
        let uri = placed["uri"].as_str().unwrap();
        assert!(uri.starts_with("bitcoin:"), "{uri}");
        assert!(uri.contains(address), "{uri}");
        assert_eq!(placed["bip21"], uri);
        assert!(placed["amountPrimary"].as_str().unwrap().contains("BTC"));
        assert!(placed["amountSecondary"].as_str().unwrap().contains("sats"));
        let token = placed["token"].as_str().unwrap();
        assert_eq!(token.len(), 64);
        assert!(placed.get("shipTo").is_none());

        let (_, sales) = request(&seller.node, "GET", "/sales", "");
        assert_eq!(sales["sales"].as_array().unwrap().len(), 1);
        assert!(sales["sales"][0]["shipTo"].as_str().unwrap().contains("Ada Brooks"));
        assert_eq!(sales["sales"][0]["address"], address);

        let status_raw = format!("GET /public/guest-order/{token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let status_resp = String::from_utf8_lossy(&crate::http::dispatch(&relay.node, status_raw.as_bytes())).to_string();
        let (st_head, st_body) = status_resp.split_once("\r\n\r\n").unwrap();
        assert!(st_head.contains("200"), "{st_head} {st_body}");
        let status_json: Value = serde_json::from_str(st_body).unwrap();
        assert_eq!(status_json["status"], AWAITING_PAYMENT);
        assert!(status_json.get("shipTo").is_none());
        assert!(status_json.get("email").is_none());

        // Unknown token → 404
        let missing = format!("GET /public/guest-order/{} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n", "ab".repeat(32));
        let missing_resp = String::from_utf8_lossy(&crate::http::dispatch(&relay.node, missing.as_bytes())).to_string();
        assert!(missing_resp.contains("404"), "{missing_resp}");

        std::env::remove_var("OB_GUEST_STORE_ENDPOINTS");
    }

    #[test]
    fn guest_status_token_must_be_hex() {
        let chain = MockChain::new();
        let relay = Peer::spawn_with(&chain, 1, |_| EscrowConfig::default());
        let raw = "GET /public/guest-order/not-a-token! HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let response = String::from_utf8_lossy(&crate::http::dispatch(&relay.node, raw.as_bytes())).to_string();
        assert!(response.contains("404"), "{response}");
    }

    #[test]
    fn guest_status_returns_cached_immediately_when_seller_unreachable() {
        use std::time::Instant;

        let chain = MockChain::new();
        let seller = Peer::spawn_with(&chain, 1, |url| EscrowConfig {
            mailbox_url: Some(url),
            ..EscrowConfig::default()
        });
        let listing = open_store(&seller.node);
        let listing_hash = listing["hash"].as_str().unwrap().to_string();
        let store_id = seller.node.own_record().unwrap().id.to_hex();

        let relay = Peer::spawn_with(&chain, 1, |_| EscrowConfig::default());
        let (status, _) = request(
            &relay.node,
            "POST",
            "/follows",
            &json!({ "url": seller.url }).to_string(),
        );
        assert!(status.contains("200"), "{status}");

        std::env::set_var(
            "OB_GUEST_STORE_ENDPOINTS",
            format!("{store_id}={}", seller.url.trim_end_matches('/')),
        );

        let body = json!({
            "storeId": store_id,
            "listingHash": listing_hash,
            "quantity": 1,
            "shipTo": ship_to(),
        });
        let raw = format!(
            "POST /public/guest-order HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Forwarded-For: 198.51.100.9\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.to_string().len(),
            body
        );
        let response = String::from_utf8_lossy(&crate::http::dispatch(&relay.node, raw.as_bytes())).to_string();
        let (head, resp_body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("200"), "{head} {resp_body}");
        let placed: Value = serde_json::from_str(resp_body).unwrap();
        let token = placed["token"].as_str().unwrap().to_string();
        let address = placed["address"].as_str().unwrap().to_string();
        let amount = placed["amountSats"].as_u64().unwrap();

        // Point the saved session at an unreachable host so a synchronous Tor/HTTP
        // pull would hang for the full status timeout.
        let mut session = relay.node.load_guest_session(&token).expect("session");
        session.sale_url = "http://127.0.0.1:9".into();
        relay.node.save_guest_session(&session).unwrap();

        // Cache-only GET (default) must return immediately with payment details.
        let started = Instant::now();
        let status_raw = format!("GET /public/guest-order/{token} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let status_resp = String::from_utf8_lossy(&crate::http::dispatch(&relay.node, status_raw.as_bytes())).to_string();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(1),
            "cache-only status took {elapsed:?}, expected <1s"
        );
        let (st_head, st_body) = status_resp.split_once("\r\n\r\n").unwrap();
        assert!(st_head.contains("200"), "{st_head} {st_body}");
        let status_json: Value = serde_json::from_str(st_body).unwrap();
        assert_eq!(status_json["address"], address);
        assert_eq!(status_json["amountSats"], amount);
        assert_eq!(status_json["status"], AWAITING_PAYMENT);

        // Even with ?refresh=1, a dead seller must fall back to cache within the
        // short status timeout (not hang for the 45s order-mail timeout).
        let started = Instant::now();
        let refresh_raw = format!(
            "GET /public/guest-order/{token}?refresh=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
        let refresh_resp =
            String::from_utf8_lossy(&crate::http::dispatch(&relay.node, refresh_raw.as_bytes())).to_string();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(8),
            "refresh status took {elapsed:?}, expected short timeout fallback"
        );
        let (rh, rb) = refresh_resp.split_once("\r\n\r\n").unwrap();
        assert!(rh.contains("200"), "{rh} {rb}");
        let refreshed: Value = serde_json::from_str(rb).unwrap();
        assert_eq!(refreshed["address"], address);
        assert_eq!(refreshed["amountSats"], amount);

        std::env::remove_var("OB_GUEST_STORE_ENDPOINTS");
    }
}
