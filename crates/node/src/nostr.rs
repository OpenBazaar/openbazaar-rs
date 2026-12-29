//! Opt-in Nostr NIP-99 (`kind: 30402`) listing events.
//!
//! Events are signed with the store's BIP-340 Schnorr key (same x-only pubkey
//! as the OpenBazaar store id). Relays are user-configured; publishing is off
//! until the seller enables it.

use std::time::{SystemTime, UNIX_EPOCH};

use bitcoin::hashes::{sha256, Hash};
use bitcoin::secp256k1::schnorr;
use bitcoin::secp256k1::{Keypair, Message, Secp256k1, SecretKey, XOnlyPublicKey};
use openbazaar_protocol::Listing;
use serde_json::{json, Value};

/// NIP-99 classified listing (parameterized replaceable).
pub const KIND_LISTING: u32 = 30402;
/// NIP-09 event deletion.
pub const KIND_DELETION: u32 = 5;

const DEFAULT_GATEWAY: &str = "https://shop.openbazaar.org";

/// A signed Nostr event ready to publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub id: [u8; 32],
    pub pubkey: [u8; 32],
    pub created_at: u64,
    pub kind: u32,
    pub tags: Vec<Vec<String>>,
    pub content: String,
    pub sig: [u8; 64],
}

impl Event {
    pub fn to_json(&self) -> Value {
        json!({
            "id": hex(&self.id),
            "pubkey": hex(&self.pubkey),
            "created_at": self.created_at,
            "kind": self.kind,
            "tags": self.tags,
            "content": self.content,
            "sig": hex(&self.sig),
        })
    }

    pub fn from_json(value: &Value) -> Option<Self> {
        let id = parse_hex32(value.get("id")?.as_str()?)?;
        let pubkey = parse_hex32(value.get("pubkey")?.as_str()?)?;
        let created_at = value.get("created_at")?.as_u64()?;
        let kind = value.get("kind")?.as_u64()? as u32;
        let content = value.get("content")?.as_str()?.to_string();
        let sig = parse_hex64(value.get("sig")?.as_str()?)?;
        let tags = value
            .get("tags")?
            .as_array()?
            .iter()
            .map(|tag| {
                tag.as_array()?
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self { id, pubkey, created_at, kind, tags, content, sig })
    }

    pub fn verify(&self) -> Result<(), String> {
        let expected = event_id(&self.pubkey, self.created_at, self.kind, &self.tags, &self.content);
        if expected != self.id {
            return Err("event id does not match contents".into());
        }
        let secp = Secp256k1::verification_only();
        let pubkey = XOnlyPublicKey::from_slice(&self.pubkey).map_err(|_| "bad pubkey")?;
        let signature = schnorr::Signature::from_slice(&self.sig).map_err(|_| "bad signature")?;
        let message = Message::from_digest(self.id);
        secp.verify_schnorr(&signature, &message, &pubkey).map_err(|_| "bad signature".into())
    }
}

/// Build and sign a NIP-99 listing event from a verified OpenBazaar listing.
pub fn listing_event(
    listing: &Listing,
    secret: &SecretKey,
    gateway_origin: &str,
    created_at: Option<u64>,
) -> Result<Event, String> {
    let pubkey = xonly(secret);
    if pubkey != *listing.store_id.as_bytes() {
        return Err("secret does not match listing store id".into());
    }
    let d_tag = listing_d_tag(listing)?;
    let store_id = hex(listing.store_id.as_bytes());
    let slug = d_tag.clone();
    let gateway = gateway_origin.trim_end_matches('/');
    let clearnet = format!("{gateway}/store/{store_id}/listing/{slug}");
    let deep = format!("openbazaar://store/{store_id}/listing/{slug}");

    let mut tags = vec![
        vec!["d".into(), d_tag],
        vec!["title".into(), listing.title.clone()],
        vec!["summary".into(), summary(&listing.description, 280)],
        vec!["price".into(), price_amount(listing), price_currency(listing)],
        vec!["t".into(), sanitize_tag(&listing.category)],
        vec!["status".into(), if listing.stock > 0 { "active".into() } else { "sold".into() }],
        vec!["r".into(), clearnet.clone()],
        vec!["r".into(), deep.clone()],
        vec!["published_at".into(), listed_on_unix(listing.listed_on).to_string()],
    ];
    if !listing.ship_from.is_empty() {
        tags.push(vec!["location".into(), listing.ship_from.clone()]);
    }
    if let Some(details) = &listing.details {
        for image in &details.images {
            tags.push(vec![
                "image".into(),
                format!("{gateway}/media/{}", hex(image)),
            ]);
        }
    }

    let content = format!(
        "{}\n\nBuy in OpenBazaar: {deep}\nClearnet: {clearnet}",
        listing.description.trim()
    );
    let created_at = created_at.unwrap_or_else(now);
    sign_event(secret, created_at, KIND_LISTING, tags, content)
}

/// NIP-09 deletion for a previously published listing event.
pub fn deletion_event(secret: &SecretKey, event_id: &[u8; 32], d_tag: &str, reason: &str) -> Result<Event, String> {
    let pubkey = xonly(secret);
    let tags = vec![
        vec!["e".into(), hex(event_id)],
        vec!["a".into(), format!("{KIND_LISTING}:{}:{d_tag}", hex(&pubkey))],
        vec!["k".into(), KIND_LISTING.to_string()],
    ];
    sign_event(secret, now(), KIND_DELETION, tags, reason.to_string())
}

fn sign_event(secret: &SecretKey, created_at: u64, kind: u32, tags: Vec<Vec<String>>, content: String) -> Result<Event, String> {
    let pubkey = xonly(secret);
    let id = event_id(&pubkey, created_at, kind, &tags, &content);
    let secp = Secp256k1::signing_only();
    let keypair = Keypair::from_secret_key(&secp, secret);
    let message = Message::from_digest(id);
    let sig = secp.sign_schnorr_no_aux_rand(&message, &keypair).serialize();
    Ok(Event { id, pubkey, created_at, kind, tags, content, sig })
}

/// NIP-01 event id: sha256 of the serialized `[0, pubkey, created_at, kind, tags, content]` array.
pub fn event_id(pubkey: &[u8; 32], created_at: u64, kind: u32, tags: &[Vec<String>], content: &str) -> [u8; 32] {
    let tags_json = Value::Array(
        tags.iter()
            .map(|tag| Value::Array(tag.iter().map(|s| Value::String(s.clone())).collect()))
            .collect(),
    );
    let payload = json!([0, hex(pubkey), created_at, kind, tags_json, content]);
    // serde_json compact encoding matches Nostr's required serialization.
    let bytes = serde_json::to_vec(&payload).expect("event id json");
    sha256::Hash::hash(&bytes).to_byte_array()
}

fn listing_d_tag(listing: &Listing) -> Result<String, String> {
    if let Some(id) = listing.id() {
        return Ok(id.to_hex());
    }
    Ok(hex(listing.content_hash().map_err(|e| e.to_string())?.as_bytes()))
}

fn price_amount(listing: &Listing) -> String {
    if let Some(details) = &listing.details {
        if let Some(fiat) = &details.price {
            let scale = openbazaar_protocol::FiatPrice::scale(&fiat.currency);
            if scale == 1 {
                return fiat.amount.to_string();
            }
            return format!("{}.{:02}", fiat.amount / scale, fiat.amount % scale);
        }
    }
    listing.price_sats.to_string()
}

fn price_currency(listing: &Listing) -> String {
    if let Some(details) = &listing.details {
        if let Some(fiat) = &details.price {
            return fiat.currency.clone();
        }
    }
    "sat".into()
}

fn sanitize_tag(category: &str) -> String {
    let mut out = String::new();
    for ch in category.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "openbazaar".into()
    } else {
        out
    }
}

fn summary(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let short: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    format!("{short}…")
}

fn listed_on_unix(yyyymmdd: u32) -> u64 {
    let y = (yyyymmdd / 10_000) as i32;
    let m = ((yyyymmdd / 100) % 100) as u32;
    let d = (yyyymmdd % 100) as u32;
    if y < 1970 || m == 0 || m > 12 || d == 0 || d > 31 {
        return now();
    }
    // Approximate noon UTC on that calendar day.
    let days = days_from_civil(y, m, d);
    (days * 86400 + 12 * 3600) as u64
}

fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let m = m as i32;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = ((153 * mp + 2) / 5 + d as i32 - 1) as u32;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era as i64) * 146097 + doe as i64 - 719468
}

fn xonly(secret: &SecretKey) -> [u8; 32] {
    let secp = Secp256k1::new();
    Keypair::from_secret_key(&secp, secret).x_only_public_key().0.serialize()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn parse_hex32(text: &str) -> Option<[u8; 32]> {
    let bytes = parse_hex(text)?;
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn parse_hex64(text: &str) -> Option<[u8; 64]> {
    let bytes = parse_hex(text)?;
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 64];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn parse_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn default_gateway_origin() -> &'static str {
    DEFAULT_GATEWAY
}

/// Sensible default public relays for NIP-99 publishing.
pub fn default_relays() -> Vec<String> {
    vec![
        "wss://relay.damus.io".into(),
        "wss://nos.lol".into(),
        "wss://relay.primal.net".into(),
        "wss://nostr.wine".into(),
    ]
}

/// Encode an npub (NIP-19) from an x-only pubkey.
pub fn npub_encode(pubkey: &[u8; 32]) -> String {
    bech32_encode("npub", pubkey)
}

fn bech32_encode(hrp: &str, data: &[u8]) -> String {
    // Minimal Bech32 (BIP-173) encoder for npub.
    let mut five = Vec::with_capacity((data.len() * 8).div_ceil(5));
    let mut acc = 0u32;
    let mut bits = 0u32;
    for &b in data {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            five.push(((acc >> bits) & 31) as u8);
        }
    }
    if bits > 0 {
        five.push(((acc << (5 - bits)) & 31) as u8);
    }
    let mut values = five;
    let checksum = bech32_polymod(
        &hrp_expand(hrp)
            .into_iter()
            .chain(values.iter().copied())
            .chain(std::iter::repeat(0u8).take(6))
            .collect::<Vec<_>>(),
    ) ^ 1;
    for i in 0..6 {
        values.push(((checksum >> (5 * (5 - i))) & 31) as u8);
    }
    const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";
    let mut out = String::from(hrp);
    out.push('1');
    for v in values {
        out.push(CHARSET[v as usize] as char);
    }
    out
}

fn hrp_expand(hrp: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(hrp.len() * 2 + 1);
    for b in hrp.bytes() {
        out.push(b >> 5);
    }
    out.push(0);
    for b in hrp.bytes() {
        out.push(b & 31);
    }
    out
}

fn bech32_polymod(values: &[u8]) -> u32 {
    const GEN: [u32; 5] = [0x3b6a_57b2, 0x2650_8e6d, 0x1ea1_19fa, 0x3d42_33f7, 0x2a14_62b3];
    let mut chk = 1u32;
    for &v in values {
        let b = chk >> 25;
        chk = ((chk & 0x1ffffff) << 5) ^ u32::from(v);
        for (i, gen) in GEN.iter().enumerate() {
            if ((b >> i) & 1) != 0 {
                chk ^= gen;
            }
        }
    }
    chk
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::{fixture_catalog, fixture_store_keys};

    #[test]
    fn nip99_sign_and_verify() {
        let catalog = fixture_catalog();
        let listing = catalog.listings.first().expect("listing");
        let secret = fixture_store_keys(&listing.seller).unwrap().store;
        let event = listing_event(listing, &secret, DEFAULT_GATEWAY, Some(1_700_000_000)).unwrap();
        assert_eq!(event.kind, KIND_LISTING);
        assert_eq!(event.pubkey, *listing.store_id.as_bytes());
        event.verify().unwrap();
        assert!(event.tags.iter().any(|t| t.first().map(String::as_str) == Some("title") && t.get(1) == Some(&listing.title)));
        assert!(event.tags.iter().any(|t| t.first().map(String::as_str) == Some("price")));
        assert!(event.tags.iter().any(|t| t.first().map(String::as_str) == Some("d")));
        assert!(event.content.contains("openbazaar://store/"));
        assert!(event.content.contains("https://shop.openbazaar.org/store/"));

        let mut bad = event.clone();
        bad.content.push('x');
        assert!(bad.verify().is_err());
    }

    #[test]
    fn deletion_event_verifies() {
        let catalog = fixture_catalog();
        let listing = &catalog.listings[0];
        let secret = fixture_store_keys(&listing.seller).unwrap().store;
        let published = listing_event(listing, &secret, DEFAULT_GATEWAY, Some(1_700_000_000)).unwrap();
        let d = published.tags.iter().find(|t| t.first().map(String::as_str) == Some("d")).unwrap()[1].clone();
        let del = deletion_event(&secret, &published.id, &d, "retracted").unwrap();
        assert_eq!(del.kind, KIND_DELETION);
        del.verify().unwrap();
    }

    #[test]
    fn npub_round_format() {
        let pk = [0x79u8; 32];
        let npub = npub_encode(&pk);
        assert!(npub.starts_with("npub1"));
        assert!(npub.len() > 60);
    }
}
