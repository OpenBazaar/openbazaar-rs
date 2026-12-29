//! Free store and listing discovery, separate from directory admission and from
//! private follows.
//!
//! Introductions (and later warm replicas) advertise a compact INV of verified
//! store ids and catalog-index sequences. This module keeps the resulting
//! metadata so [`crate::Node::refresh_market`] can merge it into the local
//! catalog without writing `replicas.obv`, without creating admissions, and
//! without scheduling full HTTP image replication.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use bitcoin::hashes::{sha256, Hash};
use openbazaar_protocol::{Catalog, CatalogIndex, Listing, PublishingLease, Store, StoreId};

use crate::discovery_quota::{
    pick_eviction_victim, unix_now, AbusePolicy, QuotaTable, StoreQuotaState,
};
use crate::Error;

/// Hard cap on discovered stores (Phase 4 adds PoW leases; this is a local bound).
pub(crate) const MAX_DISCOVERED_STORES: usize = 2048;

/// One INV entry: store id, catalog sequence, hash of the encoded `OBCX` (or zeros).
pub(crate) const INV_ENTRY_LEN: usize = 32 + 8 + 32;

#[derive(Clone, Debug)]
pub(crate) struct DiscoveredStore {
    pub store: Store,
    pub index: Option<CatalogIndex>,
    pub listings: BTreeMap<[u8; 32], Listing>,
    pub lease: Option<PublishingLease>,
}

#[derive(Clone, Debug)]
pub(crate) struct InvEntry {
    pub store_id: [u8; 32],
    pub sequence: u64,
    pub index_hash: [u8; 32],
}

/// Verified free-discovery catalog metadata under `data/discovery/`.
pub(crate) struct Discovery {
    dir: PathBuf,
    stores: BTreeMap<[u8; 32], DiscoveredStore>,
    policy: AbusePolicy,
    quotas: QuotaTable,
    blocked: BTreeSet<[u8; 32]>,
}

impl Discovery {
    pub(crate) fn open(dir: &Path) -> Result<Self, Error> {
        Self::open_with_policy(dir, AbusePolicy::permissive())
    }

    pub(crate) fn open_with_policy(dir: &Path, policy: AbusePolicy) -> Result<Self, Error> {
        let dir = dir.join("discovery");
        fs::create_dir_all(dir.join("stores")).map_err(|err| Error::Detail(err.to_string()))?;
        fs::create_dir_all(dir.join("indexes")).map_err(|err| Error::Detail(err.to_string()))?;
        fs::create_dir_all(dir.join("listings")).map_err(|err| Error::Detail(err.to_string()))?;
        fs::create_dir_all(dir.join("leases")).map_err(|err| Error::Detail(err.to_string()))?;
        let mut discovery = Self {
            dir,
            stores: BTreeMap::new(),
            policy,
            quotas: QuotaTable::default(),
            blocked: BTreeSet::new(),
        };
        discovery.load_blocked().map_err(Error::Detail)?;
        discovery.load().map_err(Error::Detail)?;
        discovery.drop_blocked();
        Ok(discovery)
    }

    pub(crate) fn policy(&self) -> &AbusePolicy {
        &self.policy
    }

    pub(crate) fn set_policy(&mut self, policy: AbusePolicy) {
        self.policy = policy;
    }

    pub(crate) fn quotas(&self) -> &QuotaTable {
        &self.quotas
    }

    pub(crate) fn stores(&self) -> &BTreeMap<[u8; 32], DiscoveredStore> {
        &self.stores
    }

    pub(crate) fn get(&self, id: &[u8; 32]) -> Option<&DiscoveredStore> {
        self.stores.get(id)
    }

    pub(crate) fn is_blocked(&self, id: &[u8; 32]) -> bool {
        self.blocked.contains(id)
    }

    /// Remove `ids` from the held set and refuse them from peers until the
    /// operator clears the block file. Ids are 32-byte store keys.
    pub(crate) fn block_stores(&mut self, ids: &[[u8; 32]]) -> Result<(), String> {
        for id in ids {
            self.blocked.insert(*id);
            self.drop_store(id);
        }
        self.save_blocked()
    }

    /// A held store is advertised and shown only while it has a listing and,
    /// when leases are required, a lease that has not expired.
    pub(crate) fn visible(&self, id: &[u8; 32]) -> bool {
        if self.blocked.contains(id) {
            return false;
        }
        let Some(have) = self.stores.get(id) else {
            return false;
        };
        if have.listings.is_empty() {
            return false;
        }
        if !self.policy.require_pow {
            return true;
        }
        let now = unix_now();
        have.lease.as_ref().is_some_and(|lease| {
            lease
                .verify_for(id, self.policy.min_difficulty, now)
                .is_ok()
        })
    }

    /// True when this node should fetch a newer (or first) copy for `entry`.
    /// A store already held without a live lease is fetched again so a renewal
    /// can restore it even when the catalog sequence did not change.
    pub(crate) fn needs(&self, entry: &InvEntry) -> bool {
        match self.stores.get(&entry.store_id) {
            None => true,
            Some(have) => {
                if self.policy.require_pow && self.live_lease(&entry.store_id).is_none() {
                    return true;
                }
                match &have.index {
                    None => entry.sequence > 0 || entry.index_hash != [0u8; 32],
                    Some(index) => {
                        entry.sequence > index.sequence
                            || (entry.sequence == index.sequence
                                && index_hash(index).ok().as_ref() != Some(&entry.index_hash))
                    }
                }
            }
        }
    }

    pub(crate) fn keep_lease(&mut self, lease: PublishingLease) -> Result<(), String> {
        let id = lease.store_id;
        if self.blocked.contains(&id) {
            return Err("that store is blocked".into());
        }
        let now = unix_now();
        lease
            .verify_for(&id, self.policy.min_difficulty, now)
            .map_err(|err| err.to_string())?;
        let bytes = lease.encode().map_err(|err| err.to_string())?;
        atomic(&self.lease_path(&id), &bytes)?;
        self.quotas.note_lease(id, &lease);
        if let Some(have) = self.stores.get_mut(&id) {
            have.lease = Some(lease);
            self.recompute_store_bytes(&id)?;
        }
        Ok(())
    }

    /// Keep a verified store record, optionally binding a publishing lease.
    pub(crate) fn keep_store(&mut self, store: Store) -> Result<(), String> {
        self.keep_store_with_lease(store, None)
    }

    pub(crate) fn keep_store_with_lease(
        &mut self,
        store: Store,
        lease: Option<PublishingLease>,
    ) -> Result<(), String> {
        store.verify().map_err(|err| err.to_string())?;
        let id = *store.id.as_bytes();
        if self.blocked.contains(&id) {
            return Err("that store is blocked".into());
        }
        let new_store = !self.stores.contains_key(&id);
        let effective_lease = self.resolve_lease(id, lease)?;
        if new_store && self.policy.require_pow && effective_lease.is_none() {
            return Err("a valid publishing lease is required for new stores".into());
        }
        if new_store {
            self.ensure_capacity_for_new()?;
        }
        let bytes = store.encode().map_err(|err| err.to_string())?;
        atomic(&self.store_path(&id), &bytes)?;
        if let Some(ref lease) = effective_lease {
            let lease_bytes = lease.encode().map_err(|err| err.to_string())?;
            atomic(&self.lease_path(&id), &lease_bytes)?;
            self.quotas.note_lease(id, lease);
        }
        self.stores
            .entry(id)
            .and_modify(|have| {
                have.store = store.clone();
                if effective_lease.is_some() {
                    have.lease = effective_lease.clone();
                }
            })
            .or_insert(DiscoveredStore {
                store,
                index: None,
                listings: BTreeMap::new(),
                lease: effective_lease,
            });
        self.recompute_store_bytes(&id)?;
        self.enforce_global_byte_cap()?;
        Ok(())
    }

    /// Live lease for `id` from memory or the lease file written by [`Self::keep_lease`].
    /// The own store is often absent from this map, so callers must not require a
    /// discovered-store row before reusing a lease that was already minted.
    pub(crate) fn live_lease(&self, id: &[u8; 32]) -> Option<PublishingLease> {
        self.resolve_lease(*id, None).ok().flatten()
    }

    fn resolve_lease(
        &self,
        id: [u8; 32],
        lease: Option<PublishingLease>,
    ) -> Result<Option<PublishingLease>, String> {
        if let Some(lease) = lease {
            let now = unix_now();
            lease
                .verify_for(&id, self.policy.min_difficulty, now)
                .map_err(|err| err.to_string())?;
            return Ok(Some(lease));
        }
        if let Some(have) = self.stores.get(&id).and_then(|have| have.lease.clone()) {
            let now = unix_now();
            if have
                .verify_for(&id, self.policy.min_difficulty, now)
                .is_ok()
            {
                return Ok(Some(have));
            }
        }
        if let Ok(bytes) = fs::read(self.lease_path(&id)) {
            let Ok(lease) = PublishingLease::decode(&bytes) else {
                return Ok(None);
            };
            let now = unix_now();
            if lease
                .verify_for(&id, self.policy.min_difficulty, now)
                .is_ok()
            {
                return Ok(Some(lease));
            }
        }
        Ok(None)
    }

    pub(crate) fn keep_index(&mut self, index: CatalogIndex) -> Result<(), String> {
        index.verify().map_err(|err| err.to_string())?;
        let id = index.store_id;
        if self.blocked.contains(&id) {
            return Err("that store is blocked".into());
        }
        if !self.stores.contains_key(&id) {
            return Err("that catalog index has no discovered store record".into());
        }
        if self
            .stores
            .get(&id)
            .and_then(|have| have.index.as_ref())
            .is_some_and(|held| index.sequence <= held.sequence)
        {
            return Ok(());
        }
        self.quotas
            .try_record_update(id, unix_now(), &self.policy)?;
        self.quotas.note_sequence(id, index.sequence);
        self.quotas
            .set_listing_count(id, index.listings.len(), &self.policy)?;
        self.retract_absent(&index);
        let bytes = index.encode().map_err(|err| err.to_string())?;
        atomic(&self.index_path(&id), &bytes)?;
        if let Some(have) = self.stores.get_mut(&id) {
            have.index = Some(index);
        }
        self.recompute_store_bytes(&id)?;
        self.enforce_global_byte_cap()?;
        Ok(())
    }

    pub(crate) fn keep_listing(&mut self, listing: Listing) -> Result<(), String> {
        listing.verify().map_err(|err| err.to_string())?;
        let id = *listing.store_id.as_bytes();
        if self.blocked.contains(&id) {
            return Err("that store is blocked".into());
        }
        let hash = *listing
            .content_hash()
            .map_err(|err| err.to_string())?
            .as_bytes();
        {
            let Some(have) = self.stores.get(&id) else {
                return Err("that listing has no discovered store record".into());
            };
            if let Some(index) = &have.index {
                if index.record_digest
                    == have.store.record_digest().map_err(|err| err.to_string())?
                    && index.listings.binary_search(&hash).is_err()
                {
                    return Err("that listing is not in the store's catalog index".into());
                }
            }
        }
        let bytes = listing.encode().map_err(|err| err.to_string())?;
        let path = self.listing_path(&hash);
        atomic(&path, &bytes)?;
        self.stores
            .get_mut(&id)
            .ok_or_else(|| "that listing has no discovered store record".to_string())?
            .listings
            .insert(hash, listing);
        let listing_count = self
            .stores
            .get(&id)
            .map(|have| have.listings.len())
            .unwrap_or(0);
        self.quotas
            .set_listing_count(id, listing_count, &self.policy)?;
        self.recompute_store_bytes(&id)?;
        self.enforce_global_byte_cap()?;
        Ok(())
    }

    /// Keep listings that verify for `id`. Skips bad bytes.
    pub(crate) fn keep_listings(&mut self, id: &[u8; 32], lists: &[Vec<u8>]) -> Result<(), String> {
        for bytes in lists {
            let Ok(listing) = Listing::decode(bytes) else {
                continue;
            };
            if listing.verify().is_err() || listing.store_id.as_bytes() != id {
                continue;
            }
            let _ = self.keep_listing(listing);
        }
        Ok(())
    }

    /// Listing content hashes named by the held index that are not on disk yet.
    pub(crate) fn missing_listing_hashes(&self, id: &[u8; 32]) -> Vec<[u8; 32]> {
        let Some(have) = self.stores.get(id) else {
            return Vec::new();
        };
        let Some(index) = &have.index else {
            return Vec::new();
        };
        index
            .listings
            .iter()
            .copied()
            .filter(|hash| !have.listings.contains_key(hash))
            .collect()
    }

    /// Merge discovered metadata into `catalog`. Does not remove followed,
    /// admitted, own, or demo stores already present.
    pub(crate) fn apply(&self, catalog: &mut Catalog, own: StoreId, keep: impl Fn(&Store) -> bool) {
        for discovered in self.stores.values() {
            let id = discovered.store.id;
            if id == own || keep(&discovered.store) || !self.visible(id.as_bytes()) {
                continue;
            }
            if !catalog.stores.iter().any(|store| store.id == id) {
                catalog.stores.push(discovered.store.clone());
            }
            for listing in discovered.listings.values() {
                if !self.index_keeps(discovered, listing) {
                    continue;
                }
                let hash = listing.content_hash().ok();
                let present = catalog
                    .listings
                    .iter()
                    .any(|have| have.content_hash().ok() == hash);
                if !present {
                    catalog.listings.push(listing.clone());
                }
            }
        }
    }

    fn index_keeps(&self, discovered: &DiscoveredStore, listing: &Listing) -> bool {
        let Some(index) = &discovered.index else {
            return true;
        };
        let Ok(digest) = discovered.store.record_digest() else {
            return true;
        };
        if index.record_digest != digest {
            return true;
        }
        let Ok(hash) = listing.content_hash() else {
            return false;
        };
        index.listings.binary_search(hash.as_bytes()).is_ok()
    }

    fn retract_absent(&mut self, index: &CatalogIndex) {
        let drop = {
            let Some(have) = self.stores.get(&index.store_id) else {
                return;
            };
            let Ok(digest) = have.store.record_digest() else {
                return;
            };
            if index.record_digest != digest {
                return;
            }
            have.listings
                .keys()
                .copied()
                .filter(|hash| index.listings.binary_search(hash).is_err())
                .collect::<Vec<_>>()
        };
        for hash in drop {
            if let Some(have) = self.stores.get_mut(&index.store_id) {
                have.listings.remove(&hash);
            }
            let path = self.listing_path(&hash);
            let _ = fs::remove_file(path);
        }
    }

    fn ensure_capacity_for_new(&mut self) -> Result<(), String> {
        while self.stores.len() >= self.policy.max_stores {
            if !self.evict_one() {
                return Err("discovery store cap exceeded".into());
            }
        }
        Ok(())
    }

    fn enforce_global_byte_cap(&mut self) -> Result<(), String> {
        while self.quotas.global_bytes() > self.policy.max_global_bytes {
            if !self.evict_one() {
                break;
            }
        }
        Ok(())
    }

    fn evict_one(&mut self) -> bool {
        let now = unix_now();
        let mut candidates = BTreeMap::<[u8; 32], StoreQuotaState>::new();
        for id in self.stores.keys() {
            let state = self.quotas.get(id).cloned().unwrap_or_default();
            candidates.insert(*id, state);
        }
        let Some(victim) = pick_eviction_victim(&candidates, now) else {
            return false;
        };
        self.drop_store(&victim);
        true
    }

    fn drop_store(&mut self, id: &[u8; 32]) {
        if let Some(have) = self.stores.remove(id) {
            let _ = fs::remove_file(self.store_path(id));
            let _ = fs::remove_file(self.index_path(id));
            let _ = fs::remove_file(self.lease_path(id));
            for hash in have.listings.keys() {
                let _ = fs::remove_file(self.listing_path(hash));
            }
        }
        self.quotas.remove(id);
    }

    fn recompute_store_bytes(&mut self, id: &[u8; 32]) -> Result<(), String> {
        let Some(have) = self.stores.get(id) else {
            self.quotas.remove(id);
            return Ok(());
        };
        let mut total = have.store.encode().map_err(|err| err.to_string())?.len() as u64;
        if let Some(index) = &have.index {
            total += index.encode().map_err(|err| err.to_string())?.len() as u64;
        }
        for listing in have.listings.values() {
            total += listing.encode().map_err(|err| err.to_string())?.len() as u64;
        }
        if let Some(lease) = &have.lease {
            total += lease.encode().map_err(|err| err.to_string())?.len() as u64;
        }
        self.quotas.adjust_bytes(id, total);
        Ok(())
    }

    fn load_lease(&mut self, id: &[u8; 32]) -> Option<PublishingLease> {
        let bytes = fs::read(self.lease_path(id)).ok()?;
        let lease = PublishingLease::decode(&bytes).ok()?;
        if lease.verify().is_err() {
            return None;
        }
        Some(lease)
    }

    fn blocked_path(&self) -> PathBuf {
        self.dir.join("blocked-stores")
    }

    fn load_blocked(&mut self) -> Result<(), String> {
        let Ok(text) = fs::read_to_string(self.blocked_path()) else {
            return Ok(());
        };
        for line in text.lines() {
            if let Some(id) = parse_store_id(line) {
                self.blocked.insert(id);
            }
        }
        Ok(())
    }

    fn save_blocked(&self) -> Result<(), String> {
        let mut text = String::new();
        for id in &self.blocked {
            text.push_str(&hex(id));
            text.push('\n');
        }
        atomic(&self.blocked_path(), text.as_bytes())
    }

    fn drop_blocked(&mut self) {
        let ids: Vec<[u8; 32]> = self.blocked.iter().copied().collect();
        for id in ids {
            self.drop_store(&id);
        }
    }

    fn load(&mut self) -> Result<(), String> {
        if let Ok(entries) = fs::read_dir(self.dir.join("stores")) {
            for entry in entries.flatten() {
                let Ok(bytes) = fs::read(entry.path()) else {
                    continue;
                };
                let Ok(store) = Store::decode(&bytes) else {
                    continue;
                };
                if store.verify().is_err() {
                    continue;
                }
                let id = *store.id.as_bytes();
                self.stores.insert(
                    id,
                    DiscoveredStore {
                        store,
                        index: None,
                        listings: BTreeMap::new(),
                        lease: None,
                    },
                );
            }
        }
        if let Ok(entries) = fs::read_dir(self.dir.join("leases")) {
            for entry in entries.flatten() {
                let Ok(bytes) = fs::read(entry.path()) else {
                    continue;
                };
                let Ok(lease) = PublishingLease::decode(&bytes) else {
                    continue;
                };
                if lease.verify().is_err() {
                    continue;
                }
                let id = lease.store_id;
                if let Some(have) = self.stores.get_mut(&id) {
                    have.lease = Some(lease.clone());
                }
                self.quotas.note_lease(id, &lease);
            }
        }
        if let Ok(entries) = fs::read_dir(self.dir.join("indexes")) {
            for entry in entries.flatten() {
                let Ok(bytes) = fs::read(entry.path()) else {
                    continue;
                };
                let Ok(index) = CatalogIndex::decode(&bytes) else {
                    continue;
                };
                if index.verify().is_err() {
                    continue;
                }
                if let Some(have) = self.stores.get_mut(&index.store_id) {
                    if have
                        .index
                        .as_ref()
                        .is_some_and(|held| index.sequence <= held.sequence)
                    {
                        continue;
                    }
                    have.index = Some(index);
                }
            }
        }
        if let Ok(entries) = fs::read_dir(self.dir.join("listings")) {
            for entry in entries.flatten() {
                let Ok(bytes) = fs::read(entry.path()) else {
                    continue;
                };
                let Ok(listing) = Listing::decode(&bytes) else {
                    continue;
                };
                if listing.verify().is_err() {
                    continue;
                }
                let Ok(hash) = listing.content_hash() else {
                    continue;
                };
                let id = *listing.store_id.as_bytes();
                if let Some(have) = self.stores.get_mut(&id) {
                    have.listings.insert(*hash.as_bytes(), listing);
                }
            }
        }
        let indexes: Vec<CatalogIndex> = self
            .stores
            .values()
            .filter_map(|have| have.index.clone())
            .collect();
        for index in indexes {
            self.retract_absent(&index);
        }
        self.quotas = QuotaTable::default();
        for id in self.stores.keys().copied().collect::<Vec<_>>() {
            if self
                .stores
                .get(&id)
                .and_then(|have| have.lease.as_ref())
                .is_none()
            {
                if let Some(lease) = self.load_lease(&id) {
                    if let Some(have) = self.stores.get_mut(&id) {
                        have.lease = Some(lease.clone());
                    }
                    self.quotas.note_lease(id, &lease);
                }
            }
            if let Some(have) = self.stores.get(&id) {
                if let Some(index) = &have.index {
                    self.quotas.note_sequence(id, index.sequence);
                    let _ = self
                        .quotas
                        .set_listing_count(id, have.listings.len(), &self.policy);
                }
            }
            self.recompute_store_bytes(&id)?;
        }
        Ok(())
    }

    fn lease_path(&self, id: &[u8; 32]) -> PathBuf {
        self.dir.join("leases").join(hex(id))
    }

    fn store_path(&self, id: &[u8; 32]) -> PathBuf {
        self.dir.join("stores").join(hex(id))
    }

    fn index_path(&self, id: &[u8; 32]) -> PathBuf {
        self.dir.join("indexes").join(hex(id))
    }

    fn listing_path(&self, hash: &[u8; 32]) -> PathBuf {
        self.dir.join("listings").join(hex(hash))
    }
}

/// Build an INV body from verified stores and their highest catalog indexes.
/// When `after` is set, only store ids strictly greater than it are included
/// (bounded pagination cursor).
pub(crate) fn encode_inv<'a>(
    stores: impl IntoIterator<Item = (&'a [u8; 32], Option<&'a CatalogIndex>)>,
) -> Vec<u8> {
    encode_inv_after(stores, &[0u8; 32])
}

/// INV page starting after exclusive lower-bound cursor `after`.
pub(crate) fn encode_inv_after<'a>(
    stores: impl IntoIterator<Item = (&'a [u8; 32], Option<&'a CatalogIndex>)>,
    after: &[u8; 32],
) -> Vec<u8> {
    let mut out = Vec::new();
    for (id, index) in stores {
        if id <= after {
            continue;
        }
        if out.len() + INV_ENTRY_LEN > tormail::MAX_QUERY_LEN {
            break;
        }
        out.extend_from_slice(id);
        match index {
            Some(index) => {
                out.extend_from_slice(&index.sequence.to_le_bytes());
                let hash = index_hash(index).unwrap_or([0u8; 32]);
                out.extend_from_slice(&hash);
            }
            None => {
                out.extend_from_slice(&0u64.to_le_bytes());
                out.extend_from_slice(&[0u8; 32]);
            }
        }
    }
    out
}

/// Record tags in a [`tormail::QUERY_GET_RECORDS`] reply.
pub(crate) const RECORD_LISTING: u8 = 1;
pub(crate) const RECORD_STORE: u8 = 2;
pub(crate) const RECORD_INDEX: u8 = 3;
pub(crate) const RECORD_LEASE: u8 = 4;

/// Encode length-prefixed tagged records for a selective fetch reply.
pub(crate) fn encode_records(records: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (tag, bytes) in records {
        if out.len() + 1 + 4 + bytes.len() > tormail::MAX_QUERY_LEN {
            break;
        }
        let Ok(len) = u32::try_from(bytes.len()) else {
            continue;
        };
        out.push(*tag);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(bytes);
    }
    out
}

/// Parse a [`tormail::QUERY_GET_RECORDS`] reply into `(tag, bytes)` pairs.
pub(crate) fn parse_records(bytes: &[u8]) -> Result<Vec<(u8, Vec<u8>)>, String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes.len() - at < 5 {
            return Err("record list was cut off".into());
        }
        let tag = bytes[at];
        at += 1;
        let len = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4 bytes")) as usize;
        at += 4;
        if len > tormail::MAX_QUERY_LEN || bytes.len() - at < len {
            return Err("record list was cut off".into());
        }
        out.push((tag, bytes[at..at + len].to_vec()));
        at += len;
    }
    Ok(out)
}

/// Parse `GET_RECORDS` request body: concatenated 32-byte hashes.
pub(crate) fn parse_record_hashes(body: &[u8]) -> Result<Vec<[u8; 32]>, String> {
    if body.len() % 32 != 0 {
        return Err("record hash list length must be a multiple of 32".into());
    }
    let mut out = Vec::with_capacity(body.len() / 32);
    let mut at = 0;
    while at < body.len() {
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&body[at..at + 32]);
        out.push(hash);
        at += 32;
    }
    Ok(out)
}

/// Encode desired sequence for [`tormail::QUERY_GET_INDEX`].
pub(crate) fn encode_get_index_body(sequence: u64) -> [u8; 8] {
    sequence.to_le_bytes()
}

pub(crate) fn parse_get_index_body(body: &[u8]) -> Option<u64> {
    if body.len() == 8 {
        Some(u64::from_le_bytes(body.try_into().expect("8 bytes")))
    } else {
        None
    }
}

pub(crate) fn parse_inv(bytes: &[u8]) -> Vec<InvEntry> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + INV_ENTRY_LEN <= bytes.len() {
        let mut store_id = [0u8; 32];
        store_id.copy_from_slice(&bytes[at..at + 32]);
        let sequence = u64::from_le_bytes(bytes[at + 32..at + 40].try_into().expect("8 bytes"));
        let mut index_hash = [0u8; 32];
        index_hash.copy_from_slice(&bytes[at + 40..at + 72]);
        out.push(InvEntry {
            store_id,
            sequence,
            index_hash,
        });
        at += INV_ENTRY_LEN;
    }
    out
}

pub(crate) fn index_hash(index: &CatalogIndex) -> Result<[u8; 32], String> {
    Ok(sha256::Hash::hash(&index.encode().map_err(|err| err.to_string())?).to_byte_array())
}

/// Parse a 64-character store id. Whitespace and `0x` are ignored.
pub(crate) fn parse_store_id(text: &str) -> Option<[u8; 32]> {
    let text = text.trim().trim_start_matches("0x");
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut id = [0u8; 32];
    for (i, chunk) in text.as_bytes().chunks(2).enumerate() {
        let hex = std::str::from_utf8(chunk).ok()?;
        id[i] = u8::from_str_radix(hex, 16).ok()?;
    }
    Some(id)
}

/// Store ids from `OB_BLOCK_STORES` (commas, spaces, or newlines).
pub(crate) fn parse_block_list(text: &str) -> Vec<[u8; 32]> {
    text.split(|c: char| c == ',' || c.is_whitespace())
        .filter_map(parse_store_id)
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|err| err.to_string())?;
    fs::rename(&tmp, path).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::{
        secret_from_label, ContentLabel, ContentRating, DirectPay, ListingKind, StoreDetails,
        StoreProfile,
    };

    fn temp() -> (tempfile_dir::Temp, Discovery) {
        let dir = tempfile_dir::Temp::new();
        let discovery = Discovery::open(&dir.0).unwrap();
        (dir, discovery)
    }

    // Minimal temp dir without pulling harness into this unit module.
    mod tempfile_dir {
        use std::path::PathBuf;
        use std::time::{SystemTime, UNIX_EPOCH};

        pub struct Temp(pub PathBuf);
        impl Temp {
            pub fn new() -> Self {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos();
                let path = std::env::temp_dir().join(format!("ob-discovery-{nanos}"));
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }
        }
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    fn shop(label: &str, name: &str) -> (bitcoin::secp256k1::SecretKey, Store) {
        let secret = secret_from_label(label);
        let store = Store::sign(
            name,
            "Maine",
            DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            ContentRating::General,
            StoreDetails {
                mailbox_key: [4u8; 32],
                onion: format!("{}.onion", "d".repeat(56)),
                moderators: vec![],
                profile: StoreProfile {
                    created_on: 20261219,
                    ..StoreProfile::default()
                },
                accepts_xmr: false,
                accepts_lightning: false,
                accepts_zec: false,
                accepts_bitcoin: true,
            },
            &secret,
        )
        .unwrap();
        (secret, store)
    }

    fn goods(
        store: &Store,
        secret: &bitcoin::secp256k1::SecretKey,
        title: &str,
        price: u64,
    ) -> Listing {
        Listing::sign(
            store.id,
            title,
            "Home",
            price,
            "Maine",
            "A small item.",
            store.name.clone(),
            3,
            20261219,
            false,
            ListingKind::Physical,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            secret,
        )
        .unwrap()
    }

    #[test]
    fn inv_round_trip_and_needs_newer_sequence() {
        let (_dir, mut discovery) = temp();
        let (secret, store) = shop("disc-inv", "Cedar Workshop");
        let listing = goods(&store, &secret, "Cedar spoon", 2_400);
        let hash = *listing.content_hash().unwrap().as_bytes();
        let index = CatalogIndex::sign(
            1,
            20261219,
            store.record_digest().unwrap(),
            vec![hash],
            &secret,
        )
        .unwrap();
        discovery.keep_store(store.clone()).unwrap();
        discovery.keep_index(index.clone()).unwrap();
        discovery.keep_listing(listing).unwrap();

        let body = encode_inv(std::iter::once((store.id.as_bytes(), Some(&index))));
        let parsed = parse_inv(&body);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].store_id, *store.id.as_bytes());
        assert_eq!(parsed[0].sequence, 1);
        assert!(!discovery.needs(&parsed[0]));

        let newer = CatalogIndex::sign(
            2,
            20261219,
            store.record_digest().unwrap(),
            vec![hash],
            &secret,
        )
        .unwrap();
        let entry = InvEntry {
            store_id: *store.id.as_bytes(),
            sequence: 2,
            index_hash: index_hash(&newer).unwrap(),
        };
        assert!(discovery.needs(&entry));
    }

    #[test]
    fn records_round_trip_and_inv_after_cursor() {
        let listing_bytes = b"listing-bytes".to_vec();
        let encoded = encode_records(&[(RECORD_LISTING, listing_bytes.clone())]);
        let parsed = parse_records(&encoded).unwrap();
        assert_eq!(parsed, vec![(RECORD_LISTING, listing_bytes)]);

        let id_a = [1u8; 32];
        let id_b = [2u8; 32];
        let body = encode_inv_after([(&id_a, None), (&id_b, None)], &id_a);
        let parsed = parse_inv(&body);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].store_id, id_b);
    }

    #[test]
    fn apply_merges_without_touching_own_store() {
        let (_dir, mut discovery) = temp();
        let (secret, store) = shop("disc-apply", "Cedar Workshop");
        let listing = goods(&store, &secret, "Cedar spoon", 2_400);
        let hash = *listing.content_hash().unwrap().as_bytes();
        let index = CatalogIndex::sign(
            1,
            20261219,
            store.record_digest().unwrap(),
            vec![hash],
            &secret,
        )
        .unwrap();
        discovery.keep_store(store.clone()).unwrap();
        discovery.keep_index(index).unwrap();
        discovery.keep_listing(listing).unwrap();

        let mut catalog = Catalog {
            stores: vec![],
            moderator: openbazaar_protocol::fixture_catalog().moderator,
            listings: vec![],
        };
        discovery.apply(&mut catalog, StoreId::from_bytes([1u8; 32]), |_| false);
        assert_eq!(catalog.stores.len(), 1);
        assert_eq!(catalog.listings.len(), 1);
        assert_eq!(catalog.listings[0].title, "Cedar spoon");
    }

    fn catalog_with(discovery: &Discovery) -> Catalog {
        let mut catalog = Catalog {
            stores: vec![],
            moderator: openbazaar_protocol::fixture_catalog().moderator,
            listings: vec![],
        };
        discovery.apply(&mut catalog, StoreId::from_bytes([1u8; 32]), |_| false);
        catalog
    }

    #[test]
    fn empty_store_is_held_but_not_shown() {
        let (_dir, mut discovery) = temp();
        let (_secret, store) = shop("disc-empty", "My store");
        discovery.keep_store(store.clone()).unwrap();
        assert!(discovery.get(store.id.as_bytes()).is_some());
        assert!(!discovery.visible(store.id.as_bytes()));
        assert!(catalog_with(&discovery).stores.is_empty());
    }

    #[test]
    fn expired_lease_hides_store_until_renewed_and_after_reload() {
        let dir = tempfile_dir::Temp::new();
        let mut policy = crate::discovery_quota::AbusePolicy::test();
        policy.require_pow = true;
        let mut discovery = Discovery::open_with_policy(&dir.0, policy.clone()).unwrap();
        let (secret, store) = shop("disc-expiry", "Cedar Expiry");
        let listing = goods(&store, &secret, "Cedar spoon", 2_400);
        let hash = *listing.content_hash().unwrap().as_bytes();
        let index = CatalogIndex::sign(
            1,
            20261219,
            store.record_digest().unwrap(),
            vec![hash],
            &secret,
        )
        .unwrap();
        let now = crate::discovery_quota::unix_now();
        let lease = PublishingLease::mint(
            &secret,
            crate::discovery_quota::AbusePolicy::test().min_difficulty,
            openbazaar_protocol::TEST_EPOCH_SECS,
            now,
        )
        .unwrap();
        discovery.keep_lease(lease.clone()).unwrap();
        discovery
            .keep_store_with_lease(store.clone(), Some(lease.clone()))
            .unwrap();
        discovery.keep_index(index).unwrap();
        discovery.keep_listing(listing.clone()).unwrap();
        assert!(discovery.visible(store.id.as_bytes()));

        // A lease minted two epochs ago is already expired. keep_lease refuses
        // it, so the file is what a restart would reload.
        let past = now.saturating_sub(openbazaar_protocol::TEST_EPOCH_SECS.saturating_mul(2));
        let stale = PublishingLease::mint(
            &secret,
            policy.min_difficulty,
            openbazaar_protocol::TEST_EPOCH_SECS,
            past,
        )
        .unwrap();
        assert!(stale.expires_at <= now);
        let path = dir.0.join("discovery").join("leases").join({
            let mut out = String::new();
            for byte in store.id.as_bytes() {
                out.push_str(&format!("{byte:02x}"));
            }
            out
        });
        std::fs::write(&path, stale.encode().unwrap()).unwrap();
        drop(discovery);

        let discovery = Discovery::open_with_policy(&dir.0, policy.clone()).unwrap();
        assert!(discovery.get(store.id.as_bytes()).is_some());
        assert!(!discovery.visible(store.id.as_bytes()));
        assert!(catalog_with(&discovery).stores.is_empty());

        let mut discovery = discovery;
        let renewed = PublishingLease::mint(
            &secret,
            policy.min_difficulty,
            openbazaar_protocol::TEST_EPOCH_SECS,
            crate::discovery_quota::unix_now(),
        )
        .unwrap();
        discovery.keep_lease(renewed).unwrap();
        assert!(discovery.visible(store.id.as_bytes()));
        assert_eq!(catalog_with(&discovery).stores.len(), 1);

        // Same catalog sequence is still fetched while the lease is missing,
        // so a peer that renews can put the store back.
        let entry = InvEntry {
            store_id: *store.id.as_bytes(),
            sequence: 1,
            index_hash: [0u8; 32],
        };
        let mut discovery = discovery;
        discovery.stores.get_mut(store.id.as_bytes()).unwrap().lease = None;
        let _ = std::fs::remove_file(path);
        assert!(discovery.needs(&entry));
        discovery
            .keep_lease(
                PublishingLease::mint(
                    &secret,
                    policy.min_difficulty,
                    openbazaar_protocol::TEST_EPOCH_SECS,
                    crate::discovery_quota::unix_now(),
                )
                .unwrap(),
            )
            .unwrap();
        let held = discovery
            .get(store.id.as_bytes())
            .unwrap()
            .index
            .as_ref()
            .unwrap();
        assert!(!discovery.needs(&InvEntry {
            store_id: *store.id.as_bytes(),
            sequence: 1,
            index_hash: index_hash(held).unwrap(),
        }));
    }

    #[test]
    fn blocked_store_is_removed_and_refused() {
        let dir = tempfile_dir::Temp::new();
        let mut discovery = Discovery::open(&dir.0).unwrap();
        let (secret, store) = shop("disc-block", "Blocked Shop");
        let listing = goods(&store, &secret, "Cedar spoon", 2_400);
        discovery.keep_store(store.clone()).unwrap();
        discovery.keep_listing(listing.clone()).unwrap();
        assert!(discovery.visible(store.id.as_bytes()));

        discovery.block_stores(&[*store.id.as_bytes()]).unwrap();
        assert!(discovery.get(store.id.as_bytes()).is_none());
        assert!(discovery.keep_store(store.clone()).is_err());
        assert!(discovery.keep_listing(listing).is_err());

        let discovery = Discovery::open(&dir.0).unwrap();
        assert!(discovery.is_blocked(store.id.as_bytes()));
        assert!(discovery.get(store.id.as_bytes()).is_none());
    }
}
