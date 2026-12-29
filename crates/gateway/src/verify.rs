//! Decode and verify signed OpenBazaar store / listing / catalog-index records.

use std::collections::HashSet;

use openbazaar_protocol::{CatalogIndex, Listing, Store};
use serde_json::Value;

use crate::catalog::{VerifiedListing, VerifiedStore};

/// Lowercase hex encode.
pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Decode lowercase or uppercase hex into bytes.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 || text.is_empty() {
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

/// Verify one store hex + listing hex array (+ optional catalog index).
/// Listings that fail verification or are absent from a valid index are dropped.
pub fn verify_store_payload(store_hex: &str, listing_hexes: &[String], catalog_index_hex: Option<&str>) -> Option<VerifiedStore> {
    let store_bytes = from_hex(store_hex)?;
    let store = Store::decode(&store_bytes).ok()?;
    store.verify().ok()?;

    let mut allowed: Option<HashSet<[u8; 32]>> = None;
    if let Some(index_hex) = catalog_index_hex {
        if let Some(index_bytes) = from_hex(index_hex) {
            if let Ok(index) = CatalogIndex::decode(&index_bytes) {
                if index.verify().is_ok() && index.store_id == *store.id.as_bytes() {
                    let digest = store.record_digest().ok()?;
                    if index.record_digest == digest {
                        allowed = Some(index.listings.iter().copied().collect());
                    }
                }
            }
        }
    }

    let mut listings = Vec::new();
    for hex in listing_hexes {
        let Some(bytes) = from_hex(hex) else { continue };
        let Ok(listing) = Listing::decode(&bytes) else { continue };
        if listing.verify().is_err() {
            continue;
        }
        if listing.store_id != store.id {
            continue;
        }
        let Ok(hash) = listing.content_hash() else { continue };
        if let Some(set) = &allowed {
            if !set.contains(hash.as_bytes()) {
                continue;
            }
        }
        listings.push(VerifiedListing { listing, hash: *hash.as_bytes() });
    }

    Some(VerifiedStore { store, listings })
}

fn store_blocked(id: &str) -> bool {
    let Ok(list) = std::env::var("OB_BLOCK_STORES") else {
        return false;
    };
    list.split(|c: char| c == ',' || c.is_whitespace())
        .any(|item| item.trim().eq_ignore_ascii_case(id))
}

/// Verify a `/public/catalog` JSON body into verified stores.
pub fn verify_catalog_payload(body: &Value) -> Vec<VerifiedStore> {
    let Some(entries) = body.get("stores").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        let Some(store_hex) = entry.get("store").and_then(|v| v.as_str()) else { continue };
        let listing_hexes: Vec<String> = entry
            .get("listings")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let index = entry.get("catalogIndex").and_then(|v| v.as_str());
        if let Some(verified) = verify_store_payload(store_hex, &listing_hexes, index) {
            if verified.listings.is_empty() || store_blocked(&verified.store_id_hex()) {
                continue;
            }
            out.push(verified);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::fixture_catalog;

    #[test]
    fn verifies_fixture_store_and_rejects_tamper() {
        let catalog = fixture_catalog();
        let store = &catalog.stores[0];
        let store_hex = to_hex(&store.encode().unwrap());
        let listings: Vec<String> = catalog
            .listings
            .iter()
            .filter(|l| l.store_id == store.id)
            .map(|l| to_hex(&l.encode().unwrap()))
            .collect();
        let verified = verify_store_payload(&store_hex, &listings, None).expect("verified");
        assert_eq!(verified.store.name, store.name);
        assert!(!verified.listings.is_empty());

        let mut bad = store_hex.clone();
        // Flip a nibble in the signature region (last 64 bytes = 128 hex chars).
        let bytes = bad.pop().unwrap();
        bad.push(if bytes == '0' { '1' } else { '0' });
        assert!(verify_store_payload(&bad, &listings, None).is_none());
    }

    #[test]
    fn catalog_index_filters_unlisted() {
        let catalog = fixture_catalog();
        let store = &catalog.stores[0];
        let store_listings: Vec<_> = catalog.listings.iter().filter(|l| l.store_id == store.id).collect();
        assert!(store_listings.len() >= 2);
        let kept = store_listings[0];
        let dropped = store_listings[1];
        let index = openbazaar_protocol::CatalogIndex::sign(
            1,
            20260101,
            store.record_digest().unwrap(),
            vec![*kept.content_hash().unwrap().as_bytes()],
            &openbazaar_protocol::fixture_store_keys(&store.name).unwrap().store,
        )
        .unwrap();
        let verified = verify_store_payload(
            &to_hex(&store.encode().unwrap()),
            &[to_hex(&kept.encode().unwrap()), to_hex(&dropped.encode().unwrap())],
            Some(&to_hex(&index.encode().unwrap())),
        )
        .unwrap();
        assert_eq!(verified.listings.len(), 1);
        assert_eq!(verified.listings[0].hash, *kept.content_hash().unwrap().as_bytes());
    }

    #[test]
    fn catalog_hides_empty_stores() {
        let catalog = fixture_catalog();
        let store = &catalog.stores[0];
        let store_hex = to_hex(&store.encode().unwrap());
        let listings: Vec<String> = catalog
            .listings
            .iter()
            .filter(|listing| listing.store_id == store.id)
            .map(|listing| to_hex(&listing.encode().unwrap()))
            .collect();
        let body = serde_json::json!({
            "stores": [
                { "store": store_hex, "listings": listings },
                { "store": store_hex, "listings": [] }
            ]
        });
        let shown = verify_catalog_payload(&body);
        assert_eq!(shown.len(), 1);
        assert!(!shown[0].listings.is_empty());
    }
}
