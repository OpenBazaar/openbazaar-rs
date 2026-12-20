//! Bounded discovery replica peer table and peer exchange (PEX).
//!
//! Independent of private follows (`replicas.obv`) and of directory admissions.
//! Bootstrap peers come from CLI / config / the compiled introductions (when
//! introductions are enabled). PEX never lets one peer replace the whole table.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::Error;

/// Hard cap on remembered replica peers.
pub(crate) const MAX_PEER_TABLE: usize = 64;
/// Warm mesh target band (configurable; defaults inside this range).
pub(crate) const WARM_PEERS_MIN: usize = 4;
pub(crate) const WARM_PEERS_DEFAULT: usize = 6;
pub(crate) const WARM_PEERS_MAX: usize = 8;
/// Sellers push immediate publishes to this many independent replicas.
pub(crate) const PUSH_PEER_TARGETS: usize = 3;
/// Max peers accepted from a single PEX reply (eclipse bound).
pub(crate) const MAX_PEX_ACCEPT_FROM_ONE: usize = 8;
/// Max peers advertised in one PEX reply.
pub(crate) const MAX_PEX_ADVERTISE: usize = 16;
/// Drop a peer advertisement after this age unless it is a bootstrap.
pub(crate) const PEER_AD_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const BACKOFF_BASE: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PeerSource {
    Bootstrap,
    Introduction,
    Pex,
}

impl PeerSource {
    fn as_str(self) -> &'static str {
        match self {
            PeerSource::Bootstrap => "bootstrap",
            PeerSource::Introduction => "introduction",
            PeerSource::Pex => "pex",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "bootstrap" => Some(PeerSource::Bootstrap),
            "introduction" => Some(PeerSource::Introduction),
            "pex" => Some(PeerSource::Pex),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PeerRecord {
    pub onion: String,
    pub source: PeerSource,
    pub added_at: u64,
    pub last_ok: Option<u64>,
    pub last_fail: Option<u64>,
    pub failures: u32,
    pub next_ok_after: u64,
}

impl PeerRecord {
    fn is_due(&self, now: u64) -> bool {
        now >= self.next_ok_after
    }

    fn is_expired(&self, now: u64) -> bool {
        if matches!(
            self.source,
            PeerSource::Bootstrap | PeerSource::Introduction
        ) {
            return false;
        }
        let base = self.last_ok.unwrap_or(self.added_at);
        now.saturating_sub(base) > PEER_AD_TTL.as_secs()
    }
}

/// Persisted peer set under `data/discovery/peers.json`.
pub(crate) struct PeerTable {
    path: PathBuf,
    peers: BTreeMap<String, PeerRecord>,
}

impl PeerTable {
    pub(crate) fn open(discovery_dir: &Path) -> Result<Self, Error> {
        fs::create_dir_all(discovery_dir).map_err(|err| Error::Detail(err.to_string()))?;
        let path = discovery_dir.join("peers.json");
        let mut table = Self {
            path,
            peers: BTreeMap::new(),
        };
        table.load()?;
        Ok(table)
    }

    pub(crate) fn len(&self) -> usize {
        self.peers.len()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn peers(&self) -> &BTreeMap<String, PeerRecord> {
        &self.peers
    }

    /// Insert or refresh a bootstrap / introduction peer. Never drops others.
    pub(crate) fn upsert_bootstrap(
        &mut self,
        onion: &str,
        source: PeerSource,
    ) -> Result<(), String> {
        let onion = normalize_onion(onion)?;
        let now = now_secs();
        if let Some(have) = self.peers.get_mut(&onion) {
            if matches!(source, PeerSource::Bootstrap | PeerSource::Introduction) {
                have.source = source;
            }
            have.added_at = have.added_at.min(now);
            return self.persist();
        }
        if self.peers.len() >= MAX_PEER_TABLE {
            self.evict_one(now);
        }
        if self.peers.len() >= MAX_PEER_TABLE {
            return Err("discovery peer table is full".into());
        }
        self.peers.insert(
            onion.clone(),
            PeerRecord {
                onion,
                source,
                added_at: now,
                last_ok: None,
                last_fail: None,
                failures: 0,
                next_ok_after: now,
            },
        );
        self.persist()
    }

    /// Ingest a PEX advertisement from `from_peer`.
    ///
    /// Eclipse basics: never wipe the table; accept at most
    /// [`MAX_PEX_ACCEPT_FROM_ONE`] new onions from one reply; never let the
    /// reply replace existing healthy peers.
    pub(crate) fn ingest_pex(
        &mut self,
        from_peer: &str,
        advertised: &[String],
        exclude: &[String],
    ) -> Result<usize, String> {
        let _ = normalize_onion(from_peer)?;
        let now = now_secs();
        self.expire(now);
        let mut added = 0usize;
        for raw in advertised {
            if added >= MAX_PEX_ACCEPT_FROM_ONE {
                break;
            }
            let Ok(onion) = normalize_onion(raw) else {
                continue;
            };
            if onion == from_peer || exclude.iter().any(|mine| mine == &onion) {
                continue;
            }
            if self.peers.contains_key(&onion) {
                continue;
            }
            if self.peers.len() >= MAX_PEER_TABLE && !self.evict_one(now) {
                break;
            }
            if self.peers.len() >= MAX_PEER_TABLE {
                break;
            }
            self.peers.insert(
                onion.clone(),
                PeerRecord {
                    onion,
                    source: PeerSource::Pex,
                    added_at: now,
                    last_ok: None,
                    last_fail: None,
                    failures: 0,
                    next_ok_after: now,
                },
            );
            added += 1;
        }
        if added > 0 {
            self.persist()?;
        }
        Ok(added)
    }

    pub(crate) fn mark_ok(&mut self, onion: &str) -> Result<(), String> {
        let onion = normalize_onion(onion)?;
        let now = now_secs();
        let Some(peer) = self.peers.get_mut(&onion) else {
            return Ok(());
        };
        peer.last_ok = Some(now);
        peer.failures = 0;
        peer.next_ok_after = now;
        self.persist()
    }

    pub(crate) fn mark_fail(&mut self, onion: &str) -> Result<(), String> {
        let onion = normalize_onion(onion)?;
        let now = now_secs();
        let Some(peer) = self.peers.get_mut(&onion) else {
            return Ok(());
        };
        peer.last_fail = Some(now);
        peer.failures = peer.failures.saturating_add(1);
        let delay = backoff(peer.failures);
        peer.next_ok_after = now.saturating_add(delay.as_secs());
        self.persist()
    }

    /// Peers ready for a warm mesh slot, healthy first, capped at `budget`.
    pub(crate) fn warm_candidates(&self, budget: usize, exclude: &[String]) -> Vec<String> {
        let now = now_secs();
        let budget = budget.clamp(WARM_PEERS_MIN, WARM_PEERS_MAX.max(budget));
        let mut rows: Vec<&PeerRecord> = self
            .peers
            .values()
            .filter(|peer| !exclude.iter().any(|mine| mine == &peer.onion))
            .filter(|peer| peer.is_due(now) && !peer.is_expired(now))
            .collect();
        rows.sort_by(|a, b| {
            b.last_ok
                .cmp(&a.last_ok)
                .then(a.failures.cmp(&b.failures))
                .then(a.onion.cmp(&b.onion))
        });
        rows.into_iter()
            .take(budget)
            .map(|peer| peer.onion.clone())
            .collect()
    }

    /// Up to [`PUSH_PEER_TARGETS`] independent healthy peers for publish push.
    pub(crate) fn push_targets(&self, exclude: &[String]) -> Vec<String> {
        let now = now_secs();
        let mut rows: Vec<&PeerRecord> = self
            .peers
            .values()
            .filter(|peer| !exclude.iter().any(|mine| mine == &peer.onion))
            .filter(|peer| peer.failures == 0 || peer.last_ok.is_some())
            .filter(|peer| peer.is_due(now) && !peer.is_expired(now))
            .collect();
        rows.sort_by(|a, b| {
            b.last_ok
                .cmp(&a.last_ok)
                .then(a.failures.cmp(&b.failures))
                .then(a.onion.cmp(&b.onion))
        });
        rows.into_iter()
            .take(PUSH_PEER_TARGETS)
            .map(|peer| peer.onion.clone())
            .collect()
    }

    /// Advertise a bounded, shuffled-stable slice of the table (excluding self).
    pub(crate) fn advertise(&self, exclude: &[String]) -> Vec<String> {
        let now = now_secs();
        let mut rows: Vec<&PeerRecord> = self
            .peers
            .values()
            .filter(|peer| !exclude.iter().any(|mine| mine == &peer.onion))
            .filter(|peer| !peer.is_expired(now))
            .collect();
        rows.sort_by(|a, b| b.last_ok.cmp(&a.last_ok).then(a.onion.cmp(&b.onion)));
        rows.into_iter()
            .take(MAX_PEX_ADVERTISE)
            .map(|peer| peer.onion.clone())
            .collect()
    }

    fn expire(&mut self, now: u64) {
        let drop: Vec<String> = self
            .peers
            .values()
            .filter(|peer| peer.is_expired(now))
            .map(|peer| peer.onion.clone())
            .collect();
        for onion in drop {
            self.peers.remove(&onion);
        }
    }

    /// Evict the least useful non-bootstrap peer. Returns false if none.
    fn evict_one(&mut self, now: u64) -> bool {
        self.expire(now);
        let victim = self
            .peers
            .values()
            .filter(|peer| matches!(peer.source, PeerSource::Pex))
            .max_by_key(|peer| {
                (
                    peer.failures,
                    std::cmp::Reverse(peer.last_ok.unwrap_or(0)),
                    peer.onion.clone(),
                )
            })
            .map(|peer| peer.onion.clone());
        if let Some(onion) = victim {
            self.peers.remove(&onion);
            true
        } else {
            false
        }
    }

    fn load(&mut self) -> Result<(), Error> {
        let Ok(bytes) = fs::read(&self.path) else {
            return Ok(());
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(());
        };
        let Some(items) = value.get("peers").and_then(Value::as_array) else {
            return Ok(());
        };
        for item in items {
            let Some(onion) = item.get("onion").and_then(Value::as_str) else {
                continue;
            };
            let Ok(onion) = normalize_onion(onion) else {
                continue;
            };
            let source = item
                .get("source")
                .and_then(Value::as_str)
                .and_then(PeerSource::parse)
                .unwrap_or(PeerSource::Pex);
            let added_at = item
                .get("addedAt")
                .and_then(Value::as_u64)
                .unwrap_or_else(now_secs);
            let last_ok = item.get("lastOk").and_then(Value::as_u64);
            let last_fail = item.get("lastFail").and_then(Value::as_u64);
            let failures = item.get("failures").and_then(Value::as_u64).unwrap_or(0) as u32;
            let next_ok_after = item
                .get("nextOkAfter")
                .and_then(Value::as_u64)
                .unwrap_or(added_at);
            self.peers.insert(
                onion.clone(),
                PeerRecord {
                    onion,
                    source,
                    added_at,
                    last_ok,
                    last_fail,
                    failures,
                    next_ok_after,
                },
            );
            if self.peers.len() >= MAX_PEER_TABLE {
                break;
            }
        }
        Ok(())
    }

    fn persist(&self) -> Result<(), String> {
        let peers: Vec<Value> = self
            .peers
            .values()
            .map(|peer| {
                json!({
                    "onion": peer.onion,
                    "source": peer.source.as_str(),
                    "addedAt": peer.added_at,
                    "lastOk": peer.last_ok,
                    "lastFail": peer.last_fail,
                    "failures": peer.failures,
                    "nextOkAfter": peer.next_ok_after,
                })
            })
            .collect();
        let body = json!({ "peers": peers }).to_string();
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, body.as_bytes()).map_err(|err| err.to_string())?;
        fs::rename(&tmp, &self.path).map_err(|err| err.to_string())?;
        Ok(())
    }
}

/// Encode onion list for `QUERY_PEX` body / reply.
pub(crate) fn encode_pex(onions: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for onion in onions.iter().take(MAX_PEX_ADVERTISE) {
        let bytes = onion.as_bytes();
        if bytes.len() > 255 {
            continue;
        }
        out.push(bytes.len() as u8);
        out.extend_from_slice(bytes);
    }
    out
}

/// Decode a `QUERY_PEX` body / reply.
pub(crate) fn parse_pex(body: &[u8]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < body.len() {
        let len = body[at] as usize;
        at += 1;
        if body.len() - at < len {
            return Err("pex list was cut off".into());
        }
        let text =
            std::str::from_utf8(&body[at..at + len]).map_err(|_| "pex onion was not utf8")?;
        at += len;
        if let Ok(onion) = normalize_onion(text) {
            if !out.iter().any(|have| have == &onion) {
                out.push(onion);
            }
        }
        if out.len() >= MAX_PEX_ADVERTISE {
            break;
        }
    }
    Ok(out)
}

pub(crate) fn normalize_onion(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let host = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let host = host.split('/').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    tormail::OnionAddress::parse(host)
        .map(|onion| onion.as_str().to_string())
        .map_err(|err| err.to_string())
}

fn backoff(failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(16);
    let secs = BACKOFF_BASE
        .as_secs()
        .saturating_mul(1u64 << shift)
        .min(BACKOFF_MAX.as_secs());
    Duration::from_secs(secs)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::TempDir;

    fn fake_onion(n: u8) -> String {
        tormail::onion_for_seed(&[n; 32]).to_string()
    }

    #[test]
    fn one_peer_cannot_replace_the_whole_table() {
        let dir = TempDir::new();
        let mut table = PeerTable::open(&dir.0).unwrap();
        for n in 1u8..=8 {
            table
                .upsert_bootstrap(&fake_onion(n), PeerSource::Bootstrap)
                .unwrap();
        }
        assert_eq!(table.len(), 8);
        let flood: Vec<String> = (9u8..=26).map(fake_onion).collect();
        let added = table.ingest_pex(&fake_onion(99), &flood, &[]).unwrap();
        assert!(added <= MAX_PEX_ACCEPT_FROM_ONE);
        assert!(table.len() <= MAX_PEER_TABLE);
        for n in 1u8..=8 {
            assert!(
                table.peers().contains_key(&fake_onion(n)),
                "bootstrap peer {n} must survive a hostile PEX flood"
            );
        }
    }

    #[test]
    fn peer_table_persists_across_restart() {
        let dir = TempDir::new();
        {
            let mut table = PeerTable::open(&dir.0).unwrap();
            table
                .upsert_bootstrap(&fake_onion(1), PeerSource::Bootstrap)
                .unwrap();
            table.mark_ok(&fake_onion(1)).unwrap();
        }
        let table = PeerTable::open(&dir.0).unwrap();
        let peer = table.peers().get(&fake_onion(1)).expect("persisted");
        assert_eq!(peer.source, PeerSource::Bootstrap);
        assert!(peer.last_ok.is_some());
        assert_eq!(peer.failures, 0);
    }

    #[test]
    fn push_targets_cap_at_three_healthy_peers() {
        let dir = TempDir::new();
        let mut table = PeerTable::open(&dir.0).unwrap();
        for n in 1u8..=5 {
            table
                .upsert_bootstrap(&fake_onion(n), PeerSource::Bootstrap)
                .unwrap();
            table.mark_ok(&fake_onion(n)).unwrap();
        }
        let targets = table.push_targets(&[]);
        assert_eq!(targets.len(), PUSH_PEER_TARGETS);
    }

    #[test]
    fn pex_codec_round_trips() {
        let onions = vec![fake_onion(1), fake_onion(2)];
        let encoded = encode_pex(&onions);
        assert_eq!(parse_pex(&encoded).unwrap(), onions);
    }

    #[test]
    fn failure_applies_backoff_before_peer_is_due_again() {
        let dir = TempDir::new();
        let mut table = PeerTable::open(&dir.0).unwrap();
        table
            .upsert_bootstrap(&fake_onion(1), PeerSource::Bootstrap)
            .unwrap();
        table.mark_fail(&fake_onion(1)).unwrap();
        let peer = table.peers().get(&fake_onion(1)).unwrap();
        assert!(peer.failures >= 1);
        assert!(peer.next_ok_after > now_secs().saturating_sub(1));
        assert!(table.warm_candidates(WARM_PEERS_DEFAULT, &[]).is_empty());
    }
}
