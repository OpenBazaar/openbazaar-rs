//! Operator-selected featured stores for the gateway marketplace.

use crate::catalog::VerifiedStore;

/// Split a list the same way as \`OB_BLOCK_STORES\`: commas, spaces, or newlines.
fn entries(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| c == ',' || c.is_whitespace())
}

/// Normalized 64-character store ids, in the operator's order, without duplicates.
pub(crate) fn parse_featured(text: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for item in entries(text) {
        if item.len() == 64 && item.bytes().all(|b| b.is_ascii_hexdigit()) {
            let id = item.to_ascii_lowercase();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FeaturedStores {
    ids: Vec<String>,
    blocked: Vec<String>,
}

impl FeaturedStores {
    pub(crate) fn parse(featured: &str, blocked: &str) -> Self {
        Self {
            ids: parse_featured(featured),
            blocked: entries(blocked)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_ascii_lowercase())
                .collect(),
        }
    }

    pub(crate) fn from_env() -> Self {
        Self::parse(
            &std::env::var("OB_FEATURED_STORES").unwrap_or_default(),
            &std::env::var("OB_BLOCK_STORES").unwrap_or_default(),
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Position of a store among the configured ids. Callers pass only stores
    /// from the gateway's public catalog, which the node has already filtered
    /// to exclude hidden stores and stores whose discovery lease expired.
    pub(crate) fn order(&self, store: &VerifiedStore) -> Option<usize> {
        if store.listings.is_empty() {
            return None;
        }
        let id = store.store_id_hex().to_ascii_lowercase();
        if self.blocked.contains(&id) {
            return None;
        }
        self.ids.iter().position(|candidate| candidate == &id)
    }

    /// Featured stores that are present in \`visible\`, in operator order.
    pub(crate) fn select<'a>(&self, visible: &'a [VerifiedStore]) -> Vec<&'a VerifiedStore> {
        let mut selected: Vec<(usize, &VerifiedStore)> = visible
            .iter()
            .filter_map(|store| self.order(store).map(|order| (order, store)))
            .collect();
        selected.sort_by_key(|(order, _)| *order);
        selected.dedup_by_key(|(order, _)| *order);
        selected.into_iter().map(|(_, store)| store).collect()
    }

    /// Put featured stores first, keeping the order of every other store.
    pub(crate) fn sort(&self, stores: &mut [VerifiedStore]) {
        stores.sort_by_key(|store| self.order(store).unwrap_or(usize::MAX));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::VerifiedListing;

    pub(crate) fn fixtures() -> Vec<VerifiedStore> {
        let catalog = openbazaar_protocol::fixture_catalog();
        catalog
            .stores
            .iter()
            .map(|store| VerifiedStore {
                store: store.clone(),
                listings: catalog
                    .listings
                    .iter()
                    .filter(|l| l.store_id == store.id)
                    .map(|l| VerifiedListing {
                        listing: l.clone(),
                        hash: *l.content_hash().unwrap().as_bytes(),
                    })
                    .collect(),
            })
            .collect()
    }

    fn ids(stores: &[&VerifiedStore]) -> Vec<String> {
        stores.iter().map(|s| s.store_id_hex()).collect()
    }

    #[test]
    fn parses_orders_and_deduplicates() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        assert!(parse_featured("").is_empty());
        assert!(parse_featured(" , ,\n").is_empty());
        let text = format!(
            " {}, ,{a}\n{}\t{b},not-an-id,{},{} ",
            b.to_ascii_uppercase(),
            a,
            "z".repeat(64),
            "c".repeat(63)
        );
        assert_eq!(parse_featured(&text), vec![b, a]);
    }

    #[test]
    fn selects_only_visible_stores_in_operator_order() {
        let mut stores = fixtures();
        assert_eq!(stores.len(), 3);
        let a = stores[0].store_id_hex();
        let b = stores[1].store_id_hex();
        let c = stores[2].store_id_hex();
        let featured = FeaturedStores::parse(&format!("{c},{a}"), "");
        assert_eq!(ids(&featured.select(&stores)), vec![c.clone(), a.clone()]);
        assert_eq!(featured.order(&stores[2]), Some(0));
        assert_eq!(featured.order(&stores[0]), Some(1));
        assert_eq!(featured.order(&stores[1]), None);

        let mut sorted = stores.clone();
        featured.sort(&mut sorted);
        assert_eq!(
            sorted.iter().map(|s| s.store_id_hex()).collect::<Vec<_>>(),
            vec![c.clone(), a.clone(), b.clone()]
        );

        // Hidden or lease-expired stores are absent from the public catalog.
        let remaining = vec![stores[0].clone(), stores[1].clone()];
        assert_eq!(ids(&featured.select(&remaining)), vec![a.clone()]);

        stores[0].listings.clear();
        assert_eq!(ids(&featured.select(&stores)), vec![c.clone()]);

        let blocked = FeaturedStores::parse(&format!("{c},{a},{b}"), &c.to_ascii_uppercase());
        assert_eq!(ids(&blocked.select(&stores)), vec![b]);
        assert_eq!(blocked.order(&stores[2]), None);

        assert!(FeaturedStores::default().select(&stores).is_empty());
        let unknown = FeaturedStores::parse(&"f".repeat(64), "");
        assert!(unknown.select(&stores).is_empty());
    }

    #[test]
    fn renders_featured_row_on_home_and_directory_without_duplicate_stores() {
        let mut stores = fixtures();
        stores[2].store.name = "<b>Escaped</b>".into();
        let c = stores[2].store_id_hex();
        let a = stores[0].store_id_hex();
        let config = FeaturedStores::parse(&format!("{c},{a}"), "");
        for raw in ["", "view=stores"] {
            let query = crate::browse::HomeQuery::parse(raw);
            let html = crate::html::render_home_with_featured(
                "https://shop.openbazaar.org", &stores, &query, "testnet4", &config,
            );
            let row = html.find("data-testid=\"featured-stores\"").unwrap();
            assert!(row < html.find("<div class=\"toolbar\">").unwrap());
            assert!(html.contains("&lt;b&gt;Escaped&lt;/b&gt;"));
            assert!(!html.contains("<b>Escaped</b>"));
            assert_eq!(html.matches("class=\"featured-badge\"").count(), 2);
            if raw == "view=stores" {
                for id in [&a, &c] {
                    assert_eq!(html.matches(&format!("href=\"/store/{id}\"")).count(), 1);
                }
            }
            let none = crate::html::render_home_with_featured(
                "https://shop.openbazaar.org", &stores, &query, "testnet4", &FeaturedStores::default(),
            );
            assert!(!none.contains("data-testid=\"featured-stores\""));
        }
    }

    /// Runs with its own environment in a child process, so parallel tests
    /// never observe changed process-wide environment variables.
    #[test]
    fn environment_configures_rendered_pages() {
        if let Ok(mode) = std::env::var("OB_FEATURED_TEST_CHILD") {
            let stores = fixtures();
            let c = stores[2].store_id_hex();
            let html = crate::html::render_home(
                "http://localhost", &stores, &crate::browse::HomeQuery::parse("view=stores"), "testnet4",
            );
            match mode.as_str() {
                "featured" => {
                    assert!(html.contains("data-testid=\"featured-stores\""));
                    assert!(html.contains(&format!("data-store-id=\"{c}\"")));
                }
                _ => assert!(!html.contains("data-testid=\"featured-stores\"")),
            }
            return;
        }
        let stores = fixtures();
        let c = stores[2].store_id_hex();
        for (mode, featured, blocked) in [
            ("featured", c.as_str(), ""),
            ("blocked", c.as_str(), c.as_str()),
            ("empty", "", ""),
        ] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "featured::tests::environment_configures_rendered_pages", "--nocapture"])
                .env("OB_FEATURED_TEST_CHILD", mode)
                .env("OB_FEATURED_STORES", featured)
                .env("OB_BLOCK_STORES", blocked)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{mode}: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}
