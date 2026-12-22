//! `openbazaar://` deep links for stores and listings.

/// A parsed OpenBazaar deep link targeting a store or listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeepLink {
    Store { store_id: String },
    Listing { store_id: String, listing: String },
}

/// Build `openbazaar://store/<store-id>`.
pub fn deep_link_store(store_id: &str) -> String {
    format!("openbazaar://store/{}", store_id.trim().to_ascii_lowercase())
}

/// Build `openbazaar://store/<store-id>/listing/<slug-or-id>`.
pub fn deep_link_listing(store_id: &str, listing: &str) -> String {
    format!(
        "openbazaar://store/{}/listing/{}",
        store_id.trim().to_ascii_lowercase(),
        listing.trim()
    )
}

/// Parse `openbazaar://store/...` (and `openbazaar:store/...`) deep links.
/// Pairing links (`openbazaar://pair?...`) return `None`.
pub fn parse_deep_link(text: &str) -> Option<DeepLink> {
    let trimmed = text.trim();
    let rest = trimmed
        .strip_prefix("openbazaar://")
        .or_else(|| trimmed.strip_prefix("OPENBAZAAR://"))
        .or_else(|| trimmed.strip_prefix("openbazaar:"))
        .or_else(|| trimmed.strip_prefix("OPENBAZAAR:"))?;
    let rest = rest.trim_start_matches('/');
    let mut segments: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    if segments.first()?.eq_ignore_ascii_case("store") {
        segments.remove(0);
    } else {
        return None;
    }
    let store_id = segments.first()?.to_ascii_lowercase();
    if !is_store_id(&store_id) {
        return None;
    }
    if segments.len() == 1 {
        return Some(DeepLink::Store { store_id });
    }
    if segments.len() >= 3 && segments[1].eq_ignore_ascii_case("listing") {
        let listing = segments[2].to_string();
        if listing.is_empty() || listing.len() > 160 {
            return None;
        }
        return Some(DeepLink::Listing { store_id, listing });
    }
    None
}

fn is_store_id(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_store_and_listing_links() {
        let id = "ab".repeat(32);
        assert_eq!(
            parse_deep_link(&deep_link_store(&id)),
            Some(DeepLink::Store { store_id: id.clone() })
        );
        let link = deep_link_listing(&id, "wool-socks-00112233445566778899aabbccddeeff");
        assert_eq!(
            parse_deep_link(&link),
            Some(DeepLink::Listing {
                store_id: id.clone(),
                listing: "wool-socks-00112233445566778899aabbccddeeff".into(),
            })
        );
        assert!(parse_deep_link("openbazaar://pair?v=2&s=abc").is_none());
        assert!(parse_deep_link(&format!("openbazaar://store/{}", "zz".repeat(32))).is_none());
    }
}
