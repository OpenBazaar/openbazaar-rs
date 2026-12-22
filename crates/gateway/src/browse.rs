//! Marketplace homepage query parsing and listing/store filters.

use crate::catalog::{VerifiedListing, VerifiedStore};
use crate::slug::listing_slug;

/// Which marketplace pane the homepage shows.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HomeView {
    #[default]
    Products,
    Stores,
}

/// Parsed `GET /` query parameters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct HomeQuery {
    pub q: String,
    pub category: String,
    pub view: HomeView,
}

impl HomeQuery {
    /// Parse `q`, `category`, and `view` from a raw query string (no leading `?`).
    pub fn parse(raw: &str) -> Self {
        let mut q = String::new();
        let mut category = String::new();
        let mut view = HomeView::Products;
        for pair in raw.split('&') {
            let mut parts = pair.splitn(2, '=');
            let key = parts.next().unwrap_or("");
            let value = percent_decode(parts.next().unwrap_or(""));
            match key {
                "q" | "search" => q = value,
                "category" | "cat" => category = value,
                "view" => {
                    view = if value.eq_ignore_ascii_case("stores") {
                        HomeView::Stores
                    } else {
                        HomeView::Products
                    };
                }
                _ => {}
            }
        }
        Self { q, category, view }
    }

    pub fn is_empty_filter(&self) -> bool {
        self.q.trim().is_empty() && self.category.trim().is_empty()
    }
}

/// One listing card on the homepage grid.
#[derive(Clone, Debug)]
pub struct HomeListingCard {
    pub store_id: String,
    pub store_name: String,
    pub slug: String,
    pub title: String,
    pub category: String,
    pub price_sats: u64,
    pub image: Option<[u8; 32]>,
    pub listing: openbazaar_protocol::Listing,
}

/// Flat listing cards from verified stores, optionally filtered.
pub fn listing_cards(stores: &[VerifiedStore], query: &HomeQuery) -> Vec<HomeListingCard> {
    let needle = query.q.trim().to_ascii_lowercase();
    let category = query.category.trim().to_ascii_lowercase();
    let mut cards = Vec::new();
    for store in stores {
        let store_id = store.store_id_hex();
        for entry in &store.listings {
            if !category.is_empty() && !entry.listing.category.eq_ignore_ascii_case(&category) {
                continue;
            }
            if !needle.is_empty() && !listing_matches_query(entry, store, &needle) {
                continue;
            }
            let image = entry
                .listing
                .details
                .as_ref()
                .and_then(|d| d.images.first().copied());
            cards.push(HomeListingCard {
                store_id: store_id.clone(),
                store_name: store.store.name.clone(),
                slug: listing_slug(&entry.listing, &entry.hash),
                title: entry.listing.title.clone(),
                category: entry.listing.category.clone(),
                price_sats: entry.listing.price_sats,
                image,
                listing: entry.listing.clone(),
            });
        }
    }
    cards.sort_by(|a, b| a.title.to_ascii_lowercase().cmp(&b.title.to_ascii_lowercase()));
    cards
}

/// Stores that match the search box (name, tagline, about, or a matching listing).
pub fn filtered_stores(stores: &[VerifiedStore], query: &HomeQuery) -> Vec<VerifiedStore> {
    let needle = query.q.trim().to_ascii_lowercase();
    if needle.is_empty() {
        let mut all = stores.to_vec();
        all.sort_by(|a, b| a.store.name.to_ascii_lowercase().cmp(&b.store.name.to_ascii_lowercase()));
        return all;
    }
    let mut out: Vec<VerifiedStore> = stores
        .iter()
        .filter(|store| store_matches_query(store, &needle))
        .cloned()
        .collect();
    out.sort_by(|a, b| a.store.name.to_ascii_lowercase().cmp(&b.store.name.to_ascii_lowercase()));
    out
}

/// Distinct non-empty categories across all listings, sorted.
pub fn categories(stores: &[VerifiedStore]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for store in stores {
        for entry in &store.listings {
            let cat = entry.listing.category.trim();
            if !cat.is_empty() {
                set.insert(cat.to_string());
            }
        }
    }
    set.into_iter().collect()
}

fn listing_matches_query(entry: &VerifiedListing, store: &VerifiedStore, needle: &str) -> bool {
    contains_ci(&entry.listing.title, needle)
        || contains_ci(&entry.listing.category, needle)
        || contains_ci(&entry.listing.description, needle)
        || contains_ci(&entry.listing.seller, needle)
        || contains_ci(&store.store.name, needle)
}

fn store_matches_query(store: &VerifiedStore, needle: &str) -> bool {
    if contains_ci(&store.store.name, needle) || contains_ci(&store.store.region, needle) {
        return true;
    }
    if let Some(details) = &store.store.details {
        if contains_ci(&details.profile.tagline, needle) || contains_ci(&details.profile.about, needle) {
            return true;
        }
    }
    store.listings.iter().any(|entry| listing_matches_query(entry, store, needle))
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_ascii_lowercase().contains(needle)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = hex_nibble(bytes[i + 1]);
                let lo = hex_nibble(bytes[i + 2]);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{VerifiedListing, VerifiedStore};
    use openbazaar_protocol::fixture_catalog;

    fn fixture_stores() -> Vec<VerifiedStore> {
        let catalog = fixture_catalog();
        catalog
            .stores
            .iter()
            .map(|store| {
                let listings = catalog
                    .listings
                    .iter()
                    .filter(|l| l.store_id == store.id)
                    .map(|l| VerifiedListing {
                        listing: l.clone(),
                        hash: *l.content_hash().unwrap().as_bytes(),
                    })
                    .collect();
                VerifiedStore {
                    store: store.clone(),
                    listings,
                }
            })
            .collect()
    }

    #[test]
    fn parses_home_query() {
        let q = HomeQuery::parse("q=wool%20socks&category=Clothing&view=stores");
        assert_eq!(q.q, "wool socks");
        assert_eq!(q.category, "Clothing");
        assert_eq!(q.view, HomeView::Stores);
    }

    #[test]
    fn rejects_script_injection_as_literal_text() {
        let q = HomeQuery::parse("q=%3Cscript%3Ealert(1)%3C%2Fscript%3E");
        assert_eq!(q.q, "<script>alert(1)</script>");
    }

    #[test]
    fn filters_listings_by_search_and_category() {
        let stores = fixture_stores();
        let cards = listing_cards(
            &stores,
            &HomeQuery {
                q: "socks".into(),
                category: "Clothing".into(),
                view: HomeView::Products,
            },
        );
        assert!(!cards.is_empty());
        assert!(cards.iter().all(|c| c.category.eq_ignore_ascii_case("Clothing")));
        assert!(cards.iter().any(|c| c.title.to_ascii_lowercase().contains("socks")));
    }

    #[test]
    fn categories_are_sorted_unique() {
        let cats = categories(&fixture_stores());
        assert!(!cats.is_empty());
        let mut sorted = cats.clone();
        sorted.sort();
        assert_eq!(cats, sorted);
    }
}
