//! Guest web checkout: proxy to `ob-node` `/public/guest-order`, rate limits,
//! payment-URI QR SVG, and listing commerce JSON for the guest checkout UI.
//!
//! The gateway never generates payment addresses or holds funds. It forwards
//! the buyer's order to the configured upstream node, which seals a pull-mode
//! letter to the seller and returns the seller-minted address / invoice / URI.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use openbazaar_protocol::{Listing, ListingKind, Store};
use qrcode::render::svg;
use qrcode::QrCode;
use serde_json::{json, Value};

use crate::catalog::CatalogCache;
use crate::verify::to_hex;

const CREATE_WINDOW: Duration = Duration::from_secs(60 * 60);
const CREATE_PER_IP: usize = 15;
const CREATE_PER_STORE: usize = 40;
/// Headroom over the seller's invoice budget (~20s) plus Tor mail round-trip
/// so the gateway does not cut off a late but successful Lightning mint.
const GUEST_ORDER_READ_TIMEOUT: Duration = Duration::from_secs(90);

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

struct GatewayRates {
    by_ip: HashMap<String, RateBucket>,
    by_store: HashMap<String, RateBucket>,
}

static RATES: std::sync::LazyLock<Mutex<GatewayRates>> = std::sync::LazyLock::new(|| {
    Mutex::new(GatewayRates {
        by_ip: HashMap::new(),
        by_store: HashMap::new(),
    })
});

/// Enforce per-IP and per-store guest order creation limits.
pub fn allow_create(ip: &str, store_id: &str) -> Result<(), &'static str> {
    let mut rates = RATES.lock().unwrap_or_else(|e| e.into_inner());
    if !rates
        .by_ip
        .entry(ip.to_string())
        .or_insert_with(|| RateBucket { hits: Vec::new() })
        .allow(CREATE_PER_IP, CREATE_WINDOW)
    {
        return Err("Too many checkout attempts from this network. Try again later.");
    }
    if !rates
        .by_store
        .entry(store_id.to_ascii_lowercase())
        .or_insert_with(|| RateBucket { hits: Vec::new() })
        .allow(CREATE_PER_STORE, CREATE_WINDOW)
    {
        return Err("This store is receiving too many guest orders right now. Try again shortly.");
    }
    Ok(())
}

/// Payment URI QR as inline SVG (`bitcoin:`, `lightning:`, `monero:`, `zcash:`).
pub fn payment_qr_svg(uri: &str) -> String {
    if uri.is_empty() {
        return String::new();
    }
    match QrCode::new(uri.as_bytes()) {
        Ok(code) => code
            .render::<svg::Color>()
            .min_dimensions(200, 200)
            .dark_color(svg::Color("#0B0F17"))
            .light_color(svg::Color("#FFFFFF"))
            .build(),
        Err(_) => String::new(),
    }
}

/// Backward-compatible alias.
pub fn bip21_qr_svg(uri: &str) -> String {
    payment_qr_svg(uri)
}

/// Coins the backing node still uses. Missing catalog fields keep every coin on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeCoins {
    pub bitcoin: bool,
    pub lightning: bool,
    pub monero: bool,
    pub zcash: bool,
}

impl Default for NodeCoins {
    fn default() -> Self {
        Self { bitcoin: true, lightning: true, monero: true, zcash: true }
    }
}

impl NodeCoins {
    pub fn from_json(value: &Value) -> Self {
        let flag = |key: &str| value.get(key).and_then(Value::as_bool).unwrap_or(true);
        let bitcoin = flag("bitcoin");
        Self {
            bitcoin,
            lightning: bitcoin && flag("lightning"),
            monero: flag("monero"),
            zcash: flag("zcash"),
        }
    }
}

/// Rails the verified store accepts, intersected with the node's coin switches.
/// Bitcoin is on unless the signed record declines it. Card / Apple Pay follow Bitcoin.
pub fn store_payment_rails_for(store: &Store, coins: NodeCoins) -> Value {
    let details = store.details.as_ref();
    let bitcoin = coins.bitcoin && details.map(|d| d.accepts_bitcoin).unwrap_or(true);
    json!({
        "btc": bitcoin,
        "ln": coins.bitcoin && coins.lightning && details.map(|d| d.accepts_lightning).unwrap_or(false),
        "xmr": coins.monero && details.map(|d| d.accepts_xmr).unwrap_or(false),
        "zec": coins.zcash && details.map(|d| d.accepts_zec).unwrap_or(false),
    })
}

/// Validate guest `rail` against store acceptance flags and the node's coins.
pub fn validate_payment_rail_for(store: &Store, rail: &str, coins: NodeCoins) -> Result<(), String> {
    let rail = rail.trim().to_ascii_lowercase();
    let rails = store_payment_rails_for(store, coins);
    match rail.as_str() {
        // "fiat" / "card" create a normal Bitcoin order; the checkout page then
        // surfaces non-custodial card / Apple Pay / bank on-ramp providers.
        "" | "btc" | "bitcoin" | "onchain" | "on-chain" | "fiat" | "card" => {
            if rails["btc"].as_bool() == Some(true) {
                Ok(())
            } else {
                Err("This checkout does not offer Bitcoin.".into())
            }
        }
        "ln" | "lightning" => {
            if rails["ln"].as_bool() == Some(true) {
                Ok(())
            } else {
                Err("This store does not accept Lightning.".into())
            }
        }
        "xmr" | "monero" => {
            if rails["xmr"].as_bool() == Some(true) {
                Ok(())
            } else {
                Err("This store does not accept Monero.".into())
            }
        }
        "zec" | "zcash" => {
            if rails["zec"].as_bool() == Some(true) {
                Ok(())
            } else {
                Err("This store does not accept Zcash.".into())
            }
        }
        _ => Err("Choose a payment method: Bitcoin, Lightning, Monero, Zcash, or Card / Apple Pay.".into()),
    }
}

/// First rail this checkout can offer, or `None` when none remain.
pub fn default_payment_rail(store: &Store, coins: NodeCoins) -> Option<&'static str> {
    let rails = store_payment_rails_for(store, coins);
    if rails["btc"].as_bool() == Some(true) {
        Some("btc")
    } else if rails["ln"].as_bool() == Some(true) {
        Some("ln")
    } else if rails["xmr"].as_bool() == Some(true) {
        Some("xmr")
    } else if rails["zec"].as_bool() == Some(true) {
        Some("zec")
    } else {
        None
    }
}

/// Commerce / shipping / variant payload for the listing page (and JSON API).
pub fn listing_commerce_json(listing: &Listing) -> Value {
    let mut out = json!({
        "kind": listing.kind.as_str(),
        "priceSats": listing.price_sats,
        "shippingSats": listing.shipping_sats,
        "freeOverSats": listing.free_over_sats,
        "stock": listing.stock,
        "axes": [],
        "variants": [],
        "services": [],
        "pickup": Value::Null,
        "fiat": Value::Null,
    });
    if let Some(details) = &listing.details {
        if let Some(fiat) = &details.price {
            out["fiat"] = json!({
                "amount": fiat.amount,
                "currency": fiat.currency,
                "scale": openbazaar_protocol::FiatPrice::scale(&fiat.currency),
            });
        }
    }
    let Some(commerce) = &listing.commerce else {
        return out;
    };
    let axes: Vec<Value> = commerce
        .variants
        .axes
        .iter()
        .map(|axis| json!({ "name": axis.name, "values": axis.values }))
        .collect();
    let variants: Vec<Value> = commerce
        .variants
        .variants
        .iter()
        .map(|v| {
            let label: Vec<String> = commerce.variants.describe(v).into_iter().map(|(_, val)| val).collect();
            let price = if v.price == 0 { listing.price_sats } else { v.price };
            json!({
                "id": to_hex(&v.id.0),
                "choice": v.choice,
                "label": label.join(" / "),
                "priceSats": price,
                "stock": v.stock,
                "sku": v.sku,
            })
        })
        .collect();
    let services: Vec<Value> = commerce
        .shipping
        .services
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "index": i,
                "name": s.name,
                "price": s.price,
                "extraItem": s.extra_item,
                "daysMin": s.days_min,
                "daysMax": s.days_max,
                "regions": s.regions.iter().map(|c| c.as_str().to_string()).collect::<Vec<_>>(),
            })
        })
        .collect();
    out["axes"] = Value::Array(axes);
    out["variants"] = Value::Array(variants);
    out["services"] = Value::Array(services);
    out["pickup"] = json!(commerce.shipping.pickup);
    out["freeOver"] = json!(commerce.shipping.free_over);
    out["handlingDays"] = json!(commerce.shipping.handling_days);
    out
}

/// Listing commerce JSON plus store payment rails for the Buy form.
pub fn listing_checkout_json_for(store: &Store, listing: &Listing, coins: NodeCoins) -> Value {
    let mut out = listing_commerce_json(listing);
    out["paymentRails"] = store_payment_rails_for(store, coins);
    out
}

/// POST guest order to the upstream node; returns (http_status_line_fragment, json).
pub fn create_guest_order(cache: &CatalogCache, body: &Value, client_ip: &str) -> (u16, Value) {
    let store_id = body["storeId"].as_str().unwrap_or("");
    if let Err(msg) = allow_create(client_ip, store_id) {
        return (429, json!({ "error": msg }));
    }
    // Ensure the listing is still in the verified cache before forwarding.
    let Some(store) = cache.store(store_id) else {
        return (404, json!({ "error": "Store not found or failed verification." }));
    };
    let rail = body["rail"].as_str().unwrap_or("btc");
    if let Err(msg) = validate_payment_rail_for(&store.store, rail, cache.coins()) {
        return (400, json!({ "error": msg }));
    }
    let url = format!(
        "{}/public/guest-order",
        cache.config().node_url.trim_end_matches('/')
    );
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(GUEST_ORDER_READ_TIMEOUT)
        .build();
    let payload = body.to_string();
    match agent
        .post(&url)
        .set("Content-Type", "application/json")
        .set("X-Forwarded-For", client_ip)
        .send_string(&payload)
    {
        Ok(resp) => {
            let status = resp.status();
            let value: Value = resp.into_json().unwrap_or_else(|_| json!({ "error": "Bad upstream reply." }));
            (status, value)
        }
        Err(ureq::Error::Status(status, resp)) => {
            let value: Value = resp.into_json().unwrap_or_else(|_| json!({ "error": "Checkout failed." }));
            (status, value)
        }
        Err(err) => (503, json!({ "error": format!("Upstream node unreachable: {err}") })),
    }
}

/// GET guest order status from the upstream node.
///
/// `refresh = false` (HTML page): cache-only, must stay fast.
/// `refresh = true` (API poll): asks the node for a short seller pull; node
/// still falls back to cache if the seller is slow.
pub fn guest_order_status(cache: &CatalogCache, token: &str, refresh: bool) -> (u16, Value) {
    if !token.chars().all(|c| c.is_ascii_hexdigit()) || token.len() != 64 {
        return (404, json!({ "error": "That checkout was not found." }));
    }
    let mut url = format!(
        "{}/public/guest-order/{token}",
        cache.config().node_url.trim_end_matches('/')
    );
    if refresh {
        url.push_str("?refresh=1");
    }
    // HTML must never wait on Tor. Refresh polls allow a short window only.
    let read_secs = if refresh { 8 } else { 5 };
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(read_secs))
        .build();
    match agent.get(&url).call() {
        Ok(resp) => {
            let status = resp.status();
            let mut value: Value = resp.into_json().unwrap_or_else(|_| json!({ "error": "Bad upstream reply." }));
            if status == 200 {
                fill_missing_fiat_quote(cache, &mut value);
            }
            (status, value)
        }
        Err(ureq::Error::Status(status, resp)) => {
            let value: Value = resp.into_json().unwrap_or_else(|_| json!({ "error": "Status unavailable." }));
            (status, value)
        }
        Err(err) => (503, json!({ "error": format!("Upstream node unreachable: {err}") })),
    }
}

/// Simple fiat listings do not send terms to the seller, so their guest orders
/// have no fiat quote. Recover it from the exact signed listing that was ordered.
/// If that version is gone, leave the order to use its exact cryptocurrency amount.
pub(crate) fn fill_missing_fiat_quote(cache: &CatalogCache, status: &mut Value) {
    if !status["quote"].is_null() {
        return;
    }
    let (Some(store_id), Some(hash), Some(quantity)) = (
        status["storeId"].as_str(),
        status["listingHash"].as_str(),
        status["quantity"].as_u64().filter(|q| (1..=99).contains(q)),
    ) else {
        return;
    };
    let Some(store) = cache.store(store_id) else { return };
    let Some(entry) = store.listings.iter().find(|e| to_hex(&e.hash).eq_ignore_ascii_case(hash)) else {
        return;
    };
    let listing = &entry.listing;
    if listing.commerce.is_some() {
        return;
    }
    let Some(price) = listing.details.as_ref().and_then(|d| d.price.as_ref()) else {
        return;
    };
    let Some(items) = price.amount.checked_mul(quantity) else { return };
    let shipping = if listing.kind == ListingKind::Physical && status["shippingSats"].as_u64() != Some(0) {
        price.shipping
    } else {
        0
    };
    let Some(total) = items.checked_add(shipping) else { return };
    status["quote"] = json!({
        "currency": price.currency,
        "items": items,
        "shipping": shipping,
        "total": total,
    });
}

/// Validate variant / shipping selections against a verified listing before POST.
pub fn validate_checkout_selection(listing: &Listing, body: &Value) -> Result<(), String> {
    let qty = body["quantity"].as_u64().unwrap_or(1);
    if !(1..=99).contains(&qty) {
        return Err("Enter a quantity between 1 and 99.".into());
    }
    if let Some(commerce) = &listing.commerce {
        if !commerce.variants.is_empty() {
            let id = body["variant"].as_str().ok_or("Choose a product option.")?;
            let bytes = crate::verify::from_hex(id).ok_or("Choose a product option.")?;
            if bytes.len() != 8 {
                return Err("Choose a product option.".into());
            }
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&bytes);
            let vid = openbazaar_protocol::VariantId(arr);
            let variant = commerce
                .variants
                .get(vid)
                .ok_or("That option is not offered.")?;
            if variant.stock == 0 {
                return Err("That option is out of stock.".into());
            }
        }
        if listing.kind == ListingKind::Physical && !commerce.shipping.services.is_empty() {
            match &body["service"] {
                Value::String(s) if s == "pickup" => {
                    if commerce.shipping.pickup.is_none() {
                        return Err("Pickup is not offered.".into());
                    }
                }
                Value::Number(n) => {
                    let idx = n.as_u64().ok_or("Choose a shipping option.")? as usize;
                    if idx >= commerce.shipping.services.len() {
                        return Err("That shipping option is not offered.".into());
                    }
                }
                Value::String(s) => {
                    let idx: usize = s.parse().map_err(|_| "Choose a shipping option.")?;
                    if idx >= commerce.shipping.services.len() {
                        return Err("That shipping option is not offered.".into());
                    }
                }
                _ => return Err("Choose a shipping option.".into()),
            }
        }
    }
    if listing.kind == ListingKind::Physical {
        let ship = body.get("shipTo").ok_or("Enter a shipping address.")?;
        for key in ["name", "street", "city", "region", "postalCode"] {
            if ship[key].as_str().unwrap_or("").trim().is_empty() {
                return Err("Enter the full name, street, city, region/state, and postal code.".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::fixture_catalog;

    #[test]
    fn qr_svg_contains_path() {
        for uri in [
            "bitcoin:tb1qtest?amount=0.0001",
            "lightning:LNBC1TEST",
            "monero:83abc?tx_amount=1.0",
            "zcash:u1abc?amount=0.25",
        ] {
            let svg = payment_qr_svg(uri);
            assert!(svg.contains("<svg"), "{uri}");
            assert!(svg.contains("<path") || svg.contains("<rect"), "{uri}");
        }
    }

    #[test]
    fn store_rails_default_to_bitcoin_only() {
        let catalog = fixture_catalog();
        let store = &catalog.stores[0];
        let rails = store_payment_rails_for(store, NodeCoins::default());
        assert_eq!(rails["btc"], true);
        // Fixture stores may or may not enable alt rails; keys must exist.
        assert!(rails.get("ln").is_some());
        assert!(rails.get("xmr").is_some());
        assert!(rails.get("zec").is_some());
        assert!(validate_payment_rail_for(store, "btc", NodeCoins::default()).is_ok());
        assert!(validate_payment_rail_for(store, "fiat", NodeCoins::default()).is_ok());
        assert!(validate_payment_rail_for(store, "card", NodeCoins::default()).is_ok());
    }

    #[test]
    fn store_rails_follow_the_signed_bitcoin_flag_and_the_node_coins() {
        let catalog = fixture_catalog();
        let mut store = catalog.stores[0].clone();
        if let Some(details) = store.details.as_mut() {
            details.accepts_bitcoin = false;
            details.accepts_xmr = true;
        }
        let rails = store_payment_rails_for(&store, NodeCoins::default());
        assert_eq!(rails["btc"], false);
        assert!(validate_payment_rail_for(&store, "btc", NodeCoins::default()).is_err());
        assert!(validate_payment_rail_for(&store, "fiat", NodeCoins::default()).is_err());
        assert!(validate_payment_rail_for(&store, "card", NodeCoins::default()).is_err());
        assert!(validate_payment_rail_for(&store, "xmr", NodeCoins::default()).is_ok());

        let monero_only = NodeCoins { bitcoin: false, lightning: false, monero: true, zcash: false };
        let hidden = store_payment_rails_for(&catalog.stores[0], monero_only);
        assert_eq!(hidden["btc"], false);
        assert_eq!(hidden["ln"], false);
        assert!(validate_payment_rail_for(&catalog.stores[0], "btc", monero_only).is_err());
        assert!(validate_payment_rail_for(&catalog.stores[0], "fiat", monero_only).is_err());
    }

    #[test]
    fn commerce_json_for_fixture_listing() {
        let catalog = fixture_catalog();
        let listing = &catalog.listings[0];
        let json = listing_commerce_json(listing);
        assert_eq!(json["priceSats"], listing.price_sats);
        assert!(json["variants"].as_array().unwrap().is_empty() || listing.commerce.is_some());
    }

    #[test]
    fn validate_requires_address_for_physical() {
        let catalog = fixture_catalog();
        let listing = catalog
            .listings
            .iter()
            .find(|l| l.kind == ListingKind::Physical)
            .unwrap();
        let bad = json!({ "quantity": 1, "shipTo": { "name": "Ada" } });
        assert!(validate_checkout_selection(listing, &bad).is_err());
        let good = json!({
            "quantity": 1,
            "shipTo": {
                "name": "Ada Brooks",
                "street": "14 Larch Lane",
                "city": "Portland",
                "region": "Oregon",
                "postalCode": "97202",
                "country": "US"
            }
        });
        assert!(validate_checkout_selection(listing, &good).is_ok());
    }

    #[test]
    fn rate_limit_trips() {
        let ip = format!("test-ip-{}", Instant::now().elapsed().as_nanos());
        for _ in 0..CREATE_PER_IP {
            assert!(allow_create(&ip, "store-a").is_ok());
        }
        assert!(allow_create(&ip, "store-a").is_err());
    }
}
