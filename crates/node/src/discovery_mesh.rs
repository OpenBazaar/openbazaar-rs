//! Warm discovery replica mesh.
//!
//! A node that opts in with `--discovery-replica` keeps a small set of warm
//! peers (~4–8), exchanges INV / journal catch-up / PEX with them, and never
//! gossips private follows. Catalog metadata only; images stay lazy.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::directory::Source;
use crate::discovery_peers::{
    encode_pex, normalize_onion, parse_pex, PeerSource, PeerTable, WARM_PEERS_DEFAULT,
    WARM_PEERS_MAX, WARM_PEERS_MIN,
};
use crate::discovery_transport::DirectoryTransport;
use crate::Node;

/// Outbound warm-peer connection budget (distinct from onion inbound slots).
pub(crate) const OUTBOUND_WARM_BUDGET: usize = 8;
/// Steady-state mesh pass interval once bootstrap ramp completes.
const MESH_PASS_SECS: u64 = 30;
/// Fast ramp after startup so a freshly online replica converges quickly.
const MESH_BOOTSTRAP_SECS: &[u64] = &[1, 2, 3, 5, 8, 15];
/// Bound concurrent Tor dials during a mesh pass (PEX + journal catch-up).
const MESH_PARALLEL: usize = 4;

/// CLI / local config for Phase 3 mesh behaviour.
#[derive(Clone, Debug)]
pub struct MeshConfig {
    /// Opt into persistent replica duties (answer + mesh).
    pub enabled: bool,
    /// Independently supplied bootstrap replica onions.
    pub bootstraps: Vec<String>,
    /// Target warm peers (clamped to 4–8).
    pub warm_peers: usize,
}

impl Default for MeshConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bootstraps: Vec::new(),
            warm_peers: WARM_PEERS_DEFAULT,
        }
    }
}

impl MeshConfig {
    pub fn warm_budget(&self) -> usize {
        self.warm_peers.clamp(WARM_PEERS_MIN, WARM_PEERS_MAX)
    }
}

/// One mesh peer dialed through the reusable directory transport.
pub(crate) struct MeshPeer {
    pub onion: String,
    transport: Arc<DirectoryTransport>,
}

impl Source for MeshPeer {
    fn seed_bytes(&self) -> Result<Vec<u8>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_SEED, [0u8; 32])?
            .ok_or_else(|| "mesh peer has no document".into())
    }

    fn head_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_HEAD, [0u8; 32])
    }

    fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.transport.ask(&self.onion, tormail::QUERY_STORE, *id)
    }

    fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
        match self
            .transport
            .ask(&self.onion, tormail::QUERY_LISTINGS, *id)?
        {
            Some(blob) => crate::directory::split_listings_for_mesh(&blob),
            None => Ok(Vec::new()),
        }
    }

    fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_CATALOG_INDEX, *id)
    }

    fn discovery_inv_page(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_DISCOVERY_INV, *cursor)
    }

    fn get_index_bytes(
        &self,
        id: &[u8; 32],
        sequence: Option<u64>,
    ) -> Result<Option<Vec<u8>>, String> {
        let body = sequence
            .map(crate::discovery::encode_get_index_body)
            .unwrap_or([0u8; 8]);
        self.transport
            .ask_with_body(&self.onion, tormail::QUERY_GET_INDEX, *id, &body)
    }

    fn get_records_bytes(&self, hashes: &[[u8; 32]]) -> Result<Option<Vec<u8>>, String> {
        let body: Vec<u8> = hashes
            .iter()
            .flat_map(|hash| hash.iter().copied())
            .collect();
        self.transport
            .ask_with_body(&self.onion, tormail::QUERY_GET_RECORDS, [0u8; 32], &body)
    }

    fn journal_since_bytes(&self, cursor: &[u8]) -> Result<Option<Vec<u8>>, String> {
        self.transport
            .ask_with_body(&self.onion, tormail::QUERY_JOURNAL_SINCE, [0u8; 32], cursor)
    }
}

impl MeshPeer {
    pub(crate) fn pex(&self, advertise: &[String]) -> Result<Vec<String>, String> {
        let body = encode_pex(advertise);
        let reply = self
            .transport
            .ask_with_body(&self.onion, tormail::QUERY_PEX, [0u8; 32], &body)?
            .unwrap_or_default();
        parse_pex(&reply)
    }
}

impl Node {
    /// Seed the peer table from CLI bootstraps and (optionally) introductions.
    pub(crate) fn bootstrap_discovery_peers(&self) -> Result<(), String> {
        let mut table = self
            .discovery_peers
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        seed_bootstraps(&mut table, &self.local.discovery_mesh.bootstraps)?;
        if self.local.introductions {
            let hosts = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .introduction_hosts();
            for onion in hosts {
                let _ = table.upsert_bootstrap(&onion, PeerSource::Introduction);
            }
        }
        Ok(())
    }

    /// Ask warm/bootstrap peers for HEAD so Tor circuits exist before the first
    /// INV / journal / push fan-out.
    pub(crate) fn prewarm_discovery_peers(&self) {
        let Ok(transport) = self.directory_transport() else {
            return;
        };
        let own = self.own_onions();
        let budget = self
            .local
            .discovery_mesh
            .warm_budget()
            .min(OUTBOUND_WARM_BUDGET);
        let peers = {
            let table = self
                .discovery_peers
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let mut peers = table.warm_candidates(budget, &own);
            if peers.is_empty() {
                peers = self
                    .local
                    .discovery_mesh
                    .bootstraps
                    .iter()
                    .filter(|onion| !own.iter().any(|mine| mine == *onion))
                    .cloned()
                    .take(budget)
                    .collect();
            }
            peers
        };
        if peers.is_empty() {
            return;
        }
        eprintln!(
            "ob-node: discovery mesh: pre-warming {} Tor peer connection(s)",
            peers.len()
        );
        thread::scope(|scope| {
            for onion in peers {
                let transport = Arc::clone(&transport);
                scope.spawn(move || {
                    let _ = transport.ask(&onion, tormail::QUERY_HEAD, [0u8; 32]);
                });
            }
        });
    }

    pub(crate) fn run_discovery_mesh(&self, stop: &AtomicBool) {
        if !self.local.discovery_mesh.enabled {
            return;
        }
        if let Err(err) = self.bootstrap_discovery_peers() {
            eprintln!("ob-node: discovery mesh bootstrap: {err}");
        }
        self.wait_for_own_onion(stop);
        self.prewarm_discovery_peers();
        let mut pass: usize = 0;
        while !stop.load(Ordering::Relaxed) {
            if let Err(err) = self.discovery_mesh_pass() {
                eprintln!("ob-node: discovery mesh: {err}");
            }
            let wait = MESH_BOOTSTRAP_SECS
                .get(pass)
                .copied()
                .unwrap_or(MESH_PASS_SECS);
            pass = pass.saturating_add(1);
            for _ in 0..wait {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                // Seller publish / replica ingest sets this so we flush+sync now
                // instead of waiting for the next periodic tick.
                if self
                    .discovery_nudge
                    .swap(false, Ordering::AcqRel)
                {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    }

    pub(crate) fn discovery_mesh_pass(&self) -> Result<(), String> {
        // Mint own PoW lease so peers can keep this node's store from INV/journal.
        if let Err(err) = self.ensure_own_publishing_lease_blocking() {
            eprintln!("ob-node: publishing lease: {err}");
        }
        let transport = self.directory_transport()?;
        let own = self.own_onions();
        let budget = self
            .local
            .discovery_mesh
            .warm_budget()
            .min(OUTBOUND_WARM_BUDGET);
        let peers = {
            let table = self
                .discovery_peers
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            table.warm_candidates(budget, &own)
        };
        if peers.is_empty() {
            // Still drain any seller push jobs even with no warm peers yet.
            self.flush_discovery_push();
            return Ok(());
        }
        let advertise = {
            let table = self
                .discovery_peers
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            eprintln!(
                "ob-node: discovery mesh: {} remembered peers, warming {}",
                table.len(),
                peers.len()
            );
            table.advertise(&own)
        };
        let sources = self.sync_mesh_peers_parallel(&peers, &advertise, &transport);
        // Journal catch-up writes discovery before INV pull; merge now so a
        // later per-entry pull error cannot leave the catalog stale.
        self.refresh_market();
        self.flush_discovery_push();
        let refs: Vec<&dyn Source> = sources.iter().map(|peer| peer as &dyn Source).collect();
        if !refs.is_empty() {
            // pull_discovery_only always refresh_market; ignore per-entry errors.
            let _ = self.pull_discovery_only(&refs);
        }
        Ok(())
    }

    /// PEX + journal catch-up for warm peers with bounded parallel Tor dials.
    fn sync_mesh_peers_parallel(
        &self,
        peers: &[String],
        advertise: &[String],
        transport: &Arc<DirectoryTransport>,
    ) -> Vec<MeshPeer> {
        let mut sources = Vec::with_capacity(peers.len());
        for chunk in peers.chunks(MESH_PARALLEL) {
            thread::scope(|scope| {
                let mut handles = Vec::with_capacity(chunk.len());
                for onion in chunk {
                    let onion = onion.as_str();
                    let advertise = advertise;
                    let transport = transport;
                    handles.push(scope.spawn(move || {
                        self.sync_one_mesh_peer(onion, advertise, transport)
                    }));
                }
                for handle in handles {
                    if let Ok(Some(peer)) = handle.join() {
                        sources.push(peer);
                    }
                }
            });
        }
        sources
    }

    fn sync_one_mesh_peer(
        &self,
        onion: &str,
        advertise: &[String],
        transport: &Arc<DirectoryTransport>,
    ) -> Option<MeshPeer> {
        let peer = MeshPeer {
            onion: onion.to_string(),
            transport: Arc::clone(transport),
        };
        let own = self.own_onions();
        match peer.pex(advertise) {
            Ok(remote) => {
                let mut table = self
                    .discovery_peers
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                let _ = table.ingest_pex(onion, &remote, &own);
                let _ = table.mark_ok(onion);
            }
            Err(_) => {
                let mut table = self
                    .discovery_peers
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                let _ = table.mark_fail(onion);
                return None;
            }
        }
        self.catch_up_from_mesh_peer(onion, &peer);
        Some(peer)
    }

    fn catch_up_from_mesh_peer(&self, peer: &str, source: &dyn Source) {
        self.catch_up_from_named_source(peer, source);
    }

    /// Answer `QUERY_PEX`: ingest the requestor's ads (bounded) and advertise ours.
    pub(crate) fn discovery_pex_reply(&self, body: &[u8]) -> Option<Vec<u8>> {
        let own = self.own_onions();
        let advertised = parse_pex(body).ok()?;
        {
            let mut table = self.discovery_peers.lock().ok()?;
            // Requestor identity is unknown on the wire; treat ads as coming
            // from a synthetic peer key so eclipse bounds still apply once.
            let from = advertised
                .first()
                .cloned()
                .unwrap_or_else(|| "pex-request".into());
            let _ = table.ingest_pex(&from, &advertised, &own);
        }
        let advertise = {
            let table = self.discovery_peers.lock().ok()?;
            table.advertise(&own)
        };
        Some(encode_pex(&advertise))
    }
}

/// Seed bootstraps into an existing table (tests / CLI helpers).
pub(crate) fn seed_bootstraps(table: &mut PeerTable, bootstraps: &[String]) -> Result<(), String> {
    for onion in bootstraps {
        let onion = normalize_onion(onion)?;
        table.upsert_bootstrap(&onion, PeerSource::Bootstrap)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discovery_peers::PeerTable;
    use crate::harness::TempDir;

    fn fake_onion(n: u8) -> String {
        tormail::onion_for_seed(&[n; 32]).to_string()
    }

    #[test]
    fn mesh_config_clamps_warm_peer_budget() {
        let low = MeshConfig {
            warm_peers: 1,
            ..MeshConfig::default()
        };
        assert_eq!(low.warm_budget(), WARM_PEERS_MIN);
        let high = MeshConfig {
            warm_peers: 99,
            ..MeshConfig::default()
        };
        assert_eq!(high.warm_budget(), WARM_PEERS_MAX);
    }

    #[test]
    fn seed_bootstraps_fills_peer_table_without_seed_intros() {
        let dir = TempDir::new();
        let mut table = PeerTable::open(&dir.0).unwrap();
        seed_bootstraps(&mut table, &[fake_onion(1), fake_onion(2)]).unwrap();
        assert_eq!(table.len(), 2);
        assert!(table.peers().contains_key(&fake_onion(1)));
        assert!(table.peers().contains_key(&fake_onion(2)));
    }

    #[test]
    fn bootstrap_ramp_is_strictly_faster_than_steady_state() {
        assert!(MESH_BOOTSTRAP_SECS.iter().all(|secs| *secs < MESH_PASS_SECS));
        assert!(MESH_PARALLEL >= 2);
    }
}
