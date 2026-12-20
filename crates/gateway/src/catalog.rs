//! Fetch and cache verified store catalogs from an `ob-node` public API.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use openbazaar_protocol::{Listing, Store};
use serde_json::Value;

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
    media: Mutex<HashMap<[u8; 32], CachedMedia>>,
    last_refresh: Mutex<Option<Instant>>,
    agent: Mutex<ureq::Agent>,
}

struct CachedMedia {
    bytes: Vec<u8>,
    content_type: String,
}

impl CatalogCache {
    pub fn new(config: GatewayConfig) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout_read(Duration::from_secs(30))
            .build();
        Self {
            inner: Arc::new(CacheInner {
                config,
                stores: RwLock::new(HashMap::new()),
                media: Mutex::new(HashMap::new()),
                last_refresh: Mutex::new(None),
                agent: Mutex::new(agent),
            }),
        }
    }

    pub fn config(&self) -> &GatewayConfig {
        &self.inner.config
    }

    /// Insert verified stores (used by tests and warm starts).
    pub fn replace(&self, stores: Vec<VerifiedStore>) {
        let mut map = self.inner.stores.write().expect("store lock");
        map.clear();
        for store in stores {
            map.insert(store.store_id_hex(), store);
        }
        *self.inner.last_refresh.lock().expect("refresh lock") = Some(Instant::now());
    }

    pub fn stores(&self) -> Vec<VerifiedStore> {
        self.maybe_refresh();
        self.inner.stores.read().expect("store lock").values().cloned().collect()
    }

    pub fn store(&self, store_id: &str) -> Option<VerifiedStore> {
        self.maybe_refresh();
        let key = store_id.to_ascii_lowercase();
        self.inner.stores.read().expect("store lock").get(&key).cloned()
    }

    pub fn media(&self, hash_hex: &str) -> Option<(Vec<u8>, String)> {
        let bytes = from_hex(hash_hex)?;
        if bytes.len() != 32 {
            return None;
        }
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&bytes);
        {
            let cache = self.inner.media.lock().expect("media lock");
            if let Some(hit) = cache.get(&hash) {
                return Some((hit.bytes.clone(), hit.content_type.clone()));
            }
        }
        let url = format!("{}/public/media/{}", self.inner.config.node_url.trim_end_matches('/'), to_hex(&hash));
        let agent = self.inner.agent.lock().expect("agent lock");
        let response = agent.get(&url).call().ok()?;
        let content_type = response
            .header("Content-Type")
            .unwrap_or("application/octet-stream")
            .to_string();
        let mut body = Vec::new();
        response.into_reader().take(2 * 1024 * 1024).read_to_end(&mut body).ok()?;
        if body.is_empty() {
            return None;
        }
        let digest = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(&body);
            let result = hasher.finalize();
            let mut out = [0u8; 32];
            out.copy_from_slice(&result);
            out
        };
        if digest != hash {
            return None;
        }
        let mut cache = self.inner.media.lock().expect("media lock");
        cache.insert(hash, CachedMedia { bytes: body.clone(), content_type: content_type.clone() });
        Some((body, content_type))
    }

    fn maybe_refresh(&self) {
        let due = {
            let last = self.inner.last_refresh.lock().expect("refresh lock");
            match *last {
                None => true,
                Some(at) => at.elapsed() >= self.inner.config.refresh,
            }
        };
        if due {
            let _ = self.refresh();
        }
    }

    /// Pull `/public/catalog` from the node and replace the verified cache.
    pub fn refresh(&self) -> Result<usize, String> {
        let url = format!("{}/public/catalog", self.inner.config.node_url.trim_end_matches('/'));
        let agent = self.inner.agent.lock().expect("agent lock");
        let body: Value = agent
            .get(&url)
            .call()
            .map_err(|e| format!("catalog fetch failed: {e}"))?
            .into_json()
            .map_err(|e| format!("catalog json failed: {e}"))?;
        drop(agent);
        let verified = verify_catalog_payload(&body);
        let count = verified.len();
        self.replace(verified);
        Ok(count)
    }

    /// Fetch a single store via `/public/store` when the catalog is empty or stale for that id.
    pub fn fetch_store_direct(&self) -> Result<Option<VerifiedStore>, String> {
        let url = format!("{}/public/store", self.inner.config.node_url.trim_end_matches('/'));
        let agent = self.inner.agent.lock().expect("agent lock");
        let response = match agent.get(&url).call() {
            Ok(r) => r,
            Err(ureq::Error::Status(404, _)) => return Ok(None),
            Err(e) => return Err(format!("store fetch failed: {e}")),
        };
        let body: Value = response.into_json().map_err(|e| format!("store json failed: {e}"))?;
        drop(agent);
        let store_hex = body.get("store").and_then(|v| v.as_str()).ok_or("missing store")?;
        let listings: Vec<String> = body
            .get("listings")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let index = body.get("catalogIndex").and_then(|v| v.as_str());
        let verified = verify_store_payload(store_hex, &listings, index).ok_or("store failed verification")?;
        let id = verified.store_id_hex();
        self.inner.stores.write().expect("store lock").insert(id, verified.clone());
        Ok(Some(verified))
    }
}
