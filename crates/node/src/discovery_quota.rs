//! Abuse-resistance policy for free discovery: PoW floors, per-store update
//! budgets, byte quotas, listing caps, and deterministic bounded eviction.
//!
//! These knobs are independent of directory fees, private follows, and
//! `show_store`. A spam flood can burn quotas and get evicted; it cannot
//! widen admission or schedule image replication.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use openbazaar_protocol::{
    PublishingLease, PRODUCTION_DIFFICULTY, PRODUCTION_EPOCH_SECS, TEST_DIFFICULTY, TEST_EPOCH_SECS,
};

use crate::discovery::MAX_DISCOVERED_STORES;

/// Default max listings retained per free-discovered store (below OBCX cap).
pub(crate) const DEFAULT_MAX_LISTINGS_PER_STORE: usize = 512;
/// Default per-store byte budget for store + index + listing metadata.
pub(crate) const DEFAULT_MAX_BYTES_PER_STORE: u64 = 2 * 1024 * 1024;
/// Default global discovery collection budget.
pub(crate) const DEFAULT_MAX_GLOBAL_BYTES: u64 = 512 * 1024 * 1024;
/// Default per-store catalog updates accepted per rolling hour.
pub(crate) const DEFAULT_MAX_UPDATES_PER_HOUR: u32 = 60;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AbusePolicy {
    /// Minimum leading zero bits required on a publishing lease.
    pub min_difficulty: u8,
    pub epoch_secs: u64,
    /// When true, a live lease is required before a new store is admitted.
    pub require_pow: bool,
    pub max_stores: usize,
    pub max_listings_per_store: usize,
    pub max_bytes_per_store: u64,
    pub max_global_bytes: u64,
    pub max_updates_per_hour: u32,
}

impl AbusePolicy {
    /// Production defaults matching `docs/decentralized-discovery.md`.
    pub fn production() -> Self {
        Self {
            min_difficulty: PRODUCTION_DIFFICULTY,
            epoch_secs: PRODUCTION_EPOCH_SECS,
            require_pow: true,
            max_stores: MAX_DISCOVERED_STORES,
            max_listings_per_store: DEFAULT_MAX_LISTINGS_PER_STORE,
            max_bytes_per_store: DEFAULT_MAX_BYTES_PER_STORE,
            max_global_bytes: DEFAULT_MAX_GLOBAL_BYTES,
            max_updates_per_hour: DEFAULT_MAX_UPDATES_PER_HOUR,
        }
    }

    /// Fast PoW + small quotas for unit / abuse tests.
    pub fn test() -> Self {
        Self {
            min_difficulty: TEST_DIFFICULTY,
            epoch_secs: TEST_EPOCH_SECS,
            require_pow: true,
            max_stores: 64,
            max_listings_per_store: 16,
            max_bytes_per_store: 64 * 1024,
            max_global_bytes: 256 * 1024,
            max_updates_per_hour: 8,
        }
    }

    /// Phase 1–3 compatibility: quotas still apply; PoW is not required.
    pub fn permissive() -> Self {
        Self {
            min_difficulty: 0,
            epoch_secs: PRODUCTION_EPOCH_SECS,
            require_pow: false,
            max_stores: MAX_DISCOVERED_STORES,
            max_listings_per_store: DEFAULT_MAX_LISTINGS_PER_STORE,
            max_bytes_per_store: DEFAULT_MAX_BYTES_PER_STORE,
            max_global_bytes: DEFAULT_MAX_GLOBAL_BYTES,
            max_updates_per_hour: DEFAULT_MAX_UPDATES_PER_HOUR,
        }
    }
}

impl Default for AbusePolicy {
    fn default() -> Self {
        Self::permissive()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StoreQuotaState {
    pub bytes: u64,
    pub listings: usize,
    /// Unix-second hour bucket → update count.
    pub updates: BTreeMap<u64, u32>,
    pub lease_expires_at: Option<u64>,
    pub lease_difficulty: u8,
    pub last_sequence: u64,
}

impl StoreQuotaState {
    fn prune_updates(&mut self, now_hour: u64) {
        self.updates.retain(|hour, _| *hour + 1 >= now_hour);
    }

    fn updates_in_window(&self, now_hour: u64) -> u32 {
        self.updates
            .iter()
            .filter(|(hour, _)| **hour + 1 >= now_hour)
            .map(|(_, count)| *count)
            .sum()
    }
}

/// Per-store accounting used by Discovery for quotas and eviction.
#[derive(Clone, Debug, Default)]
pub(crate) struct QuotaTable {
    stores: BTreeMap<[u8; 32], StoreQuotaState>,
    global_bytes: u64,
}

impl QuotaTable {
    pub(crate) fn get(&self, id: &[u8; 32]) -> Option<&StoreQuotaState> {
        self.stores.get(id)
    }

    pub(crate) fn global_bytes(&self) -> u64 {
        self.global_bytes
    }

    pub(crate) fn store_count(&self) -> usize {
        self.stores.len()
    }

    pub(crate) fn note_lease(&mut self, id: [u8; 32], lease: &PublishingLease) {
        let state = self.stores.entry(id).or_default();
        state.lease_expires_at = Some(lease.expires_at);
        state.lease_difficulty = lease.difficulty;
    }

    pub(crate) fn note_sequence(&mut self, id: [u8; 32], sequence: u64) {
        self.stores.entry(id).or_default().last_sequence = sequence;
    }

    /// Reserve `delta` bytes for `id` under `policy`. Returns Err when over quota.
    pub(crate) fn try_add_bytes(
        &mut self,
        id: [u8; 32],
        delta: u64,
        policy: &AbusePolicy,
    ) -> Result<(), String> {
        let state = self.stores.entry(id).or_default();
        let next_store = state.bytes.saturating_add(delta);
        if next_store > policy.max_bytes_per_store {
            return Err("per-store discovery byte quota exceeded".into());
        }
        let next_global = self.global_bytes.saturating_add(delta);
        if next_global > policy.max_global_bytes {
            return Err("global discovery byte quota exceeded".into());
        }
        state.bytes = next_store;
        self.global_bytes = next_global;
        Ok(())
    }

    pub(crate) fn set_listing_count(
        &mut self,
        id: [u8; 32],
        count: usize,
        policy: &AbusePolicy,
    ) -> Result<(), String> {
        if count > policy.max_listings_per_store {
            return Err("per-store listing quota exceeded".into());
        }
        self.stores.entry(id).or_default().listings = count;
        Ok(())
    }

    pub(crate) fn try_record_update(
        &mut self,
        id: [u8; 32],
        now: u64,
        policy: &AbusePolicy,
    ) -> Result<(), String> {
        let now_hour = now / 3600;
        let state = self.stores.entry(id).or_default();
        state.prune_updates(now_hour);
        if state.updates_in_window(now_hour) >= policy.max_updates_per_hour {
            return Err("per-store discovery update budget exceeded".into());
        }
        *state.updates.entry(now_hour).or_insert(0) += 1;
        Ok(())
    }

    pub(crate) fn remove(&mut self, id: &[u8; 32]) {
        if let Some(state) = self.stores.remove(id) {
            self.global_bytes = self.global_bytes.saturating_sub(state.bytes);
        }
    }

    pub(crate) fn adjust_bytes(&mut self, id: &[u8; 32], new_bytes: u64) {
        let Some(state) = self.stores.get_mut(id) else {
            return;
        };
        self.global_bytes = self.global_bytes.saturating_sub(state.bytes);
        state.bytes = new_bytes;
        self.global_bytes = self.global_bytes.saturating_add(new_bytes);
    }
}

/// Deterministic eviction order: expired leases first, then lowest difficulty,
/// then lowest catalog sequence, then lexicographically smallest store id.
pub(crate) fn pick_eviction_victim(
    stores: &BTreeMap<[u8; 32], StoreQuotaState>,
    now: u64,
) -> Option<[u8; 32]> {
    stores
        .iter()
        .min_by(|(id_a, a), (id_b, b)| {
            let expired_a =
                a.lease_expires_at.is_some_and(|exp| now >= exp) || a.lease_expires_at.is_none();
            let expired_b =
                b.lease_expires_at.is_some_and(|exp| now >= exp) || b.lease_expires_at.is_none();
            expired_b
                .cmp(&expired_a)
                .then(a.lease_difficulty.cmp(&b.lease_difficulty))
                .then(a.last_sequence.cmp(&b.last_sequence))
                .then(id_a.cmp(id_b))
        })
        .map(|(id, _)| *id)
}

pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::{
        secret_from_label, PublishingLease, TEST_DIFFICULTY, TEST_EPOCH_SECS,
    };

    #[test]
    fn quotas_reject_oversize_and_update_flood() {
        let policy = AbusePolicy::test();
        let mut table = QuotaTable::default();
        let id = [1u8; 32];
        table
            .try_add_bytes(id, policy.max_bytes_per_store, &policy)
            .unwrap();
        assert!(table.try_add_bytes(id, 1, &policy).is_err());

        let mut table = QuotaTable::default();
        for _ in 0..policy.max_updates_per_hour {
            table.try_record_update(id, 10_000, &policy).unwrap();
        }
        assert!(table.try_record_update(id, 10_000, &policy).is_err());
        // Next hour bucket resets the window.
        table.try_record_update(id, 10_000 + 7200, &policy).unwrap();
    }

    #[test]
    fn eviction_prefers_expired_then_weak_pow() {
        let secret_a = secret_from_label("evict-a");
        let secret_b = secret_from_label("evict-b");
        let lease_a =
            PublishingLease::mint(&secret_a, TEST_DIFFICULTY, TEST_EPOCH_SECS, 1_000).unwrap();
        let lease_b =
            PublishingLease::mint(&secret_b, TEST_DIFFICULTY + 2, TEST_EPOCH_SECS, 1_000).unwrap();
        let id_a = lease_a.store_id;
        let id_b = lease_b.store_id;
        let mut stores = BTreeMap::new();
        stores.insert(
            id_a,
            StoreQuotaState {
                lease_expires_at: Some(lease_a.expires_at),
                lease_difficulty: lease_a.difficulty,
                last_sequence: 5,
                ..Default::default()
            },
        );
        stores.insert(
            id_b,
            StoreQuotaState {
                lease_expires_at: Some(lease_b.expires_at),
                lease_difficulty: lease_b.difficulty,
                last_sequence: 1,
                ..Default::default()
            },
        );
        // Both live: weaker difficulty wins.
        assert_eq!(
            pick_eviction_victim(&stores, lease_a.expires_at - 1),
            Some(id_a)
        );
        // After A expires, A is preferred even with higher sequence.
        assert_eq!(
            pick_eviction_victim(&stores, lease_a.expires_at),
            Some(id_a)
        );
    }
}
