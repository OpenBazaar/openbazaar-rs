//! Stable shareable listing identifiers: hex id and title-based slug.

use openbazaar_protocol::Listing;

use crate::catalog::VerifiedListing;

/// URL-safe slug from a listing title, falling back to its stable id or content hash.
pub fn listing_slug(listing: &Listing, content_hash: &[u8; 32]) -> String {
    let from_title = slugify(&listing.title);
    if let Some(id) = listing.id() {
        let id_hex = id.to_hex();
        if from_title.is_empty() {
            return id_hex;
        }
        return format!("{from_title}-{id_hex}");
    }
    let hash_hex = crate::verify::to_hex(content_hash);
    if from_title.is_empty() {
        hash_hex
    } else {
        format!("{from_title}-{}", &hash_hex[..12.min(hash_hex.len())])
    }
}

/// Whether `needle` (path segment) names this listing by id, slug, or content hash.
pub fn listing_matches(entry: &VerifiedListing, needle: &str) -> bool {
    let needle = needle.trim().trim_matches('/').to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    let hash_hex = crate::verify::to_hex(&entry.hash);
    if needle == hash_hex {
        return true;
    }
    if let Some(id) = entry.listing.id() {
        let id_hex = id.to_hex();
        if needle == id_hex || needle.ends_with(&format!("-{id_hex}")) {
            return true;
        }
    }
    listing_slug(&entry.listing, &entry.hash) == needle
}

fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.len() > 64 {
        out.truncate(64);
        while out.ends_with('-') {
            out.pop();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::fixture_catalog;

    #[test]
    fn slug_and_match_round_trip() {
        let catalog = fixture_catalog();
        let listing = catalog.listings.first().expect("fixture listing");
        let hash = *listing.content_hash().unwrap().as_bytes();
        let entry = VerifiedListing { listing: listing.clone(), hash };
        let slug = listing_slug(&entry.listing, &hash);
        assert!(listing_matches(&entry, &slug));
        if let Some(id) = listing.id() {
            assert!(listing_matches(&entry, &id.to_hex()));
        }
        assert!(listing_matches(&entry, &crate::verify::to_hex(&hash)));
        assert!(!listing_matches(&entry, "not-a-listing"));
    }
}
