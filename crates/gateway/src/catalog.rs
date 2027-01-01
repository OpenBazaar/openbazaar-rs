//! Fetch and cache verified store catalogs from an `ob-node` public API.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;

use openbazaar_protocol::{Listing, Store};
use serde_json::Value;

use crate::checkout::NodeCoins;
use crate::fiat_checkout::{FiatCheckoutConfig, FiatCheckoutManager};
use crate::media_cache::{is_sha256_hex, sha256, sniff_type, MediaCache, MAX_MEDIA};
use crate::verify::{from_hex, to_hex, verify_catalog_payload, verify_store_payload};

/// Gateway runtime configuration.
#[derive(Clone, Debug)]
pub struct GatewayConfig {
    /// Base URL of the backing `ob-node` (e.g. `http://127.0.0.1:8787`).
    pub node_url: String,
    /// Public origin this gateway is served as (e.g. `https://shop.openbazaar.org`).
    pub public_origin: String,
    /// How often to refresh the catalog from the node.
    pub refresh: Duration,
    /// TCP listen address (e.g. `0.0.0.0:8080`).
    pub listen: String,
    /// Network badge shown on the homepage (`mainnet` or `testnet4`).
    pub network: String,
    /// Optional on-disk media cache directory (`None` = memory only).
    pub media_dir: Option<PathBuf>,
    /// Feature-flagged hosted Card / Apple Pay -> exact crypto checkout (OFF by default).
    pub fiat_checkout: FiatCheckoutConfig,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            node_url: std::env::var("OB_NODE_URL").unwrap_or_else(|_| "http://127.0.0.1:8787".into()),
            public_origin: std::env::var("OB_GATEWAY_ORIGIN")
                .unwrap_or_else(|_| "https://shop.openbazaar.org".into()),
            refresh: Duration::from_secs(60),
            listen: std::env::var("OB_GATEWAY_LISTEN").unwrap_or_else(|_| "0.0.0.0:8080".into()),
            network: normalize_network(
                &std::env::var("OB_GATEWAY_NETWORK")
                    .or_else(|_| std::env::var("OB_NETWORK"))
                    .unwrap_or_else(|_| "mainnet".into()),
            ),
            media_dir: MediaCache::resolve_dir(),
            fiat_checkout: FiatCheckoutConfig::default(),
        }
    }
}

fn normalize_network(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "testnet4" | "testnet" => "testnet4".into(),
        _ => "mainnet".into(),
    }
}

/// One verified listing with its content hash.
#[derive(Clone, Debug)]
pub struct VerifiedListing {
    pub listing: Listing,
    pub hash: [u8; 32],
}

/// One verified store and its verified listings.
#[derive(Clone, Debug)]
pub struct VerifiedStore {
    pub store: Store,
    pub listings: Vec<VerifiedListing>,
}

impl VerifiedStore {
    pub fn store_id_hex(&self) -> String {
        self.store.id.to_hex()
    }

    pub fn find_listing(&self, needle: &str) -> Option<&VerifiedListing> {
        self.listings.iter().find(|entry| crate::slug::listing_matches(entry, needle))
    }
}

/// Thread-safe verified catalog cache, refreshed from the node.
#[derive(Clone)]
pub struct CatalogCache {
    inner: Arc<CacheInner>,
}

struct CacheInner {
    config: GatewayConfig,
    stores: RwLock<HashMap<String, VerifiedStore>>,
    coins: RwLock<NodeCoins>,
    media: MediaCache,
    agent: ureq::Agent,
    refresh_started: Mutex<bool>,
    fiat_checkout: FiatCheckoutManager,
}

impl CatalogCache {
    pub fn new(config: GatewayConfig) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(30))
            .build();
        let media = MediaCache::new(config.media_dir.clone());
        let fiat_checkout = FiatCheckoutManager::new(config.fiat_checkout.clone());
        Self {
            inner: Arc::new(CacheInner {
                config,
                stores: RwLock::new(HashMap::new()),
                coins: RwLock::new(NodeCoins::default()),
                media,
                agent,
                refresh_started: Mutex::new(false),
                fiat_checkout,
            }),
        }
    }

    pub fn config(&self) -> &GatewayConfig {
        &self.inner.config
    }

    pub fn fiat_checkout(&self) -> &FiatCheckoutManager {
        &self.inner.fiat_checkout
    }

    /// Insert verified stores (used by tests and warm starts).
    pub fn replace(&self, stores: Vec<VerifiedStore>) {
        let mut map = self.inner.stores.write().expect("store lock");
        map.clear();
        for store in stores {
            map.insert(store.store_id_hex(), store);
        }
        drop(map);
        self.prewarm();
    }

    /// Latest in-memory snapshot. Never blocks on a node fetch.
    pub fn stores(&self) -> Vec<VerifiedStore> {
        self.inner.stores.read().expect("store lock").values().cloned().collect()
    }

    /// Latest in-memory snapshot for one store. Never blocks on a node fetch.
    pub fn store(&self, store_id: &str) -> Option<VerifiedStore> {
        let key = store_id.to_ascii_lowercase();
        self.inner.stores.read().expect("store lock").get(&key).cloned()
    }

    /// Coins the backing node still uses. Missing catalog fields keep every coin on.
    pub fn coins(&self) -> NodeCoins {
        *self.inner.coins.read().expect("coins lock")
    }

    fn remember_coins(&self, body: &Value) {
        if let Some(coins) = body.get("coins") {
            *self.inner.coins.write().expect("coins lock") = NodeCoins::from_json(coins);
        }
    }

    pub fn media(&self, hash_hex: &str) -> Option<(Vec<u8>, String)> {
        if !is_sha256_hex(hash_hex) {
            return None;
        }
        let bytes = from_hex(hash_hex)?;
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&bytes);
        if let Some(hit) = self.inner.media.get(&hash) {
            return Some(hit);
        }
        self.fetch_media(hash)
    }

    fn fetch_media(&self, hash: [u8; 32]) -> Option<(Vec<u8>, String)> {
        let url = format!(
            "{}/public/media/{}",
            self.inner.config.node_url.trim_end_matches('/'),
            to_hex(&hash)
        );
        let response = self.inner.agent.get(&url).call().ok()?;
        let header_type = response.header("Content-Type").unwrap_or("").to_string();
        let mut body = Vec::new();
        response.into_reader().take(MAX_MEDIA as u64).read_to_end(&mut body).ok()?;
        if body.is_empty() || sha256(&body) != hash {
            return None;
        }
        let content_type = if header_type.starts_with("image/") {
            header_type
        } else {
            sniff_type(&body).to_string()
        };
        self.inner.media.put(hash, body.clone(), content_type.clone());
        Some((body, content_type))
    }

    /// Initial catalog fetch, then periodic refresh with backoff on errors.
    pub fn start_background(&self) {
        {
            let mut started = self.inner.refresh_started.lock().expect("refresh start lock");
            if *started {
                return;
            }
            *started = true;
        }
        let cache = self.clone();
        thread::Builder::new()
            .name("ob-gateway-catalog".into())
            .spawn(move || cache.refresh_loop())
            .expect("catalog refresh thread");
    }

    fn refresh_loop(&self) {
        let mut failures = 0u32;
        loop {
            match self.refresh() {
                Ok(_) => {
                    failures = 0;
                    thread::sleep(self.inner.config.refresh);
                }
                Err(err) => {
                    failures = failures.saturating_add(1);
                    eprintln!("ob-gateway: catalog refresh failed: {err}");
                    thread::sleep(backoff(failures, self.inner.config.refresh));
                }
            }
        }
    }

    /// Pull `/public/catalog` from the node and replace the verified cache.
    pub fn refresh(&self) -> Result<usize, String> {
        let url = format!("{}/public/catalog", self.inner.config.node_url.trim_end_matches('/'));
        let body: Value = self
            .inner
            .agent
            .get(&url)
            .call()
            .map_err(|e| format!("catalog fetch failed: {e}"))?
            .into_json()
            .map_err(|e| format!("catalog json failed: {e}"))?;
        self.remember_coins(&body);
        let verified = verify_catalog_payload(&body);
        let count = verified.len();
        self.replace(verified);
        Ok(count)
    }

    /// Fetch a single store via `/public/store` when the catalog is empty or stale for that id.
    pub fn fetch_store_direct(&self) -> Result<Option<VerifiedStore>, String> {
        let url = format!("{}/public/store", self.inner.config.node_url.trim_end_matches('/'));
        let response = match self.inner.agent.get(&url).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(e) => return Err(format!("store fetch failed: {e}")),
        };
        let body: Value = response.into_json().map_err(|e| format!("store json failed: {e}"))?;
        let store_hex = body.get("store").and_then(|v| v.as_str()).ok_or("missing store")?;
        let listings: Vec<String> = body
            .get("listings")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let index = body.get("catalogIndex").and_then(|v| v.as_str());
        self.remember_coins(&body);
        let verified = verify_store_payload(store_hex, &listings, index).ok_or("store failed verification")?;
        if verified.listings.is_empty() {
            return Ok(None);
        }
        let id = verified.store_id_hex();
        if std::env::var("OB_BLOCK_STORES").ok().is_some_and(|list| {
            list.split(|c: char| c == ',' || c.is_whitespace())
                .any(|item| item.trim().eq_ignore_ascii_case(&id))
        }) {
            return Ok(None);
        }
        self.inner.stores.write().expect("store lock").insert(id, verified.clone());
        self.prewarm();
        Ok(Some(verified))
    }

    fn prewarm(&self) {
        let hashes = catalog_media_hashes(&self.stores());
        if hashes.is_empty() {
            return;
        }
        let cache = self.clone();
        thread::Builder::new()
            .name("ob-gateway-prewarm".into())
            .spawn(move || cache.prewarm_hashes(hashes))
            .ok();
    }

    fn prewarm_hashes(&self, hashes: Vec<[u8; 32]>) {
        let workers = 4.min(hashes.len());
        let queue = Arc::new(Mutex::new(hashes.into_iter()));
        thread::scope(|scope| {
            for _ in 0..workers {
                let cache = self.clone();
                let queue = Arc::clone(&queue);
                scope.spawn(move || loop {
                    let next = queue.lock().expect("prewarm queue").next();
                    let Some(hash) = next else { break };
                    if cache.inner.media.get(&hash).is_none() {
                        let _ = cache.fetch_media(hash);
                    }
                });
            }
        });
    }
}

fn catalog_media_hashes(stores: &[VerifiedStore]) -> Vec<[u8; 32]> {
    let mut hashes = Vec::new();
    for store in stores {
        if let Some(details) = &store.store.details {
            hashes.extend(details.profile.avatar);
            hashes.extend(details.profile.banner);
        }
        for listing in &store.listings {
            hashes.extend(listing.listing.details.iter().flat_map(|details| details.images.iter().copied()));
        }
    }
    hashes.sort();
    hashes.dedup();
    hashes
}

fn backoff(failures: u32, refresh: Duration) -> Duration {
    let shift = failures.saturating_sub(1).min(4);
    let secs = 5u64.saturating_mul(1u64 << shift);
    Duration::from_secs(secs).min(refresh.max(Duration::from_secs(5)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn visitor_reads_do_not_wait_on_a_dead_node() {
        let cache = CatalogCache::new(GatewayConfig {
            node_url: "http://127.0.0.1:9".into(),
            public_origin: "https://shop.openbazaar.org".into(),
            refresh: Duration::from_secs(60),
            listen: "127.0.0.1:0".into(),
            network: "mainnet".into(),
            media_dir: None,
            fiat_checkout: FiatCheckoutConfig::default(),
        });
        let start = Instant::now();
        assert!(cache.stores().is_empty());
        assert!(cache.store("00").is_none());
        assert!(start.elapsed() < Duration::from_millis(200), "visitor path blocked on node");
    }

    #[test]
    fn backoff_grows_then_caps_at_refresh() {
        let refresh = Duration::from_secs(60);
        assert_eq!(backoff(1, refresh), Duration::from_secs(5));
        assert_eq!(backoff(2, refresh), Duration::from_secs(10));
        assert_eq!(backoff(5, refresh), Duration::from_secs(60));
    }
}
