//! Directory replication.
//!
//! A peer asks up to three introductions for the head and keeps the highest
//! sequence that verifies under the shipped key and extends the held fee
//! terms ([`crate::directory_head`]). Stores join with an
//! admission, not with a new sequence. Store records are wanted for an
//! admitted or followed id, and for a store the directory's signed admission
//! snapshot names. Listing bodies are wanted for the own store, followed ids,
//! and the 50 stores last opened here. A store's signed catalog index names
//! the listing hashes for its current record; a listing the index leaves out
//! is dropped. A source that is down is skipped. A bad byte does not delete
//! the last good record.
//!
//! Nothing here accepts a client-supplied onion. Add-store takes a store key.
//! The record is kept only when its signature matches that key.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use bitcoin::secp256k1::{Secp256k1, SecretKey};
use openbazaar_protocol::{
    Admission, AdmissionIndex, Catalog, CatalogIndex, Listing, PublishingLease, SeedDocument,
    Store, StoreId, ADMISSION_LEN,
};
use serde_json::{json, Value};

use crate::directory_head::Heads;
use crate::discovery_transport::DirectoryTransport;
use crate::http::{json_body, json_error, local_guard, Client};
use crate::network::NetworkMode;
use crate::orders::OrderError;
use crate::{listing_value, Error, Node};

/// One compiled introduction. A checksum that Arti refuses is "down": the
/// pull skips it and keeps what is already stored.
struct Introduction {
    onion: String,
    transport: Arc<DirectoryTransport>,
}

impl Source for Introduction {
    fn seed_bytes(&self) -> Result<Vec<u8>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_SEED, [0u8; 32])?
            .ok_or_else(|| "introduction has no document".into())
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
            Some(blob) => split_listings(&blob),
            None => Ok(Vec::new()),
        }
    }

    fn admission_bytes(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_ADMISSIONS, *cursor)
    }

    fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_CATALOG_INDEX, *id)
    }

    fn admission_index_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.transport
            .ask(&self.onion, tormail::QUERY_ADMISSION_INDEX, [0u8; 32])
    }

    fn discovery_inv_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.discovery_inv_page(&[0u8; 32])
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

fn submit_record(
    transport: &DirectoryTransport,
    onion: &str,
    kind: u8,
    body: &[u8],
) -> Result<bool, String> {
    transport.submit(onion, kind, body)
}

/// A rejected record or a reply the introduction did answer is not a reason
/// to skip the rest of that introduction's submissions.
fn submission_transport_failed(err: &str) -> bool {
    err != "malformed directory submission reply" && err != "directory submission too large"
}

fn ask(
    transport: &DirectoryTransport,
    onion: &str,
    kind: u8,
    id: [u8; 32],
) -> Result<Option<Vec<u8>>, String> {
    transport.ask(onion, kind, id)
}

/// Split a length-prefixed listing blob. Mesh peers reuse the same codec.
pub(crate) fn split_listings_for_mesh(blob: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    split_listings(blob)
}

fn split_listings(blob: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < blob.len() {
        if blob.len() - at < 4 {
            return Err("listing list was cut off".into());
        }
        let len = u32::from_le_bytes(blob[at..at + 4].try_into().expect("4 bytes")) as usize;
        at += 4;
        if len > 1_048_576 || blob.len() - at < len {
            return Err("listing list was cut off".into());
        }
        out.push(blob[at..at + len].to_vec());
        at += len;
    }
    Ok(out)
}

/// One introduction, or any other place a signed document and records are read from.
pub(crate) trait Source {
    fn seed_bytes(&self) -> Result<Vec<u8>, String>;
    /// The version 3 head. `Ok(None)` means this source does not serve one,
    /// so the pass asks [`Source::seed_bytes`] instead.
    fn head_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String>;
    fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String>;
    /// One page of admissions with store ids greater than `cursor`.
    /// `Ok(None)` means this source has none. An error means it did not answer.
    fn admission_bytes(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        let _ = cursor;
        Ok(None)
    }

    /// The store's signed catalog index. `Ok(None)` means this source has none.
    fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        let _ = id;
        Ok(None)
    }

    /// The directory's signed admission snapshot. `Ok(None)` means this source has none.
    fn admission_index_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }

    /// Compact free-discovery INV. `Ok(None)` means this source does not serve one.
    fn discovery_inv_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.discovery_inv_page(&[0u8; 32])
    }

    /// One page of INV with store ids strictly after `cursor`.
    fn discovery_inv_page(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        let _ = cursor;
        Ok(None)
    }

    /// Catalog index at or above `sequence` when set.
    fn get_index_bytes(
        &self,
        id: &[u8; 32],
        sequence: Option<u64>,
    ) -> Result<Option<Vec<u8>>, String> {
        let _ = sequence;
        self.catalog_index_bytes(id)
    }

    /// Selective listing bodies by content hash.
    fn get_records_bytes(&self, hashes: &[[u8; 32]]) -> Result<Option<Vec<u8>>, String> {
        let _ = hashes;
        Ok(None)
    }

    /// Incremental catch-up from an opaque journal cursor.
    fn journal_since_bytes(&self, cursor: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let _ = cursor;
        Ok(None)
    }
}

const PASS_ATTEMPTS: usize = 3;
const OPENED_CAP: usize = 50;
fn page_cap() -> usize {
    tormail::MAX_QUERY_LEN / ADMISSION_LEN
}

pub(crate) struct Replica {
    dir: PathBuf,
    network: NetworkMode,
    heads: Heads,
    followed: BTreeSet<[u8; 32]>,
    /// Store keys submitted before admissions existed. Not a way to join.
    inbox: BTreeSet<[u8; 32]>,
    admissions: BTreeMap<[u8; 32], Admission>,
    /// Next admission page starts after this store id. Wrapped to zero after a short page.
    cursor: [u8; 32],
    /// A short admission page has been seen, so later passes take one page.
    synced: bool,
    /// Store ids opened on this node, oldest first. The last 50 want listings.
    opened: Vec<[u8; 32]>,
    stores: BTreeMap<[u8; 32], Store>,
    listings: BTreeMap<[u8; 32], Listing>,
    /// Store ids whose admission passed the fee check when the chain was last asked.
    live: BTreeSet<[u8; 32]>,
    /// Highest signed catalog index kept for each store.
    catalog_indexes: BTreeMap<[u8; 32], CatalogIndex>,
    /// Highest signed admission snapshot. Used only when it names the held head.
    admission_index: Option<AdmissionIndex>,
}

/// Where a pull keeps what it fetched. A shared replica is locked for each
/// step and free while a source is asked, so a slow introduction does not
/// hold up a request that reads the replica.
pub(crate) trait Held {
    fn with<T>(&self, step: impl FnOnce(&mut Replica) -> T) -> T;
}

impl Held for Mutex<Replica> {
    fn with<T>(&self, step: impl FnOnce(&mut Replica) -> T) -> T {
        step(&mut self.lock().unwrap_or_else(|err| err.into_inner()))
    }
}

impl Held for RefCell<&mut Replica> {
    fn with<T>(&self, step: impl FnOnce(&mut Replica) -> T) -> T {
        step(&mut self.borrow_mut())
    }
}

impl Replica {
    pub(crate) fn open(dir: &Path, network: NetworkMode) -> Result<Self, Error> {
        let dir = dir.join("directory");
        fs::create_dir_all(dir.join("stores")).map_err(|err| Error::Detail(err.to_string()))?;
        fs::create_dir_all(dir.join("listings")).map_err(|err| Error::Detail(err.to_string()))?;
        fs::create_dir_all(dir.join("admissions")).map_err(|err| Error::Detail(err.to_string()))?;
        fs::create_dir_all(dir.join("indexes")).map_err(|err| Error::Detail(err.to_string()))?;
        let heads = match crate::seeds::document_key(network) {
            Some(key) => Heads::load(&dir, key),
            None => Heads::load_unkeyed(&dir),
        };
        let mut replica = Self {
            heads,
            dir,
            network,
            followed: BTreeSet::new(),
            inbox: BTreeSet::new(),
            admissions: BTreeMap::new(),
            cursor: [0u8; 32],
            synced: false,
            opened: Vec::new(),
            stores: BTreeMap::new(),
            listings: BTreeMap::new(),
            live: BTreeSet::new(),
            catalog_indexes: BTreeMap::new(),
            admission_index: None,
        };
        replica.load().map_err(|err| Error::Detail(err))?;
        Ok(replica)
    }

    pub(crate) fn head(&self) -> Option<SeedDocument> {
        self.heads.document().cloned()
    }

    /// The last head this node refused, with the reason.
    pub(crate) fn head_refused(&self) -> Option<(u64, String)> {
        self.heads.refused().cloned()
    }

    /// Hosts to dial. A saved head supplies its own list. The compiled onions
    /// are only the bootstrap for an empty `document.obsd`.
    pub(crate) fn introduction_hosts(&self) -> Vec<String> {
        match self.heads.document() {
            Some(document) if !document.introductions.is_empty() => document
                .introductions
                .iter()
                .take(openbazaar_protocol::MAX_INTRODUCTIONS)
                .cloned()
                .collect(),
            _ => crate::seeds::introductions(self.network)
                .iter()
                .map(|onion| (*onion).to_string())
                .collect(),
        }
    }

    /// Ask up to three sources for a newer head, then one or more admission
    /// pages, then store records for every admitted or followed id that has
    /// no record yet. An id admitted on an earlier pass is asked again until
    /// its record is kept. Listings are fetched only for the own store,
    /// follows, and recently opened stores, and only when this node does not
    /// already hold one.
    pub(crate) fn pull(
        &mut self,
        sources: &[&dyn Source],
        key: &[u8; 32],
        own: [u8; 32],
    ) -> Result<(), String> {
        self.pull_at(sources, key, own, None)
    }

    /// [`Replica::pull`] with the chain tip, which a head that drops fee terms needs.
    pub(crate) fn pull_at(
        &mut self,
        sources: &[&dyn Source],
        key: &[u8; 32],
        own: [u8; 32],
        tip: Option<u32>,
    ) -> Result<(), String> {
        pull_into(&RefCell::new(self), sources, key, own, tip)
    }

    /// Keep one admission page. `true` asks for the page after it.
    fn keep_admission_page(&mut self, blob: &[u8]) -> Result<bool, String> {
        if blob.len() % ADMISSION_LEN != 0 {
            return Ok(false);
        }
        let count = blob.len() / ADMISSION_LEN;
        let mut last = self.cursor;
        for chunk in blob.chunks(ADMISSION_LEN) {
            if let Some(id) = Admission::peek_store_id(chunk) {
                if id > last {
                    last = id;
                }
            }
            if let Ok(admission) = Admission::decode(chunk) {
                self.insert_admission(admission)?;
            }
        }
        if count < page_cap() {
            self.synced = true;
            self.cursor = [0u8; 32];
            self.save_cursor()?;
            return Ok(false);
        }
        self.cursor = last;
        self.save_cursor()?;
        Ok(!self.synced)
    }

    /// Every admitted, followed, or snapshot-named id with no store file.
    /// A missing record stays wanted on the next pass.
    fn wanted_stores(&self) -> BTreeSet<[u8; 32]> {
        let mut ids: BTreeSet<[u8; 32]> = self
            .admissions
            .keys()
            .chain(self.followed.iter())
            .copied()
            .collect();
        if let Some(index) = self.current_snapshot() {
            ids.extend(index.stores.iter().copied());
        }
        ids.retain(|id| !self.stores.contains_key(id));
        ids
    }

    /// The signed admission snapshot for the head this node holds, or nothing.
    pub(crate) fn admission_record(&self) -> Option<Vec<u8>> {
        self.current_snapshot()?.encode().ok()
    }

    /// Store id and sale URL for each id the current snapshot names. The onion
    /// comes from the store record this node already verified. No listing.
    pub(crate) fn admission_addresses(&self) -> Vec<(String, String)> {
        let Some(index) = self.current_snapshot() else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for id in &index.stores {
            let onion = self
                .stores
                .get(id)
                .and_then(|store| store.details.as_ref())
                .map(|details| details.onion.as_str())
                .unwrap_or("");
            if let Some(url) = sale_url(onion) {
                rows.push((hex(id), url));
            }
        }
        rows
    }

    /// The admission snapshot that accompanies the head this node holds.
    fn current_snapshot(&self) -> Option<&AdmissionIndex> {
        let head = self.heads.document()?;
        self.admission_index
            .as_ref()
            .filter(|index| index.signer == head.signer && index.head_sequence == head.sequence)
    }

    fn snapshot_names(&self, id: &[u8; 32]) -> bool {
        self.current_snapshot()
            .is_some_and(|index| index.stores.binary_search(id).is_ok())
    }

    pub(crate) fn admissions(&self) -> Vec<Admission> {
        self.admissions.values().cloned().collect()
    }

    pub(crate) fn admission_index_sequence(&self) -> u64 {
        self.admission_index
            .as_ref()
            .map_or(0, |index| index.sequence)
    }

    pub(crate) fn admission_state(&self) -> Result<(u64, u64, Vec<[u8; 32]>), String> {
        let head = self.head().ok_or_else(|| {
            "no directory head in data dir; run fetch-seed first or pass --head-sequence"
                .to_string()
        })?;
        let next = self.admission_index_sequence().saturating_add(1);
        let mut stores: Vec<[u8; 32]> = self.admissions().into_iter().map(|a| a.store_id).collect();
        stores.sort();
        stores.dedup();
        Ok((head.sequence, next, stores))
    }

    /// Whether `admission` passed the fee check when the chain was last asked.
    pub(crate) fn is_live(&self, admission: &Admission) -> bool {
        self.live.contains(&admission.store_id)
    }

    pub(crate) fn set_live(&mut self, live: BTreeSet<[u8; 32]>) {
        self.live = live;
    }

    fn holds_listing(&self, id: &[u8; 32]) -> bool {
        self.listings
            .values()
            .any(|listing| listing.store_id.as_bytes() == id)
    }

    /// Listing hashes named by the held catalog index that are not on disk yet.
    fn missing_listing_hashes(&self, id: &[u8; 32]) -> Vec<[u8; 32]> {
        let Some(index) = self.catalog_indexes.get(id) else {
            return Vec::new();
        };
        index
            .listings
            .iter()
            .copied()
            .filter(|hash| !self.listings.contains_key(hash))
            .collect()
    }

    /// Whether this store still needs a listings fetch from introductions.
    fn listing_pull_needed(&self, id: &[u8; 32]) -> bool {
        if self.catalog_indexes.contains_key(id) {
            return !self.missing_listing_hashes(id).is_empty();
        }
        !self.holds_listing(id)
    }

    /// Compact INV over every verified store this replica holds (paid or free).
    pub(crate) fn discovery_inv(&self) -> Vec<u8> {
        self.discovery_inv_after(&[0u8; 32])
    }

    /// INV page with store ids strictly after `after`.
    pub(crate) fn discovery_inv_after(&self, after: &[u8; 32]) -> Vec<u8> {
        crate::discovery::encode_inv_after(
            self.stores
                .keys()
                .map(|id| (id, self.catalog_indexes.get(id))),
            after,
        )
    }

    /// Held catalog index when it meets `min_sequence`.
    pub(crate) fn get_index(
        &self,
        store_id: &[u8; 32],
        min_sequence: Option<u64>,
    ) -> Option<CatalogIndex> {
        let index = self.catalog_indexes.get(store_id)?;
        if let Some(min) = min_sequence {
            if index.sequence < min {
                return None;
            }
        }
        Some(index.clone())
    }

    /// Encode selective listing bodies for the requested content hashes.
    pub(crate) fn get_records(&self, hashes: &[[u8; 32]]) -> Vec<u8> {
        let mut records = Vec::new();
        for hash in hashes {
            if let Some(listing) = self.listings.get(hash) {
                if let Ok(bytes) = listing.encode() {
                    records.push((crate::discovery::RECORD_LISTING, bytes));
                }
            }
        }
        crate::discovery::encode_records(&records)
    }

    fn listing_ids(&self, own: [u8; 32]) -> Vec<[u8; 32]> {
        let mut ids = Vec::new();
        if own != [0u8; 32] {
            ids.push(own);
        }
        for id in &self.followed {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        for id in self.opened.iter().rev().take(OPENED_CAP) {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        for id in self.admissions.keys() {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        if let Some(index) = self.current_snapshot() {
            for id in &index.stores {
                if !ids.contains(id) {
                    ids.push(*id);
                }
            }
        }
        ids
    }

    pub(crate) fn answer(&self, kind: u8, id: &[u8; 32]) -> Option<Vec<u8>> {
        match kind {
            tormail::QUERY_SEED => self.heads.seed_bytes(),
            tormail::QUERY_HEAD => self.heads.head_bytes(),
            tormail::QUERY_STORE => self.stores.get(id)?.encode().ok(),
            tormail::QUERY_CATALOG_INDEX => self
                .catalog_indexes
                .get(id)
                .and_then(|index| index.encode().ok()),
            tormail::QUERY_ADMISSION_INDEX => self
                .admission_index
                .as_ref()
                .and_then(|index| index.encode().ok()),
            tormail::QUERY_ADMISSIONS => Some(self.admission_page(id)),
            tormail::QUERY_INBOX => {
                let mut out = Vec::new();
                for id in &self.inbox {
                    out.extend_from_slice(id);
                }
                Some(out)
            }
            tormail::QUERY_LISTINGS => {
                let mut out = Vec::new();
                for listing in self.listings.values() {
                    if listing.store_id.as_bytes() != id {
                        continue;
                    }
                    let bytes = listing.encode().ok()?;
                    let len = u32::try_from(bytes.len()).ok()?;
                    out.extend_from_slice(&len.to_le_bytes());
                    out.extend_from_slice(&bytes);
                }
                Some(out)
            }
            tormail::QUERY_DISCOVERY_INV => Some(self.discovery_inv_after(id)),
            _ => None,
        }
    }

    pub(crate) fn answer_with_body(&self, kind: u8, id: &[u8; 32], body: &[u8]) -> Option<Vec<u8>> {
        match kind {
            tormail::QUERY_GET_INDEX => {
                let min = crate::discovery::parse_get_index_body(body);
                self.get_index(id, min)
                    .and_then(|index| index.encode().ok())
            }
            tormail::QUERY_GET_RECORDS => {
                let hashes = crate::discovery::parse_record_hashes(body).ok()?;
                Some(self.get_records(&hashes))
            }
            _ => self.answer(kind, id),
        }
    }

    fn admission_page(&self, cursor: &[u8; 32]) -> Vec<u8> {
        let mut out = Vec::new();
        for admission in self
            .admissions
            .values()
            .filter(|admission| admission.store_id > *cursor)
            .take(page_cap())
        {
            if let Ok(bytes) = admission.encode() {
                out.extend_from_slice(&bytes);
            }
        }
        out
    }

    pub(crate) fn follow(&mut self, id: [u8; 32]) -> Result<(), String> {
        if self.followed.insert(id) {
            self.save_followed()?;
        }
        Ok(())
    }

    pub(crate) fn unfollow(&mut self, id: [u8; 32]) -> Result<(), String> {
        if self.followed.remove(&id) {
            self.save_followed()?;
        }
        Ok(())
    }

    pub(crate) fn note_opened(&mut self, id: [u8; 32]) -> Result<(), String> {
        self.opened.retain(|open| open != &id);
        self.opened.push(id);
        if self.opened.len() > OPENED_CAP {
            let drop = self.opened.len() - OPENED_CAP;
            self.opened.drain(..drop);
        }
        self.save_opened()
    }

    /// Keep a verified store. A byte that does not verify leaves the previous record.
    pub(crate) fn accept_store(&mut self, bytes: &[u8]) -> Result<(), String> {
        let store = Store::decode(bytes).map_err(|err| err.to_string())?;
        store.verify().map_err(|err| err.to_string())?;
        self.save_store(&store)
    }

    /// Keep a verified listing. A changed byte, or a listing with no store record, is refused.
    pub(crate) fn accept_listing(&mut self, bytes: &[u8]) -> Result<(), String> {
        let listing = Listing::decode(bytes).map_err(|err| err.to_string())?;
        listing.verify().map_err(|err| err.to_string())?;
        let id = *listing.store_id.as_bytes();
        if !self.stores.contains_key(&id) {
            return Err("that listing has no store record".into());
        }
        let hash = listing.content_hash().map_err(|err| err.to_string())?;
        if !self.index_allows(&id, hash.as_bytes()) {
            return Err("that listing is not in the store's catalog index".into());
        }
        self.save_listing(*hash.as_bytes(), &listing)
    }

    /// Keep a verified admission. A flipped byte or an older block height does
    /// not replace a newer valid admission for the same store.
    pub(crate) fn accept_admission(&mut self, bytes: &[u8]) -> Result<(), String> {
        let admission = Admission::decode(bytes).map_err(|err| err.to_string())?;
        self.insert_admission(admission)
    }

    fn insert_admission(&mut self, admission: Admission) -> Result<(), String> {
        let id = admission.store_id;
        if let Some(held) = self.admissions.get(&id) {
            if admission.height < held.height || *held == admission {
                return Ok(());
            }
        }
        self.admissions.insert(id, admission);
        self.save_admission_file(id)
    }

    /// Keep listings that verify. A listing that does not verify is skipped.
    pub(crate) fn keep_listings(&mut self, id: &[u8; 32], lists: &[Vec<u8>]) -> Result<(), String> {
        for bytes in lists {
            let Ok(listing) = Listing::decode(bytes) else {
                continue;
            };
            if listing.verify().is_err() || listing.store_id.as_bytes() != id {
                continue;
            }
            let Ok(hash) = listing.content_hash() else {
                continue;
            };
            if !self.index_allows(id, hash.as_bytes()) {
                continue;
            }
            self.save_listing(*hash.as_bytes(), &listing)?;
        }
        Ok(())
    }

    /// Keep a catalog index signed by the store it names. A lower sequence stays.
    /// A bad signature is not stored.
    pub(crate) fn accept_catalog_index(&mut self, bytes: &[u8]) -> Result<(), String> {
        let index = CatalogIndex::decode(bytes).map_err(|err| err.to_string())?;
        index.verify().map_err(|err| err.to_string())?;
        self.keep_catalog_index(index)
    }

    fn keep_catalog_index(&mut self, index: CatalogIndex) -> Result<(), String> {
        if self
            .catalog_indexes
            .get(&index.store_id)
            .is_some_and(|held| index.sequence <= held.sequence)
        {
            return Ok(());
        }
        self.retract_absent(&index);
        let bytes = index.encode().map_err(|err| err.to_string())?;
        atomic(&self.index_path(&index.store_id), &bytes)?;
        self.catalog_indexes.insert(index.store_id, index);
        Ok(())
    }

    /// Keep an admission snapshot signed by `key`. A lower sequence stays.
    pub(crate) fn accept_admission_index(
        &mut self,
        bytes: &[u8],
        key: &[u8; 32],
    ) -> Result<(), String> {
        let index = AdmissionIndex::decode(bytes).map_err(|err| err.to_string())?;
        index.verify_signer(key).map_err(|err| err.to_string())?;
        self.keep_admission_index(index)
    }

    fn keep_admission_index(&mut self, index: AdmissionIndex) -> Result<(), String> {
        if self
            .admission_index
            .as_ref()
            .is_some_and(|held| index.sequence <= held.sequence)
        {
            return Ok(());
        }
        let bytes = index.encode().map_err(|err| err.to_string())?;
        atomic(&self.dir.join("admission-index"), &bytes)?;
        self.admission_index = Some(index);
        Ok(())
    }

    /// A listing hash stays when this node has no index for the store, or the
    /// index names a different store record. When the digest matches, a hash
    /// the index leaves out is a retraction.
    fn index_allows(&self, store_id: &[u8; 32], hash: &[u8; 32]) -> bool {
        let Some(index) = self.catalog_indexes.get(store_id) else {
            return true;
        };
        let Some(store) = self.stores.get(store_id) else {
            return true;
        };
        let Ok(digest) = store.record_digest() else {
            return true;
        };
        if index.record_digest != digest {
            return true;
        }
        index.listings.binary_search(hash).is_ok()
    }

    fn index_keeps(&self, listing: &Listing) -> bool {
        let Ok(hash) = listing.content_hash() else {
            return false;
        };
        self.index_allows(listing.store_id.as_bytes(), hash.as_bytes())
    }

    fn retract_absent(&mut self, index: &CatalogIndex) {
        let Some(store) = self.stores.get(&index.store_id) else {
            return;
        };
        let Ok(digest) = store.record_digest() else {
            return;
        };
        if digest != index.record_digest {
            return;
        }
        let stale: Vec<[u8; 32]> = self
            .listings
            .iter()
            .filter(|(hash, listing)| {
                listing.store_id.as_bytes() == &index.store_id
                    && index.listings.binary_search(hash).is_err()
            })
            .map(|(hash, _)| *hash)
            .collect();
        for hash in stale {
            self.listings.remove(&hash);
            let _ = fs::remove_file(self.listing_path(&hash));
        }
    }

    #[cfg(test)]
    pub(crate) fn accept_document(&mut self, bytes: &[u8], key: &[u8; 32]) -> Result<u64, String> {
        self.accept_document_at(bytes, key, None)
    }

    /// Keep a higher sequence signed by `key` whose fee terms extend the held ones.
    pub(crate) fn accept_document_at(
        &mut self,
        bytes: &[u8],
        key: &[u8; 32],
        tip: Option<u32>,
    ) -> Result<u64, String> {
        let document = SeedDocument::decode(bytes).map_err(|err| err.to_string())?;
        document.verify_signer(key).map_err(|err| err.to_string())?;
        self.heads.accept(document, tip)
    }

    /// The signed name is shown when this node follows the id, the admission
    /// still passes `live`, or the directory snapshot names the id and no
    /// admission on file failed `live`. A missing record is not a shop. The
    /// own id is shown from this node's catalog, not here.
    pub(crate) fn show_store(&self, id: &[u8; 32], live: &dyn Fn(&Admission) -> bool) -> bool {
        if !self.stores.contains_key(id) {
            return false;
        }
        if self.followed.contains(id) {
            return true;
        }
        if let Some(admission) = self.admissions.get(id) {
            return live(admission);
        }
        self.snapshot_names(id)
    }

    pub(crate) fn listing_wanted(&self, id: &[u8; 32], own: &[u8; 32]) -> bool {
        id == own
            || self.followed.contains(id)
            || self
                .opened
                .iter()
                .rev()
                .take(OPENED_CAP)
                .any(|open| open == id)
            || self.admissions.contains_key(id)
            || self.snapshot_names(id)
    }

    /// Names whose store record matches, then titles whose listing is held.
    pub(crate) fn search(
        &self,
        query: &str,
        own: &[u8; 32],
        live: &dyn Fn(&Admission) -> bool,
    ) -> (Vec<String>, Vec<String>) {
        let needle = query.trim().to_lowercase();
        let mut names = Vec::new();
        let mut titles = Vec::new();
        if needle.is_empty() {
            return (names, titles);
        }
        for store in self.stores.values() {
            if !self.show_store(store.id.as_bytes(), live) {
                continue;
            }
            let profile = store.details.as_ref().map(|details| &details.profile);
            let about = profile.map(|profile| profile.about.as_str()).unwrap_or("");
            let tagline = profile
                .map(|profile| profile.tagline.as_str())
                .unwrap_or("");
            if [store.name.as_str(), store.region.as_str(), tagline, about]
                .iter()
                .any(|field| field.to_lowercase().contains(&needle))
            {
                names.push(store.name.clone());
            }
        }
        for listing in self.listings.values() {
            let id = listing.store_id.as_bytes();
            if !self.show_store(id, live) || !self.listing_wanted(id, own) {
                continue;
            }
            if listing.title.to_lowercase().contains(&needle)
                || listing.category.to_lowercase().contains(&needle)
            {
                titles.push(listing.title.clone());
            }
        }
        (names, titles)
    }

    /// Put replicated records into `catalog`. `keep` is the own store and demo stores.
    pub(crate) fn apply(
        &self,
        catalog: &mut Catalog,
        own: StoreId,
        keep: impl Fn(&Store) -> bool,
        live: impl Fn(&Admission) -> bool,
    ) {
        let local: BTreeSet<_> = catalog
            .stores
            .iter()
            .filter(|store| keep(store))
            .map(|store| store.id)
            .collect();
        let show = |id: &[u8; 32]| self.show_store(id, &live);
        catalog
            .stores
            .retain(|store| local.contains(&store.id) || show(store.id.as_bytes()));
        catalog.listings.retain(|listing| {
            local.contains(&listing.store_id)
                || (show(listing.store_id.as_bytes())
                    && self.listing_wanted(listing.store_id.as_bytes(), own.as_bytes())
                    && self.index_keeps(listing))
        });
        for store in self.stores.values() {
            if local.contains(&store.id) || !show(store.id.as_bytes()) {
                continue;
            }
            match catalog.stores.iter_mut().find(|have| have.id == store.id) {
                Some(have) => *have = store.clone(),
                None => catalog.stores.push(store.clone()),
            }
        }
        for listing in self.listings.values() {
            if !show(listing.store_id.as_bytes())
                || !self.listing_wanted(listing.store_id.as_bytes(), own.as_bytes())
                || !self.index_keeps(listing)
            {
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

    fn load(&mut self) -> Result<(), String> {
        if let Ok(text) = fs::read_to_string(self.dir.join("followed")) {
            for line in text.lines() {
                if let Some(id) = unhex32(line.trim()) {
                    self.followed.insert(id);
                }
            }
        }
        if let Ok(text) = fs::read_to_string(self.dir.join("inbox")) {
            for line in text.lines() {
                if let Some(id) = unhex32(line.trim()) {
                    self.inbox.insert(id);
                }
            }
        }
        if let Ok(text) = fs::read_to_string(self.dir.join("opened")) {
            for line in text.lines() {
                if let Some(id) = unhex32(line.trim()) {
                    self.opened.push(id);
                }
            }
        }
        if let Ok(text) = fs::read_to_string(self.dir.join("cursor")) {
            let mut lines = text.lines();
            if let Some(id) = lines.next().and_then(unhex32) {
                self.cursor = id;
            }
            self.synced = lines.next().is_some_and(|line| line.trim() == "synced");
        }
        if let Ok(entries) = fs::read_dir(self.dir.join("admissions")) {
            for entry in entries.flatten() {
                let Ok(bytes) = fs::read(entry.path()) else {
                    continue;
                };
                let Ok(admission) = Admission::decode(&bytes) else {
                    continue;
                };
                self.admissions.insert(admission.store_id, admission);
            }
        }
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
                self.stores.insert(*store.id.as_bytes(), store);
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
                self.listings.insert(*hash.as_bytes(), listing);
            }
        }
        if let Ok(bytes) = fs::read(self.dir.join("admission-index")) {
            if let Ok(index) = AdmissionIndex::decode(&bytes) {
                if index.verify().is_ok() {
                    self.admission_index = Some(index);
                }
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
                if self
                    .catalog_indexes
                    .get(&index.store_id)
                    .is_some_and(|held| index.sequence <= held.sequence)
                {
                    continue;
                }
                self.catalog_indexes.insert(index.store_id, index);
            }
        }
        let indexes: Vec<CatalogIndex> = self.catalog_indexes.values().cloned().collect();
        for index in indexes {
            self.retract_absent(&index);
        }
        Ok(())
    }

    fn save_followed(&self) -> Result<(), String> {
        let mut text = String::new();
        for id in &self.followed {
            text.push_str(&hex(id));
            text.push('\n');
        }
        atomic(&self.dir.join("followed"), text.as_bytes())
    }

    fn save_opened(&self) -> Result<(), String> {
        let mut text = String::new();
        for id in &self.opened {
            text.push_str(&hex(id));
            text.push('\n');
        }
        atomic(&self.dir.join("opened"), text.as_bytes())
    }

    fn save_cursor(&self) -> Result<(), String> {
        let mut text = hex(&self.cursor);
        text.push('\n');
        if self.synced {
            text.push_str("synced\n");
        }
        atomic(&self.dir.join("cursor"), text.as_bytes())
    }

    fn save_admission_file(&self, id: [u8; 32]) -> Result<(), String> {
        let Some(admission) = self.admissions.get(&id) else {
            return Ok(());
        };
        let bytes = admission.encode().map_err(|err| err.to_string())?;
        atomic(&self.dir.join("admissions").join(hex(&id)), &bytes)
    }

    fn save_store(&mut self, store: &Store) -> Result<(), String> {
        let bytes = store.encode().map_err(|err| err.to_string())?;
        atomic(&self.store_path(store.id.as_bytes()), &bytes)?;
        self.stores.insert(*store.id.as_bytes(), store.clone());
        Ok(())
    }

    fn save_listing(&mut self, hash: [u8; 32], listing: &Listing) -> Result<(), String> {
        let bytes = listing.encode().map_err(|err| err.to_string())?;
        atomic(&self.listing_path(&hash), &bytes)?;
        self.listings.insert(hash, listing.clone());
        Ok(())
    }

    pub(crate) fn read_outbox(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.dir.join("outbox").join(name)).ok()
    }

    pub(crate) fn write_outbox(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        let outbox = self.dir.join("outbox");
        fs::create_dir_all(&outbox).map_err(|err| err.to_string())?;
        atomic(&outbox.join(name), bytes)
    }

    pub(crate) fn queue_admission(&self, bytes: &[u8]) -> Result<(), String> {
        self.write_outbox("admission", bytes)
    }

    pub(crate) fn queue_store(&self, store: &Store) -> Result<(), String> {
        self.write_outbox("store", &store.encode().map_err(|err| err.to_string())?)
    }

    /// `directory/outbox/store` and `directory/outbox/listing-{hash}`, the bytes
    /// [`Node::flush_outbox`] submits. A later publish overwrites them. Flush
    /// leaves the files in place and submits the store again. A listing is
    /// submitted once.
    fn queue_outbox(&self, store: &Store, listing: &Listing) -> Result<(), String> {
        let hash = listing.content_hash().map_err(|err| err.to_string())?;
        self.queue_store(store)?;
        self.write_outbox(
            &format!("listing-{}", hex(hash.as_bytes())),
            &listing.encode().map_err(|err| err.to_string())?,
        )
    }

    fn store_path(&self, id: &[u8; 32]) -> PathBuf {
        self.dir.join("stores").join(hex(id))
    }

    fn listing_path(&self, hash: &[u8; 32]) -> PathBuf {
        self.dir.join("listings").join(hex(hash))
    }

    fn index_path(&self, id: &[u8; 32]) -> PathBuf {
        self.dir.join("indexes").join(hex(id))
    }

    pub(crate) fn outbox_listings(&self) -> Vec<(String, Vec<u8>)> {
        let Ok(entries) = fs::read_dir(self.dir.join("outbox")) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.starts_with("listing-") || name.ends_with(".sent") {
                    return None;
                }
                let bytes = fs::read(entry.path()).ok()?;
                Some((name, bytes))
            })
            .collect()
    }

    pub(crate) fn listing_was_sent(&self, name: &str) -> bool {
        self.dir
            .join("outbox")
            .join(format!("{name}.sent"))
            .exists()
    }

    pub(crate) fn mark_listing_sent(&self, name: &str) -> Result<(), String> {
        atomic(&self.dir.join("outbox").join(format!("{name}.sent")), b"1")
    }
}

impl Source for Replica {
    fn seed_bytes(&self) -> Result<Vec<u8>, String> {
        self.heads
            .seed_bytes()
            .ok_or_else(|| "no seed document".to_string())
    }

    fn head_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(self.heads.head_bytes())
    }

    fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        match self.stores.get(id) {
            Some(store) => Ok(Some(store.encode().map_err(|err| err.to_string())?)),
            None => Ok(None),
        }
    }

    fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
        self.listings
            .values()
            .filter(|listing| listing.store_id.as_bytes() == id)
            .map(|listing| listing.encode().map_err(|err| err.to_string()))
            .collect()
    }

    fn admission_bytes(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Ok(Some(self.admission_page(cursor)))
    }

    fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        match self.catalog_indexes.get(id) {
            Some(index) => Ok(Some(index.encode().map_err(|err| err.to_string())?)),
            None => Ok(None),
        }
    }

    fn admission_index_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        match &self.admission_index {
            Some(index) => Ok(Some(index.encode().map_err(|err| err.to_string())?)),
            None => Ok(None),
        }
    }

    fn discovery_inv_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.discovery_inv_page(&[0u8; 32])
    }

    fn discovery_inv_page(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Ok(Some(self.discovery_inv_after(cursor)))
    }

    fn get_index_bytes(
        &self,
        id: &[u8; 32],
        sequence: Option<u64>,
    ) -> Result<Option<Vec<u8>>, String> {
        match self.get_index(id, sequence) {
            Some(index) => Ok(Some(index.encode().map_err(|err| err.to_string())?)),
            None => Ok(None),
        }
    }

    fn get_records_bytes(&self, hashes: &[[u8; 32]]) -> Result<Option<Vec<u8>>, String> {
        Ok(Some(self.get_records(hashes)))
    }
}

fn atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes).map_err(|err| err.to_string())?;
    fs::rename(&tmp, path).map_err(|err| err.to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex32(text: &str) -> Option<[u8; 32]> {
    crate::stores::unhex32(text)
}

/// `http://` plus a v3 onion host. Anything else is not a sale destination.
/// One pull into `held`. Every fetch runs with the replica free.
fn pull_into(
    held: &impl Held,
    sources: &[&dyn Source],
    key: &[u8; 32],
    own: [u8; 32],
    tip: Option<u32>,
) -> Result<(), String> {
    let sources = &sources[..sources.len().min(PASS_ATTEMPTS)];
    pull_head(held, sources, key, tip)?;
    pull_admissions(held, sources)?;
    pull_admission_index(held, sources, key)?;
    pull_stores(held, sources)?;
    pull_catalog_indexes(held, sources, own)?;
    pull_wanted_listings(held, sources, own)
}

/// Ask each source for its version 3 head, or its version 2 head when it serves none.
fn pull_head(
    held: &impl Held,
    sources: &[&dyn Source],
    key: &[u8; 32],
    tip: Option<u32>,
) -> Result<(), String> {
    let fetched = sources
        .iter()
        .filter_map(|source| match source.head_bytes() {
            Ok(Some(bytes)) => Some(bytes),
            Ok(None) => source.seed_bytes().ok(),
            Err(_) => None,
        })
        .filter_map(|bytes| SeedDocument::decode(&bytes).ok())
        .filter(|document| document.verify_signer(key).is_ok())
        .collect();
    held.with(|replica| replica.heads.keep(fetched, tip))
}

fn pull_admissions(held: &impl Held, sources: &[&dyn Source]) -> Result<(), String> {
    let pages = if held.with(|replica| replica.synced) {
        1
    } else {
        8
    };
    for _ in 0..pages {
        let cursor = held.with(|replica| replica.cursor);
        let page = sources
            .iter()
            .find_map(|source| source.admission_bytes(&cursor).ok().flatten());
        let Some(blob) = page else { break };
        if !held.with(|replica| replica.keep_admission_page(&blob))? {
            break;
        }
    }
    Ok(())
}

fn pull_admission_index(
    held: &impl Held,
    sources: &[&dyn Source],
    key: &[u8; 32],
) -> Result<(), String> {
    let mut best: Option<AdmissionIndex> = None;
    for source in sources {
        let Ok(Some(bytes)) = source.admission_index_bytes() else {
            continue;
        };
        let Ok(index) = AdmissionIndex::decode(&bytes) else {
            continue;
        };
        if index.verify_signer(key).is_err() {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|held_index| index.sequence > held_index.sequence)
        {
            best = Some(index);
        }
    }
    if let Some(index) = best {
        held.with(|replica| replica.keep_admission_index(index))?;
    }
    Ok(())
}

fn pull_catalog_indexes(
    held: &impl Held,
    sources: &[&dyn Source],
    own: [u8; 32],
) -> Result<(), String> {
    let ids = held.with(|replica| replica.listing_ids(own));
    for id in ids {
        let mut best: Option<CatalogIndex> = None;
        for source in sources {
            let Ok(Some(bytes)) = source.catalog_index_bytes(&id) else {
                continue;
            };
            let Ok(index) = CatalogIndex::decode(&bytes) else {
                continue;
            };
            if index.store_id != id || index.verify().is_err() {
                continue;
            }
            if best
                .as_ref()
                .is_none_or(|held_index| index.sequence > held_index.sequence)
            {
                best = Some(index);
            }
        }
        if let Some(index) = best {
            held.with(|replica| replica.keep_catalog_index(index))?;
        }
    }
    Ok(())
}

fn pull_stores(held: &impl Held, sources: &[&dyn Source]) -> Result<(), String> {
    for id in held.with(|replica| replica.wanted_stores()) {
        for source in sources {
            let Ok(Some(bytes)) = source.store_bytes(&id) else {
                continue;
            };
            if let Ok(store) = Store::decode(&bytes) {
                if store.verify().is_ok() && store.id.as_bytes() == &id {
                    held.with(|replica| replica.save_store(&store))?;
                    break;
                }
            }
        }
    }
    Ok(())
}

fn pull_wanted_listings(
    held: &impl Held,
    sources: &[&dyn Source],
    own: [u8; 32],
) -> Result<(), String> {
    for id in held.with(|replica| replica.listing_ids(own)) {
        if !held.with(|replica| replica.listing_pull_needed(&id)) {
            continue;
        }
        for source in sources {
            let Ok(lists) = source.listing_bytes(&id) else {
                continue;
            };
            let done = held.with(|replica| {
                replica.keep_listings(&id, &lists)?;
                Ok::<bool, String>(!replica.listing_pull_needed(&id))
            })?;
            if done {
                break;
            }
        }
    }
    Ok(())
}

pub(crate) fn sale_url(onion: &str) -> Option<String> {
    let onion = tormail::OnionAddress::parse(onion).ok()?;
    Some(format!("http://{onion}"))
}

/// Listings from the store onion, or from the fallback when that dial fails.
pub(crate) fn listings_after_dial(
    primary: Result<Vec<Vec<u8>>, String>,
    fallback: Result<Vec<Vec<u8>>, String>,
) -> Vec<Vec<u8>> {
    match primary {
        Ok(lists) => lists,
        Err(_) => fallback.unwrap_or_default(),
    }
}

fn names_destination(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, child)| {
            let folded: String = key
                .chars()
                .filter(|ch| ch.is_ascii_alphanumeric())
                .flat_map(|ch| ch.to_lowercase())
                .collect();
            matches!(
                folded.as_str(),
                "onion" | "url" | "uri" | "destination" | "peer"
            ) || names_destination(child)
        }),
        Value::Array(items) => items.iter().any(names_destination),
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            lower.contains("://") || lower.contains(".onion")
        }
        _ => false,
    }
}

impl Node {
    /// Ask each compiled introduction. One that does not answer is skipped.
    pub(crate) fn directory_reply(&self, kind: u8, id: &[u8; 32], body: &[u8]) -> Option<Vec<u8>> {
        if kind == tormail::QUERY_PEX {
            return self.discovery_pex_reply(body);
        }
        if kind == tormail::QUERY_JOURNAL_SINCE {
            return self.discovery_journal_reply(body);
        }
        if kind == tormail::QUERY_GET_INDEX {
            let min = crate::discovery::parse_get_index_body(body);
            if let Ok(replica) = self.seed_replica.lock() {
                if let Some(index) = replica.get_index(id, min) {
                    return index.encode().ok();
                }
            }
            return self.discovery_get_index(id, min);
        }
        if kind == tormail::QUERY_GET_RECORDS {
            let hashes = crate::discovery::parse_record_hashes(body).ok()?;
            let from_replica = self.seed_replica.lock().ok()?.get_records(&hashes);
            let mut records = crate::discovery::parse_records(&from_replica).unwrap_or_default();
            if let Some(extra) = self.discovery_get_records(&hashes) {
                if let Ok(more) = crate::discovery::parse_records(&extra) {
                    for record in more {
                        if !records.iter().any(|have| have == &record) {
                            records.push(record);
                        }
                    }
                }
            }
            return Some(crate::discovery::encode_records(&records));
        }
        if tormail::query_kind_has_body(kind) {
            return self
                .seed_replica
                .lock()
                .ok()?
                .answer_with_body(kind, id, body);
        }
        let from_replica = self.seed_replica.lock().ok()?.answer(kind, id);
        match kind {
            tormail::QUERY_SEED | tormail::QUERY_HEAD => from_replica,
            tormail::QUERY_STORE => {
                if from_replica.is_some() {
                    return from_replica;
                }
                if let Some(bytes) = self
                    .catalog()
                    .stores
                    .iter()
                    .find(|store| store.id.as_bytes() == id)
                    .and_then(|store| store.encode().ok())
                {
                    return Some(bytes);
                }
                self.discovery_store_bytes(id)
            }
            tormail::QUERY_LISTINGS => {
                if from_replica.as_ref().is_some_and(|bytes| !bytes.is_empty()) {
                    return from_replica;
                }
                let catalog = self.catalog();
                let mut out = Vec::new();
                for listing in &catalog.listings {
                    if listing.store_id.as_bytes() != id {
                        continue;
                    }
                    let bytes = listing.encode().ok()?;
                    let len = u32::try_from(bytes.len()).ok()?;
                    out.extend_from_slice(&len.to_le_bytes());
                    out.extend_from_slice(&bytes);
                }
                if !out.is_empty() {
                    return Some(out);
                }
                self.discovery_listing_bytes(id)
            }
            tormail::QUERY_ADMISSIONS
            | tormail::QUERY_INBOX
            | tormail::QUERY_CATALOG_INDEX
            | tormail::QUERY_ADMISSION_INDEX => from_replica,
            tormail::QUERY_DISCOVERY_INV => {
                // Always serve the free-discovery collection. Preferring the seed
                // replica INV shadows mesh-replicated unpaid stores whenever the
                // replica already holds this node's own store (true after boot),
                // so multi-hop peers never see catalog rows that only live in
                // `discovery/` (Seller → Replica A → Replica B → Buyer).
                Some(self.discovery_inv_page_bytes(id))
            }
            _ => None,
        }
    }

    /// Configure the directory operator secret key for automatic `OBAX`
    /// admission snapshot signing. Refuses a key that does not match [`DOCUMENT_KEY`].
    pub fn set_admission_signer(&self, secret_bytes: [u8; 32]) -> Result<(), String> {
        let secret = SecretKey::from_slice(&secret_bytes)
            .map_err(|_| "the admission signing key is not a valid secret key".to_string())?;
        let Some(expected) = crate::seeds::document_key(self.network) else {
            return Err("no shipped directory operator for this network".into());
        };
        if secret.x_only_public_key(&Secp256k1::new()).0.serialize() != *expected {
            return Err(
                "the admission signing key does not match the directory key shipped in this binary"
                    .into(),
            );
        }
        *self
            .admission_signer
            .lock()
            .unwrap_or_else(|err| err.into_inner()) = Some(secret);
        Ok(())
    }

    pub(crate) fn has_admission_signer(&self) -> bool {
        self.admission_signer
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_some()
    }

    /// SOCKS5 proxy for outbound directory queries and submissions, when the
    /// node runs with `--proxy` or `--external-tor`.
    pub(crate) fn directory_proxy(&self) -> Option<String> {
        self.local.egress.proxy.clone().or_else(|| {
            self.remote
                .uses_external_tor()
                .then(|| format!("socks5h://{}", crate::remote::external_tor::DEFAULT_SOCKS))
        })
    }

    /// Shared directory dialer. Opens one Arti client, or reuses the configured SOCKS5 proxy.
    pub(crate) fn directory_transport(&self) -> Result<Arc<DirectoryTransport>, String> {
        if let Some(have) = self.directory_transport.get() {
            return Ok(Arc::clone(have));
        }
        let transport = DirectoryTransport::open(
            &self.data_dir.join("tor-client"),
            self.directory_proxy().as_deref(),
            self.network == crate::NetworkMode::Mainnet,
        )?;
        eprintln!(
            "ob-node: directory transport {:?} arti_opens={}",
            transport.kind(),
            transport.arti_opens()
        );
        let _ = self.directory_transport.set(Arc::clone(&transport));
        Ok(self
            .directory_transport
            .get()
            .map(Arc::clone)
            .unwrap_or(transport))
    }

    /// Wait until this node's sale onion is known, so the first discovery
    /// pass does not dial the introduction this process is about to publish.
    pub(crate) fn wait_for_own_onion(&self, stop: &AtomicBool) {
        let saved = self.data_dir.join("onion.address");
        if !saved.is_file() && !self.remote.onion_configured() {
            return;
        }
        for _ in 0..40 {
            if stop.load(Ordering::Relaxed) || self.remote.services.sale_onion().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(250));
        }
    }

    pub(crate) fn own_onions(&self) -> Vec<String> {
        let mut onions = Vec::new();
        if let Some(onion) = self.advertised_onion() {
            onions.push(onion);
        }
        if let Some(onion) = self.remote.services.sale_onion() {
            if !onions.iter().any(|existing| existing == &onion) {
                onions.push(onion);
            }
        }
        // The sale onion is registered after the first discovery pass. The
        // address saved on the previous start is already this node's own.
        if let Ok(saved) = std::fs::read_to_string(self.data_dir.join("onion.address")) {
            let saved = saved.trim().to_string();
            if !saved.is_empty() && !onions.iter().any(|existing| existing == &saved) {
                onions.push(saved);
            }
        }
        onions
    }

    fn is_introduction(&self) -> bool {
        let own = self.own_onions();
        if own.is_empty() {
            return false;
        }
        let hosts = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .introduction_hosts();
        hosts.iter().any(|host| own.iter().any(|mine| mine == host))
    }

    /// Verify all admissions on-chain and, if the set of live admitted stores
    /// changed (or no `OBAX` snapshot exists yet for the current head), sign
    /// and atomically persist a new `AdmissionIndex` (`OBAX`) with a monotonic
    /// sequence number. Returns `Ok(Some((sequence, encoded_bytes)))` when a
    /// new snapshot was issued.
    pub(crate) fn try_issue_admission_index(&self) -> Result<Option<(u64, Vec<u8>)>, String> {
        let secret = *self
            .admission_signer
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let Some(secret) = secret else {
            return Ok(None);
        };
        let Some(key) = crate::seeds::document_key(self.network) else {
            return Err("no shipped directory operator for this network".into());
        };
        self.try_issue_admission_index_with(&secret, key)
    }

    pub(crate) fn try_issue_admission_index_with(
        &self,
        secret: &SecretKey,
        expected_key: &[u8; 32],
    ) -> Result<Option<(u64, Vec<u8>)>, String> {
        if secret.x_only_public_key(&Secp256k1::new()).0.serialize() != *expected_key {
            return Err("admission signer does not match expected directory key".into());
        }
        let (head, admissions, existing_snapshot_stores) = {
            let replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let head = replica.head();
            let admissions = replica.admissions();
            let existing = replica.current_snapshot().map(|snap| snap.stores.clone());
            (head, admissions, existing)
        };
        let Some(head) = head else {
            return Ok(None);
        };
        if head.signer != *expected_key {
            return Ok(None);
        }
        // Do not wipe a pre-existing non-empty snapshot before any admission
        // records have been pulled, and do not sign an empty snapshot when no
        // admissions have ever been seen.
        if admissions.is_empty() {
            return Ok(None);
        }
        let live_set = crate::admission::verified_live_admissions(
            self.chain.as_ref(),
            self.network,
            &head,
            &admissions,
        )?;
        let mut live_stores: Vec<[u8; 32]> = live_set.iter().copied().collect();
        live_stores.sort();
        // If no existing snapshot and no live stores yet, wait until at least
        // one valid admission is confirmed before issuing seq 1.
        if existing_snapshot_stores.is_none() && live_stores.is_empty() {
            self.seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .set_live(live_set);
            return Ok(None);
        }
        let mut replica = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        replica.set_live(live_set);
        let Some(current_head) = replica.head() else {
            return Ok(None);
        };
        if current_head.sequence != head.sequence || current_head.signer != *expected_key {
            return Ok(None);
        }
        if replica
            .current_snapshot()
            .is_some_and(|snap| snap.stores == live_stores)
        {
            return Ok(None);
        }
        let next_seq = replica.admission_index_sequence().saturating_add(1);
        let index = AdmissionIndex::sign(
            next_seq,
            crate::own_store::today_yyyymmdd(),
            current_head.sequence,
            live_stores,
            secret,
        )
        .map_err(|err| err.to_string())?;
        let bytes = index.encode().map_err(|err| err.to_string())?;
        replica.keep_admission_index(index)?;
        Ok(Some((next_seq, bytes)))
    }

    /// Keep a signed store, listing, admission, or a higher head.
    pub(crate) fn directory_submit(&self, kind: u8, body: &[u8]) -> bool {
        if self.discovery_submit_blocked(kind, body) {
            return false;
        }
        let tip = if kind == tormail::SUBMIT_DOCUMENT {
            self.chain.tip_height().ok()
        } else {
            None
        };
        let accepted = {
            let mut replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            match kind {
                tormail::SUBMIT_STORE => replica.accept_store(body).map(|_| ()),
                tormail::SUBMIT_LISTING => replica.accept_listing(body),
                tormail::SUBMIT_DOCUMENT => match crate::seeds::document_key(self.network) {
                    Some(key) => replica.accept_document_at(body, key, tip).map(|_| ()),
                    None => Err("no shipped directory operator for this network".into()),
                },
                tormail::SUBMIT_ADMISSION => replica.accept_admission(body).map(|_| ()),
                tormail::SUBMIT_CATALOG_INDEX => replica.accept_catalog_index(body),
                tormail::SUBMIT_ADMISSION_INDEX => match crate::seeds::document_key(self.network) {
                    Some(key) => replica.accept_admission_index(body, key),
                    None => Err("no shipped directory operator for this network".into()),
                },
                tormail::SUBMIT_POW_LEASE => Ok(()),
                _ => Err("unknown directory submission".into()),
            }
        };
        if accepted.is_ok() {
            // Free discovery: keep verified store/index/listing metadata without
            // creating follows or admissions, and without scheduling image pulls.
            match self.discovery_observe_submit(kind, body) {
                Ok(changed) => {
                    if changed {
                        // Replica ingest: journal + push fan-out immediately so
                        // warm peers learn without waiting for the next mesh tick.
                        self.relay_discovery_ingest(kind, body);
                    }
                }
                Err(err) => eprintln!("ob-node: discovery: {err}"),
            }
            self.recheck_admissions();
            if matches!(kind, tormail::SUBMIT_ADMISSION | tormail::SUBMIT_DOCUMENT) {
                match self.try_issue_admission_index() {
                    Ok(Some((seq, bytes))) => {
                        eprintln!("ob-node: issued OBAX seq {seq}");
                        self.spawn_propagate_admission_index(seq, bytes);
                    }
                    Ok(None) => {}
                    Err(err) => eprintln!("ob-node: automatic OBAX issuance skipped: {err}"),
                }
            }
            self.refresh_market();
        }
        accepted.is_ok()
    }

    fn discovery_submit_blocked(&self, kind: u8, body: &[u8]) -> bool {
        let id = match kind {
            tormail::SUBMIT_STORE => Store::decode(body).ok().map(|store| *store.id.as_bytes()),
            tormail::SUBMIT_LISTING => Listing::decode(body)
                .ok()
                .map(|listing| *listing.store_id.as_bytes()),
            tormail::SUBMIT_CATALOG_INDEX => {
                CatalogIndex::decode(body).ok().map(|index| index.store_id)
            }
            tormail::SUBMIT_POW_LEASE => PublishingLease::decode(body)
                .ok()
                .map(|lease| lease.store_id),
            _ => None,
        };
        let Some(id) = id else {
            return false;
        };
        self.discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_blocked(&id)
    }

    /// Mirror free catalog submissions into the discovery collection.
    /// Returns `true` when the local discovery set actually changed.
    fn discovery_observe_submit(&self, kind: u8, body: &[u8]) -> Result<bool, String> {
        let mut discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
        match kind {
            tormail::SUBMIT_STORE => {
                let store = Store::decode(body).map_err(|err| err.to_string())?;
                let id = *store.id.as_bytes();
                let before = discovery.get(&id).and_then(|have| have.store.encode().ok());
                discovery.keep_store(store)?;
                Ok(before.as_deref() != Some(body))
            }
            tormail::SUBMIT_CATALOG_INDEX => {
                let index = CatalogIndex::decode(body).map_err(|err| err.to_string())?;
                let id = index.store_id;
                let before = discovery
                    .get(&id)
                    .and_then(|have| have.index.as_ref())
                    .map(|held| held.sequence);
                if before.is_some_and(|seq| index.sequence <= seq) {
                    return Ok(false);
                }
                discovery.keep_index(index)?;
                Ok(true)
            }
            tormail::SUBMIT_LISTING => {
                let listing = Listing::decode(body).map_err(|err| err.to_string())?;
                let id = *listing.store_id.as_bytes();
                let hash = *listing
                    .content_hash()
                    .map_err(|err| err.to_string())?
                    .as_bytes();
                let already = discovery
                    .get(&id)
                    .is_some_and(|have| have.listings.contains_key(&hash));
                if already {
                    return Ok(false);
                }
                discovery.keep_listing(listing)?;
                Ok(true)
            }
            tormail::SUBMIT_POW_LEASE => {
                let lease = PublishingLease::decode(body).map_err(|err| err.to_string())?;
                let id = lease.store_id;
                let before = discovery
                    .live_lease(&id)
                    .and_then(|have| have.encode().ok());
                discovery.keep_lease(lease)?;
                Ok(before.as_deref() != Some(body))
            }
            _ => Ok(false),
        }
    }

    /// Wake mesh / introduction loops so they flush pushes and sync peers now.
    pub(crate) fn nudge_discovery(&self) {
        self.discovery_nudge.store(true, Ordering::Release);
    }

    /// After ingesting a novel store/index/listing from a peer, journal it and
    /// enqueue a push to warm replicas (deduped by content hash), then nudge.
    fn relay_discovery_ingest(&self, kind: u8, body: &[u8]) {
        if !matches!(
            kind,
            tormail::SUBMIT_STORE
                | tormail::SUBMIT_CATALOG_INDEX
                | tormail::SUBMIT_LISTING
                | tormail::SUBMIT_POW_LEASE
        ) {
            return;
        }
        // Journal so reconnecting peers catch up without a full INV.
        if let Err(err) = self.journal_discovery_ingest(kind, body) {
            eprintln!("ob-node: discovery journal relay: {err}");
        }
        let peers = self.discovery_push_peers();
        if peers.is_empty() {
            self.nudge_discovery();
            return;
        }
        let (store, index, listings) = match kind {
            tormail::SUBMIT_STORE => (Some(body.to_vec()), None, Vec::new()),
            tormail::SUBMIT_CATALOG_INDEX => (None, Some(body.to_vec()), Vec::new()),
            tormail::SUBMIT_LISTING => (None, None, vec![body.to_vec()]),
            tormail::SUBMIT_POW_LEASE => {
                // Lease-only: still nudge peers to pull; push queue carries catalog bytes.
                self.nudge_discovery();
                return;
            }
            _ => return,
        };
        {
            let push = self
                .discovery_push
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            for onion in peers {
                if let Err(err) =
                    push.enqueue(&onion, store.clone(), index.clone(), listings.clone())
                {
                    eprintln!("ob-node: discovery relay enqueue {onion}: {err}");
                }
            }
        }
        self.nudge_discovery();
    }

    fn journal_discovery_ingest(&self, kind: u8, body: &[u8]) -> Result<(), String> {
        let discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
        let (store_id, sequence, index_hash, store_changed, changed, retracted) = match kind {
            tormail::SUBMIT_STORE => {
                let store = Store::decode(body).map_err(|err| err.to_string())?;
                let id = *store.id.as_bytes();
                let (sequence, hash) = match discovery.get(&id).and_then(|have| have.index.as_ref())
                {
                    Some(index) => (index.sequence, crate::discovery::index_hash(index)?),
                    None => (0, [0u8; 32]),
                };
                (id, sequence, hash, true, Vec::new(), Vec::new())
            }
            tormail::SUBMIT_CATALOG_INDEX => {
                let index = CatalogIndex::decode(body).map_err(|err| err.to_string())?;
                let hash = crate::discovery::index_hash(&index)?;
                (
                    index.store_id,
                    index.sequence,
                    hash,
                    false,
                    Vec::new(),
                    Vec::new(),
                )
            }
            tormail::SUBMIT_LISTING => {
                let listing = Listing::decode(body).map_err(|err| err.to_string())?;
                let id = *listing.store_id.as_bytes();
                let hash = *listing
                    .content_hash()
                    .map_err(|err| err.to_string())?
                    .as_bytes();
                let (sequence, index_hash) =
                    match discovery.get(&id).and_then(|have| have.index.as_ref()) {
                        Some(index) => (index.sequence, crate::discovery::index_hash(index)?),
                        None => (0, [0u8; 32]),
                    };
                (id, sequence, index_hash, false, vec![hash], Vec::new())
            }
            _ => return Ok(()),
        };
        drop(discovery);
        let mut journal = self
            .discovery_journal
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let _ = journal.append(
            store_id,
            sequence,
            index_hash,
            store_changed,
            changed,
            retracted,
        )?;
        Ok(())
    }

    /// Ask the chain which admissions still pass the fee check. The replica
    /// is free while the chain answers. A request from the shop does not
    /// call this: it reads the answer kept here.
    fn recheck_admissions(&self) {
        let (head, admissions) = {
            let replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            (replica.head(), replica.admissions())
        };
        let live = if self.bitcoin_on() {
            crate::admission::live_admissions(
                self.chain.as_ref(),
                self.network,
                head.as_ref(),
                &admissions,
            )
        } else {
            admissions
                .into_iter()
                .map(|admission| admission.store_id)
                .collect()
        };
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .set_live(live);
    }

    pub(crate) fn refresh_market(&self) {
        // Stores followed by URL and admitted stores replicated over HTTP are
        // kept in `replicas.rs`. Copy them before taking `seed_replica` and
        // `catalog`, matching the lock order in `replicate`. Discovery is
        // metadata-only and must not touch `replicas.obv`.
        let (followed_by_url, admitted_by_url) = {
            let replicas = self.replicas();
            (replicas.served_copies(), replicas.served_admitted_copies())
        };
        let listed_for_curation;
        {
            let replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
            let own = self.own_store;
            let mut catalog = self.catalog.write().unwrap_or_else(|err| err.into_inner());
            replica.apply(
                &mut catalog,
                own,
                |store| store.id == own || crate::demo_secret(store).is_some(),
                |admission| replica.is_live(admission),
            );
            discovery.apply(&mut catalog, own, |store| {
                store.id == own || crate::demo_secret(store).is_some()
            });
            let live = |admission: &Admission| replica.is_live(admission);
            listed_for_curation = replica
                .stores
                .keys()
                .filter(|id| replica.show_store(id, &live))
                .copied()
                .collect::<Vec<_>>();
            for copy in &admitted_by_url {
                if copy.store.id == own || crate::demo_secret(&copy.store).is_some() {
                    continue;
                }
                if catalog.stores.iter().any(|store| store.id == copy.store.id) {
                    crate::replicas::serve_replica(&mut catalog, copy);
                }
            }
            for copy in &followed_by_url {
                if copy.store.id == own || crate::demo_secret(&copy.store).is_some() {
                    continue;
                }
                crate::replicas::serve_replica(&mut catalog, copy);
            }
        }
        let mut curation = self
            .discovery_curation
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(key) = crate::seeds::document_key(self.network) {
            if curation.directories().iter().any(|dir| dir.key == *key) {
                curation.set_listed(*key, listed_for_curation);
            }
        }
    }

    /// Sale URLs (`http://<v3>.onion`) of directory-admitted or followed stores
    /// that this node should replicate over HTTP for fresh listings and media.
    pub(crate) fn admitted_replica_urls(&self) -> Vec<String> {
        let replica = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let live = |admission: &Admission| replica.is_live(admission);
        let own_url = self.own_url().map(str::to_string);
        let reply_url = self.sale_reply_url();
        let mut urls = Vec::new();
        for store in replica.stores.values() {
            if store.id == self.own_store
                || crate::demo_secret(store).is_some()
                || self.store_wallets.contains_key(&store.name)
            {
                continue;
            }
            if !replica.show_store(store.id.as_bytes(), &live) {
                continue;
            }
            let onion = store
                .details
                .as_ref()
                .map(|details| details.onion.as_str())
                .unwrap_or("");
            let Some(url) = sale_url(onion) else { continue };
            if own_url.as_deref() == Some(url.as_str())
                || reply_url.as_deref() == Some(url.as_str())
            {
                continue;
            }
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        urls
    }

    /// Listing hashes in the catalog index when that index names this store's
    /// current record. `None` when there is no index, or the index names a
    /// different record: those listings are not a retraction.
    pub(crate) fn catalog_index_hashes(&self, store: &Store) -> Option<Vec<String>> {
        let replica = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let index = replica.catalog_indexes.get(store.id.as_bytes())?;
        let digest = store.record_digest().ok()?;
        if index.record_digest != digest {
            return None;
        }
        Some(index.listings.iter().map(|hash| hex(hash)).collect())
    }

    /// The own store's signed catalog index, when it names the record served now.
    pub(crate) fn own_catalog_index_record(&self) -> Option<Vec<u8>> {
        let store = self.own_record()?;
        let replica = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let index = replica.catalog_indexes.get(store.id.as_bytes())?;
        if index.record_digest != store.record_digest().ok()? {
            return None;
        }
        index.encode().ok()
    }

    /// The signed admission snapshot, or nothing when this node is not holding one for its head.
    pub(crate) fn public_admission_record(&self) -> Option<Vec<u8>> {
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .admission_record()
    }

    /// Admitted stores as key and address only.
    pub(crate) fn public_admission_addresses(&self) -> Vec<(String, String)> {
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .admission_addresses()
    }

    /// Stores this node shows, by key and name. No onion and no URL.
    /// A followed id with no verified record is not shown as a shop.
    pub(crate) fn directory_value(&self) -> Value {
        let replica = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let live = |admission: &Admission| replica.is_live(admission);
        let mut stores = Vec::new();
        for store in replica.stores.values() {
            let own = store.id == self.own_store;
            if !own && !replica.show_store(store.id.as_bytes(), &live) {
                continue;
            }
            let listings = replica
                .listings
                .values()
                .filter(|listing| {
                    listing.store_id == store.id
                        && replica.listing_wanted(store.id.as_bytes(), self.own_store.as_bytes())
                })
                .count();
            stores.push(json!({
                "storeId": hex(store.id.as_bytes()),
                "name": store.name,
                "listings": listings,
                "added": replica.followed.contains(store.id.as_bytes()),
                "admitted": replica.snapshot_names(store.id.as_bytes()),
            }));
        }
        json!({ "stores": stores })
    }

    pub(crate) fn unfollow_store(&self, id: [u8; 32]) -> Result<(), String> {
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .unfollow(id)?;
        self.refresh_market();
        Ok(())
    }

    /// The sale onion inside a replicated store record, when this node does not play that store.
    pub(crate) fn directory_sale_url(&self, id: &StoreId) -> Option<String> {
        if *id == self.own_store {
            return None;
        }
        let catalog = self.catalog();
        let store = catalog.stores.iter().find(|store| store.id == *id)?;
        if crate::demo_secret(store).is_some() || self.store_wallets.contains_key(&store.name) {
            return None;
        }
        let onion = store
            .details
            .as_ref()
            .map(|details| details.onion.as_str())
            .unwrap_or("");
        sale_url(onion)
    }

    pub(crate) fn run_introductions(&self, stop: &AtomicBool) {
        let mut origin = 0usize;
        let mut pass: usize = 0;
        // Fast ramp on startup (same shape as the mesh), then settle at 60s.
        const INTRO_BOOTSTRAP_SECS: &[u64] = &[2, 5, 10, 20];
        const INTRO_PASS_SECS: u64 = 60;
        self.wait_for_own_onion(stop);
        while !stop.load(Ordering::Relaxed) {
            let sources = self.pass_introductions(origin);
            origin = origin.saturating_add(PASS_ATTEMPTS);
            self.flush_discovery_push();
            for intro in &sources {
                self.catch_up_from_source(&intro.onion, intro);
            }
            self.flush_outbox(&sources);
            let refs: Vec<&dyn Source> =
                sources.iter().map(|source| source as &dyn Source).collect();
            if let Err(err) = self.pull_directory(&refs) {
                eprintln!("ob-node: introduction: {err}");
            }
            match self.try_issue_admission_index() {
                Ok(Some((seq, _))) => {
                    eprintln!("ob-node: issued OBAX seq {seq}");
                    self.refresh_market();
                }
                Ok(None) => {}
                Err(err) => eprintln!("ob-node: automatic OBAX issuance skipped: {err}"),
            }
            self.propagate_admission_index(&sources);
            let wait = INTRO_BOOTSTRAP_SECS
                .get(pass)
                .copied()
                .unwrap_or(INTRO_PASS_SECS);
            pass = pass.saturating_add(1);
            for _ in 0..wait {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                if self.discovery_nudge.swap(false, Ordering::AcqRel) {
                    break;
                }
                thread::sleep(Duration::from_secs(1));
            }
        }
    }

    fn flush_outbox(&self, sources: &[Introduction]) {
        // Free catalog publish is independent of the directory fee. Queue the
        // current store + OBCX even when admission is unpaid or there is no head.
        // Buyers and stores with no listings stay unpublished.
        if self.should_publish_own_store() {
            if let Err(err) = self.queue_catalog_index() {
                eprintln!("ob-node: free catalog: {err}");
            }
        }
        if let Err(err) = self.ensure_own_publishing_lease_blocking() {
            eprintln!("ob-node: publishing lease: {err}");
        }
        if let Err(err) = self.publish_admission() {
            eprintln!("ob-node: directory fee: {err}");
        }
        let (pow_lease, store, admission, catalog_index, listings) = {
            let replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            (
                replica.read_outbox("pow-lease"),
                replica.read_outbox("store"),
                replica.read_outbox("admission"),
                replica.read_outbox("catalog-index"),
                replica.outbox_listings(),
            )
        };
        let publish = self.should_publish_own_store();
        let mut unreachable = std::collections::BTreeSet::new();
        for source in sources {
            if unreachable.contains(&source.onion) {
                continue;
            }
            let mut transport_failed = None;
            for (kind, bytes) in [
                (tormail::SUBMIT_POW_LEASE, pow_lease.as_ref()),
                (tormail::SUBMIT_STORE, store.as_ref()),
                (tormail::SUBMIT_ADMISSION, admission.as_ref()),
                (tormail::SUBMIT_CATALOG_INDEX, catalog_index.as_ref()),
            ] {
                if !publish
                    && matches!(
                        kind,
                        tormail::SUBMIT_POW_LEASE
                            | tormail::SUBMIT_STORE
                            | tormail::SUBMIT_CATALOG_INDEX
                    )
                {
                    continue;
                }
                let Some(bytes) = bytes else { continue };
                match submit_record(&source.transport, &source.onion, kind, bytes) {
                    Ok(true) => {}
                    Ok(false) => eprintln!(
                        "ob-node: introduction {} rejected a directory record. Later records are still sent.",
                        source.onion
                    ),
                    Err(err) if submission_transport_failed(&err) => {
                        transport_failed = Some(err);
                        break;
                    }
                    Err(err) => eprintln!(
                        "ob-node: introduction {} did not keep a directory record: {err}. Later records are still sent.",
                        source.onion
                    ),
                }
            }
            if let Some(err) = transport_failed {
                eprintln!(
                    "ob-node: introduction {} did not answer: {err}. The node keeps serving, and discovery continues with any replica that answers.",
                    source.onion
                );
                unreachable.insert(source.onion.clone());
            }
        }
        for (name, bytes) in &listings {
            if !publish {
                break;
            }
            let already = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .listing_was_sent(name);
            if already {
                continue;
            }
            let mut kept = false;
            for source in sources {
                if unreachable.contains(&source.onion) {
                    continue;
                }
                match submit_record(
                    &source.transport,
                    &source.onion,
                    tormail::SUBMIT_LISTING,
                    bytes,
                ) {
                    Ok(true) => {
                        kept = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(err) if submission_transport_failed(&err) => {
                        unreachable.insert(source.onion.clone());
                    }
                    Err(_) => {}
                }
            }
            if kept {
                let replica = self
                    .seed_replica
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                let _ = replica.mark_listing_sent(name);
            }
        }
    }

    /// Push the current `OBAX` admission snapshot to peer introduction hosts
    /// that have not yet acknowledged this sequence. Runs only on nodes that
    /// sign admissions or are themselves listed as introductions.
    fn propagate_admission_index(&self, sources: &[Introduction]) {
        if !self.has_admission_signer() && !self.is_introduction() {
            return;
        }
        let snapshot = {
            let replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica
                .current_snapshot()
                .and_then(|snap| snap.encode().ok().map(|bytes| (snap.sequence, bytes)))
        };
        let Some((seq, bytes)) = snapshot else {
            return;
        };
        for source in sources {
            let already = self
                .admission_index_pushed
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .get(&source.onion)
                .copied()
                .unwrap_or(0);
            if already >= seq {
                continue;
            }
            match submit_record(
                &source.transport,
                &source.onion,
                tormail::SUBMIT_ADMISSION_INDEX,
                &bytes,
            ) {
                Ok(true) => {
                    self.admission_index_pushed
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .insert(source.onion.clone(), seq);
                    eprintln!("ob-node: propagated OBAX seq {seq} to {}", source.onion);
                }
                Ok(false) => {
                    eprintln!("ob-node: {} rejected OBAX seq {seq}", source.onion);
                }
                Err(err) => {
                    eprintln!(
                        "ob-node: propagate OBAX seq {seq} to {}: {err}",
                        source.onion
                    );
                }
            }
        }
    }

    /// Best-effort asynchronous push of a newly issued `OBAX` snapshot to all
    /// peer introductions so they receive it without waiting for the next
    /// 60-second pass and without blocking the incoming `OBSB` handler.
    fn spawn_propagate_admission_index(&self, seq: u64, bytes: Vec<u8>) {
        if !self.local.introductions {
            return;
        }
        let own = self.own_onions();
        let peers: Vec<String> = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .introduction_hosts()
            .into_iter()
            .filter(|onion| !own.iter().any(|mine| mine == onion))
            .collect();
        if peers.is_empty() {
            return;
        }
        let transport = match self.directory_transport() {
            Ok(transport) => transport,
            Err(err) => {
                eprintln!("ob-node: propagate OBAX seq {seq}: {err}");
                return;
            }
        };
        thread::spawn(move || {
            for onion in peers {
                match submit_record(&transport, &onion, tormail::SUBMIT_ADMISSION_INDEX, &bytes) {
                    Ok(true) => eprintln!("ob-node: propagated OBAX seq {seq} to {onion}"),
                    Ok(false) => eprintln!("ob-node: {onion} rejected OBAX seq {seq}"),
                    Err(err) => eprintln!("ob-node: propagate OBAX seq {seq} to {onion}: {err}"),
                }
            }
        });
    }

    pub(crate) fn pull_directory(&self, sources: &[&dyn Source]) -> Result<(), String> {
        let own = *self.own_store.as_bytes();
        let tip = self.chain.tip_height().ok();
        let Some(key) = crate::seeds::document_key(self.network) else {
            self.recheck_admissions();
            let pull = self.pull_discovery(sources);
            self.refresh_market();
            return pull;
        };
        pull_into(&self.seed_replica, sources, key, own, tip)?;
        self.recheck_admissions();
        let pull = self.pull_discovery(sources);
        self.refresh_market();
        pull
    }

    /// Pull free-discovery metadata only. Mesh peers use this without a directory pass.
    /// Always merges discovery into the catalog, even when some INV entries fail
    /// (e.g. a peer advertises an unpaid store without a live PoW lease).
    pub(crate) fn pull_discovery_only(&self, sources: &[&dyn Source]) -> Result<(), String> {
        let pull = self.pull_discovery(sources);
        self.refresh_market();
        pull
    }

    /// Pull free-discovery INV + missing store/index/listing metadata.
    /// Does not create follows, admissions, or HTTP image replication.
    /// Per-entry failures are logged and skipped so one leaseless INV row cannot
    /// block merging successfully pulled stores into the catalog.
    fn pull_discovery(&self, sources: &[&dyn Source]) -> Result<(), String> {
        let mut best: BTreeMap<[u8; 32], crate::discovery::InvEntry> = BTreeMap::new();
        for source in sources {
            let mut cursor = [0u8; 32];
            loop {
                let Ok(Some(bytes)) = source.discovery_inv_page(&cursor) else {
                    break;
                };
                let page = crate::discovery::parse_inv(&bytes);
                if page.is_empty() {
                    break;
                }
                let last_id = page.last().expect("non-empty page").store_id;
                for entry in page {
                    match best.get(&entry.store_id) {
                        Some(have) if have.sequence >= entry.sequence => {}
                        _ => {
                            best.insert(entry.store_id, entry);
                        }
                    }
                }
                if bytes.len() + crate::discovery::INV_ENTRY_LEN > tormail::MAX_QUERY_LEN {
                    cursor = last_id;
                    continue;
                }
                break;
            }
        }
        let mut first_err: Option<String> = None;
        for entry in best.values() {
            if let Err(err) = self.pull_discovery_entry(sources, entry) {
                eprintln!(
                    "ob-node: discovery mesh: skip store {}: {err}",
                    hex(&entry.store_id)
                );
                first_err.get_or_insert(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn pull_discovery_entry(
        &self,
        sources: &[&dyn Source],
        entry: &crate::discovery::InvEntry,
    ) -> Result<(), String> {
        if entry.store_id == *self.own_store.as_bytes() {
            return Ok(());
        }
        if self
            .discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_blocked(&entry.store_id)
        {
            return Ok(());
        }
        let needed = self
            .discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .needs(entry);
        if !needed {
            return self.pull_missing_listings(sources, &entry.store_id);
        }
        let require_pow = self
            .discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .policy()
            .require_pow;
        if require_pow {
            for source in sources {
                let Ok(Some(bytes)) = source.get_records_bytes(&[entry.store_id]) else {
                    continue;
                };
                let Ok(records) = crate::discovery::parse_records(&bytes) else {
                    continue;
                };
                let mut discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
                for (tag, payload) in records {
                    if tag == crate::discovery::RECORD_LEASE {
                        if let Ok(lease) = PublishingLease::decode(&payload) {
                            let _ = discovery.keep_lease(lease);
                        }
                    }
                }
            }
        }
        let mut got_store = false;
        for source in sources {
            let Ok(Some(bytes)) = source.store_bytes(&entry.store_id) else {
                continue;
            };
            let Ok(store) = Store::decode(&bytes) else {
                continue;
            };
            if store.verify().is_err() || store.id.as_bytes() != &entry.store_id {
                continue;
            }
            self.discovery
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .keep_store(store)?;
            got_store = true;
            break;
        }
        if !got_store {
            return Ok(());
        }
        for source in sources {
            let Ok(Some(bytes)) = source.get_index_bytes(&entry.store_id, Some(entry.sequence))
            else {
                continue;
            };
            let Ok(index) = CatalogIndex::decode(&bytes) else {
                continue;
            };
            if index.store_id != entry.store_id || index.verify().is_err() {
                continue;
            }
            if index.sequence < entry.sequence {
                continue;
            }
            let _ = self
                .discovery
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .keep_index(index);
            break;
        }
        for source in sources {
            let Ok(Some(bytes)) = source.catalog_index_bytes(&entry.store_id) else {
                continue;
            };
            let Ok(index) = CatalogIndex::decode(&bytes) else {
                continue;
            };
            if index.store_id != entry.store_id || index.verify().is_err() {
                continue;
            }
            if index.sequence < entry.sequence {
                continue;
            }
            let _ = self
                .discovery
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .keep_index(index);
            break;
        }
        self.pull_missing_listings(sources, &entry.store_id)
    }

    fn pull_missing_listings(
        &self,
        sources: &[&dyn Source],
        store_id: &[u8; 32],
    ) -> Result<(), String> {
        loop {
            let missing = self
                .discovery
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .missing_listing_hashes(store_id);
            if missing.is_empty() {
                return Ok(());
            }
            let mut used_records = false;
            for source in sources {
                let Ok(Some(bytes)) = source.get_records_bytes(&missing) else {
                    continue;
                };
                if bytes.is_empty() {
                    continue;
                }
                let records = crate::discovery::parse_records(&bytes)?;
                let mut discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
                for (tag, payload) in records {
                    if tag == crate::discovery::RECORD_LISTING {
                        if let Ok(listing) = Listing::decode(&payload) {
                            let _ = discovery.keep_listing(listing);
                        }
                    }
                }
                used_records = true;
                if discovery.missing_listing_hashes(store_id).is_empty() {
                    return Ok(());
                }
            }
            if used_records {
                continue;
            }
            for source in sources {
                let Ok(lists) = source.listing_bytes(store_id) else {
                    continue;
                };
                let mut discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
                discovery.keep_listings(store_id, &lists)?;
                if discovery.missing_listing_hashes(store_id).is_empty()
                    || discovery
                        .get(store_id)
                        .is_some_and(|have| !have.listings.is_empty() && have.index.is_none())
                {
                    return Ok(());
                }
            }
            return Ok(());
        }
    }

    fn discovery_push_peers(&self) -> Vec<String> {
        let own = self.own_onions();
        let from_table = self
            .discovery_peers
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push_targets(&own);
        if !from_table.is_empty() {
            return from_table;
        }
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .introduction_hosts()
            .into_iter()
            .filter(|onion| !own.iter().any(|mine| mine == onion))
            .take(3)
            .collect()
    }

    pub(crate) fn notify_catalog_replicas(
        &self,
        store: &Store,
        index: &CatalogIndex,
        changed_listings: &[Listing],
        retracted: &[[u8; 32]],
        store_changed: bool,
    ) -> Result<(), String> {
        // Kick a background mint when needed; never grind PoW on the HTTP thread.
        if let Err(err) = self.ensure_own_publishing_lease() {
            eprintln!("ob-node: publishing lease: {err}");
        }
        let index_hash = crate::discovery::index_hash(index)?;
        let changed_hashes: Vec<[u8; 32]> = changed_listings
            .iter()
            .filter_map(|listing| listing.content_hash().ok().map(|hash| *hash.as_bytes()))
            .collect();
        {
            let mut journal = self
                .discovery_journal
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let _ = journal.append(
                *store.id.as_bytes(),
                index.sequence,
                index_hash,
                store_changed,
                changed_hashes,
                retracted.to_vec(),
            )?;
        }
        let store_bytes = if store_changed {
            Some(store.encode().map_err(|err| err.to_string())?)
        } else {
            None
        };
        let index_bytes = index.encode().map_err(|err| err.to_string())?;
        let listing_bytes: Vec<Vec<u8>> = changed_listings
            .iter()
            .filter_map(|listing| listing.encode().ok())
            .collect();
        let peers = self.discovery_push_peers();
        let push = self
            .discovery_push
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        for onion in peers {
            push.enqueue(
                &onion,
                store_bytes.clone(),
                Some(index_bytes.clone()),
                listing_bytes.clone(),
            )?;
        }
        // Wake mesh/intro immediately so Tor SUBMIT does not wait for the next tick.
        self.nudge_discovery();
        Ok(())
    }

    pub(crate) fn flush_discovery_push(&self) {
        // Mesh publish must mint the PoW lease even when introductions are off:
        // flush_outbox (which also mints) only runs inside run_introductions.
        if let Err(err) = self.ensure_own_publishing_lease_blocking() {
            eprintln!("ob-node: publishing lease: {err}");
        }
        let transport = match self.directory_transport() {
            Ok(transport) => transport,
            Err(err) => {
                eprintln!("ob-node: discovery push: {err}");
                return;
            }
        };
        let pow_lease = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .read_outbox("pow-lease");
        let due = self
            .discovery_push
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .list_due();
        if due.is_empty() {
            // A held store is hidden when its lease lapses. Catalog sequence
            // does not change on renewal, so resubmit the live lease even when
            // no catalog push is queued. Peers that already hold the store
            // accept the lease and show the store again.
            if self.should_publish_own_store() {
                if let Some(bytes) = pow_lease.as_ref() {
                    for onion in self.discovery_push_peers() {
                        let _ = submit_record(&transport, &onion, tormail::SUBMIT_POW_LEASE, bytes);
                    }
                }
            }
            return;
        }
        // Fan out Tor submits to distinct peers in parallel (bounded by job count,
        // typically ≤3 push targets).
        let results = thread::scope(|scope| {
            let mut handles = Vec::with_capacity(due.len());
            for job in &due {
                let transport = Arc::clone(&transport);
                let pow_lease = pow_lease.clone();
                let id = job.id.clone();
                let onion = job.onion.clone();
                let store = job.store.clone();
                let index = job.index.clone();
                let listings = job.listings.clone();
                handles.push(scope.spawn(move || {
                    let mut ok = true;
                    // Lease before store: keep_store refuses new stores without a live lease.
                    if let Some(bytes) = &pow_lease {
                        ok &= submit_record(&transport, &onion, tormail::SUBMIT_POW_LEASE, bytes)
                            .ok()
                            == Some(true);
                    }
                    if let Some(bytes) = &store {
                        ok &= submit_record(&transport, &onion, tormail::SUBMIT_STORE, bytes).ok()
                            == Some(true);
                    }
                    if let Some(bytes) = &index {
                        ok &=
                            submit_record(&transport, &onion, tormail::SUBMIT_CATALOG_INDEX, bytes)
                                .ok()
                                == Some(true);
                    }
                    for bytes in &listings {
                        ok &= submit_record(&transport, &onion, tormail::SUBMIT_LISTING, bytes)
                            .ok()
                            == Some(true);
                    }
                    (id, ok)
                }));
            }
            handles
                .into_iter()
                .filter_map(|handle| handle.join().ok())
                .collect::<Vec<_>>()
        });
        let queue = self
            .discovery_push
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        for (id, ok) in results {
            if ok {
                let _ = queue.mark_done(&id);
            } else {
                let _ = queue.mark_retry(&id);
            }
        }
    }

    fn catch_up_from_source(&self, peer: &str, source: &dyn Source) {
        self.catch_up_from_named_source(peer, source);
    }

    pub(crate) fn catch_up_from_named_source(&self, peer: &str, source: &dyn Source) {
        let cursor = self
            .discovery_cursors
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(peer)
            .map(|c| c.encode())
            .unwrap_or_default();
        let Ok(Some(reply)) = source.journal_since_bytes(&cursor) else {
            return;
        };
        let Ok(catch_up) = crate::discovery_journal::ChangeJournal::parse_catch_up_reply(&reply)
        else {
            return;
        };
        match catch_up {
            crate::discovery_journal::CatchUp::Expired { .. } => {}
            crate::discovery_journal::CatchUp::Changes { cursor, entries } => {
                for entry in entries {
                    self.apply_discovery_journal_entry(source, &entry);
                }
                let _ = self
                    .discovery_cursors
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .set(peer, &cursor);
            }
        }
    }

    fn apply_discovery_journal_entry(
        &self,
        source: &dyn Source,
        entry: &crate::discovery_journal::JournalEntry,
    ) {
        if entry.store_changed {
            // Lease before store: keep_store refuses new stores without a live lease.
            let require_pow = self
                .discovery
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .policy()
                .require_pow;
            if require_pow {
                if let Ok(Some(bytes)) = source.get_records_bytes(&[entry.store_id]) {
                    if let Ok(records) = crate::discovery::parse_records(&bytes) {
                        let mut discovery =
                            self.discovery.lock().unwrap_or_else(|err| err.into_inner());
                        for (tag, payload) in records {
                            if tag == crate::discovery::RECORD_LEASE {
                                if let Ok(lease) = PublishingLease::decode(&payload) {
                                    let _ = discovery.keep_lease(lease);
                                }
                            }
                        }
                    }
                }
            }
            if let Ok(Some(bytes)) = source.store_bytes(&entry.store_id) {
                if let Ok(store) = Store::decode(&bytes) {
                    if store.verify().is_ok() {
                        let _ = self
                            .discovery
                            .lock()
                            .unwrap_or_else(|err| err.into_inner())
                            .keep_store(store);
                    }
                }
            }
        }
        if let Ok(Some(bytes)) =
            source.get_index_bytes(&entry.store_id, Some(entry.catalog_sequence))
        {
            if let Ok(index) = CatalogIndex::decode(&bytes) {
                if index.verify().is_ok() {
                    let _ = self
                        .discovery
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .keep_index(index);
                }
            }
        }
        if !entry.changed_listings.is_empty() {
            if let Ok(Some(bytes)) = source.get_records_bytes(&entry.changed_listings) {
                if let Ok(records) = crate::discovery::parse_records(&bytes) {
                    let mut discovery =
                        self.discovery.lock().unwrap_or_else(|err| err.into_inner());
                    for (tag, payload) in records {
                        if tag == crate::discovery::RECORD_LISTING {
                            if let Ok(listing) = Listing::decode(&payload) {
                                let _ = discovery.keep_listing(listing);
                            }
                        }
                    }
                }
            }
        }
    }

    fn discovery_journal_reply(&self, body: &[u8]) -> Option<Vec<u8>> {
        let journal = self.discovery_journal.lock().ok()?;
        let catch = journal.since(body).ok()?;
        Some(crate::discovery_journal::ChangeJournal::encode_catch_up_reply(&catch))
    }

    /// INV page over discovery + the own store's catalog index, for nodes that
    /// are not holding introduction replicas of foreign stores.
    /// When PoW leases are required, the own store is advertised only if a live
    /// lease is held — otherwise peers fail `keep_store` and used to abort the
    /// whole mesh pull before `refresh_market`.
    fn discovery_inv_page_bytes(&self, cursor: &[u8; 32]) -> Vec<u8> {
        let discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
        let require_pow = discovery.policy().require_pow;
        let now = crate::discovery_quota::unix_now();
        let min_difficulty = discovery.policy().min_difficulty;
        let mut rows: Vec<([u8; 32], Option<CatalogIndex>)> = discovery
            .stores()
            .iter()
            .filter(|(id, _)| discovery.visible(id))
            .map(|(id, have)| (*id, have.index.clone()))
            .collect();
        if let Some(store) = self.own_record() {
            let id = *store.id.as_bytes();
            if self.should_publish_own_store() && !rows.iter().any(|(have, _)| have == &id) {
                let lease_ok = !require_pow
                    || discovery
                        .live_lease(&id)
                        .is_some_and(|lease| lease.verify_for(&id, min_difficulty, now).is_ok());
                if lease_ok {
                    let index = self
                        .seed_replica
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .catalog_indexes
                        .get(&id)
                        .cloned();
                    rows.push((id, index));
                }
            }
        }
        crate::discovery::encode_inv_after(
            rows.iter().map(|(id, index)| (id, index.as_ref())),
            cursor,
        )
    }

    fn discovery_store_bytes(&self, id: &[u8; 32]) -> Option<Vec<u8>> {
        self.discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(id)
            .and_then(|have| have.store.encode().ok())
    }

    fn discovery_listing_bytes(&self, id: &[u8; 32]) -> Option<Vec<u8>> {
        let discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
        let have = discovery.get(id)?;
        let mut out = Vec::new();
        for listing in have.listings.values() {
            let bytes = listing.encode().ok()?;
            let len = u32::try_from(bytes.len()).ok()?;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&bytes);
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    fn discovery_get_index(&self, id: &[u8; 32], min_sequence: Option<u64>) -> Option<Vec<u8>> {
        let discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
        let index = discovery.get(id)?.index.as_ref()?;
        if let Some(min) = min_sequence {
            if index.sequence < min {
                return None;
            }
        }
        index.encode().ok()
    }

    fn discovery_get_records(&self, hashes: &[[u8; 32]]) -> Option<Vec<u8>> {
        let discovery = self.discovery.lock().unwrap_or_else(|err| err.into_inner());
        let mut records = Vec::new();
        for hash in hashes {
            let mut matched = false;
            for (store_id, have) in discovery.stores() {
                if store_id == hash {
                    if let Some(lease) = &have.lease {
                        if let Ok(bytes) = lease.encode() {
                            records.push((crate::discovery::RECORD_LEASE, bytes));
                        }
                    }
                    matched = true;
                    break;
                }
                if let Some(listing) = have.listings.get(hash) {
                    if let Ok(bytes) = listing.encode() {
                        records.push((crate::discovery::RECORD_LISTING, bytes));
                    }
                    matched = true;
                    break;
                }
            }
            if !matched {
                // Own-store leases live on disk even when the store is not in
                // the discovered-store map, so peers can still fetch RECORD_LEASE.
                if let Some(lease) = discovery.live_lease(hash) {
                    if let Ok(bytes) = lease.encode() {
                        records.push((crate::discovery::RECORD_LEASE, bytes));
                    }
                }
            }
        }
        Some(crate::discovery::encode_records(&records))
    }

    /// Apply a lease finished by a background mint thread, if any.
    fn apply_pending_pow_lease(&self) -> Result<bool, String> {
        let pending = self
            .pending_pow_lease
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .take();
        let Some(lease) = pending else {
            return Ok(false);
        };
        let bytes = lease.encode().map_err(|err| err.to_string())?;
        self.discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .keep_lease(lease)?;
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .write_outbox("pow-lease", &bytes)?;
        self.pow_mint_inflight.store(false, Ordering::Release);
        Ok(true)
    }

    /// Kick / reuse the own publishing lease without grinding PoW on this thread.
    /// HTTP handlers call this so first store creation stays responsive.
    pub(crate) fn ensure_own_publishing_lease(&self) -> Result<(), String> {
        let _ = self.apply_pending_pow_lease()?;
        let policy = self
            .discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .policy()
            .clone();
        if !policy.require_pow {
            return Ok(());
        }
        if !self.should_publish_own_store() {
            return Ok(());
        }
        let Some(secret) = self.own_signing_key() else {
            return Ok(());
        };
        let own_id = *self.own_store.as_bytes();
        let existing = self
            .discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .live_lease(&own_id);
        let renew_before = policy.epoch_secs.saturating_div(4).clamp(60, 24 * 3600);
        let now = crate::discovery_quota::unix_now();
        if let Some(ref lease) = existing {
            if lease.expires_at.saturating_sub(now) > renew_before {
                // keep_lease writes the lease file even when the own store is not in
                // the discovery map. Reuse that lease instead of reminting on every
                // catalog publish (20-bit PoW stalls the single-threaded HTTP server).
                let bytes = lease.encode().map_err(|err| err.to_string())?;
                let replica = self
                    .seed_replica
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                if replica.read_outbox("pow-lease").as_deref() != Some(bytes.as_slice()) {
                    replica.write_outbox("pow-lease", &bytes)?;
                }
                return Ok(());
            }
            // Still live, but close to expiry. Mint the next epoch in the
            // background so the store stays advertised across the boundary.
        }
        if self.pow_mint_inflight.swap(true, Ordering::AcqRel) {
            // Another thread is already grinding; HTTP returns immediately.
            return Ok(());
        }
        let slot = Arc::clone(&self.pending_pow_lease);
        let difficulty = policy.min_difficulty;
        let epoch_secs = policy.epoch_secs;
        let inflight = Arc::clone(&self.pow_mint_inflight);
        let current = existing;
        thread::spawn(move || {
            let now = crate::discovery_quota::unix_now();
            let minted = match current {
                Some(lease) if lease.expires_at > now => {
                    PublishingLease::renew(&secret, difficulty, epoch_secs, &lease)
                }
                _ => PublishingLease::mint(&secret, difficulty, epoch_secs, now),
            };
            match minted {
                Ok(lease) => {
                    *slot.lock().unwrap_or_else(|err| err.into_inner()) = Some(lease);
                }
                Err(err) => {
                    eprintln!("ob-node: publishing lease mint failed: {err}");
                    inflight.store(false, Ordering::Release);
                }
            }
        });
        Ok(())
    }

    /// Wait for a live own publishing lease (mesh / flush / startup pre-mint).
    pub(crate) fn ensure_own_publishing_lease_blocking(&self) -> Result<(), String> {
        self.ensure_own_publishing_lease()?;
        let policy = self
            .discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .policy()
            .clone();
        if !policy.require_pow || !self.should_publish_own_store() {
            return Ok(());
        }
        let own_id = *self.own_store.as_bytes();
        for _ in 0..600 {
            let _ = self.apply_pending_pow_lease()?;
            let have = self
                .discovery
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .live_lease(&own_id)
                .is_some();
            if have {
                return self.ensure_own_publishing_lease();
            }
            if !self.pow_mint_inflight.load(Ordering::Acquire) {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        // Fallback: grind on this (background) thread if the spawn did not finish.
        let Some(secret) = self.own_signing_key() else {
            return Ok(());
        };
        let existing = self
            .discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .live_lease(&own_id);
        let now = crate::discovery_quota::unix_now();
        if existing.is_some() {
            return self.ensure_own_publishing_lease();
        }
        let lease = match existing {
            Some(lease) if lease.expires_at > now => {
                PublishingLease::renew(&secret, policy.min_difficulty, policy.epoch_secs, &lease)
            }
            _ => PublishingLease::mint(&secret, policy.min_difficulty, policy.epoch_secs, now),
        }
        .map_err(|err| err.to_string())?;
        let bytes = lease.encode().map_err(|err| err.to_string())?;
        self.discovery
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .keep_lease(lease)?;
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .write_outbox("pow-lease", &bytes)?;
        self.pow_mint_inflight.store(false, Ordering::Release);
        Ok(())
    }

    /// Cheap catalog fingerprint for UI live-update checks (`GET /catalog/revision`).
    pub(crate) fn catalog_revision(&self) -> String {
        use bitcoin::hashes::{sha256, Hash, HashEngine};
        use bitcoin::hex::DisplayHex;
        let catalog = self.catalog();
        let mut engine = sha256::Hash::engine();
        engine.input(&(catalog.stores.len() as u64).to_le_bytes());
        engine.input(&(catalog.listings.len() as u64).to_le_bytes());
        for store in &catalog.stores {
            engine.input(store.id.as_bytes());
            if let Ok(digest) = store.record_digest() {
                engine.input(&digest);
            }
        }
        let mut listing_hashes: Vec<[u8; 32]> = catalog
            .listings
            .iter()
            .filter_map(|listing| listing.content_hash().ok().map(|hash| *hash.as_bytes()))
            .collect();
        listing_hashes.sort_unstable();
        for hash in listing_hashes {
            engine.input(&hash);
        }
        sha256::Hash::from_engine(engine)
            .as_byte_array()
            .to_lower_hex_string()
    }

    /// Follow a store. A record this node already holds goes back in the shop
    /// now, so a store unfollowed and followed again opens without a 404.
    pub(crate) fn follow_store(&self, id: [u8; 32]) -> Result<(), String> {
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .follow(id)?;
        self.refresh_market();
        Ok(())
    }

    /// Open one store: remember it, and pull its listings from the onion in
    /// its record. A timeout falls back to one listing query on an introduction.
    pub(crate) fn open_store_listings(&self, id: [u8; 32]) -> Result<(), String> {
        {
            let mut replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica.note_opened(id)?;
        }
        if self.directory_sale_url(&StoreId::from_bytes(id)).is_none() {
            self.refresh_market();
            return Ok(());
        }
        let onion = {
            let replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica
                .stores
                .get(&id)
                .and_then(|store| store.details.as_ref())
                .map(|details| details.onion.clone())
        };
        let transport = match self.directory_transport() {
            Ok(transport) => transport,
            Err(err) => return Err(err),
        };
        let primary = match onion.as_deref() {
            Some(onion) if !onion.is_empty() => {
                match ask(&transport, onion, tormail::QUERY_LISTINGS, id) {
                    Ok(Some(blob)) => split_listings(&blob),
                    Ok(None) => Ok(Vec::new()),
                    Err(err) => Err(err),
                }
            }
            _ => Err("the store record has no onion".into()),
        };
        let fallback = self.introduction_listings(id);
        let lists = listings_after_dial(primary, fallback);
        self.keep_opened_index(id, onion.as_deref());
        self.seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .keep_listings(&id, &lists)?;
        self.refresh_market();
        Ok(())
    }

    /// Take a catalog index from the store onion, or from one introduction when
    /// that answer does not verify. A miss leaves the listings unchecked.
    fn keep_opened_index(&self, id: [u8; 32], onion: Option<&str>) {
        let from_store = match onion {
            Some(onion) if !onion.is_empty() => {
                self.directory_transport().ok().and_then(|transport| {
                    ask(&transport, onion, tormail::QUERY_CATALOG_INDEX, id)
                        .ok()
                        .flatten()
                })
            }
            _ => None,
        };
        if from_store.as_ref().is_some_and(|bytes| {
            self.seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .accept_catalog_index(bytes)
                .is_ok()
        }) {
            return;
        }
        let Some(bytes) = self.introduction_index(id) else {
            return;
        };
        let _ = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .accept_catalog_index(&bytes);
    }

    fn introduction_index(&self, id: [u8; 32]) -> Option<Vec<u8>> {
        if !self.local.introductions {
            return None;
        }
        let hosts = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .introduction_hosts();
        let transport = self.directory_transport().ok()?;
        for onion in hosts.iter().take(PASS_ATTEMPTS) {
            if let Ok(Some(bytes)) = ask(&transport, onion, tormail::QUERY_CATALOG_INDEX, id) {
                return Some(bytes);
            }
        }
        None
    }

    fn introduction_listings(&self, id: [u8; 32]) -> Result<Vec<Vec<u8>>, String> {
        if !self.local.introductions {
            return Err("introductions are off".into());
        }
        let hosts = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .introduction_hosts();
        let transport = self.directory_transport()?;
        let mut last = String::from("no introduction answered");
        for onion in hosts.iter().take(PASS_ATTEMPTS) {
            match ask(&transport, onion, tormail::QUERY_LISTINGS, id) {
                Ok(Some(blob)) => return split_listings(&blob),
                Ok(None) => return Ok(Vec::new()),
                Err(err) => last = err,
            }
        }
        Err(last)
    }

    fn pass_introductions(&self, origin: usize) -> Vec<Introduction> {
        let transport = match self.directory_transport() {
            Ok(transport) => transport,
            Err(err) => {
                eprintln!("ob-node: introduction transport: {err}");
                return Vec::new();
            }
        };
        let own = self.own_onions();
        let hosts: Vec<String> = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .introduction_hosts()
            .into_iter()
            .filter(|onion| !own.iter().any(|mine| mine == onion))
            .collect();
        crate::seeds::pass_hosts(&hosts, origin)
            .into_iter()
            .map(|onion| Introduction {
                onion,
                transport: Arc::clone(&transport),
            })
            .collect()
    }

    /// Queue the own store record and `listing` for [`Self::flush_outbox`].
    /// The record is whatever this node has signed, including its onion.
    /// Writing again refreshes those files. Flush leaves them and retries.
    pub(crate) fn queue_outbox(&self, listing: &Listing) -> Result<(), String> {
        if !self.should_publish_own_store() {
            return Ok(());
        }
        let store = self
            .own_record()
            .ok_or_else(|| "the own store has no signed record yet".to_string())?;
        let replica = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        replica.queue_outbox(&store, listing)
    }

    /// Sign the own store's catalog index and queue it for the introductions.
    /// The catalog lock is not held across the replica lock. An unchanged
    /// catalog keeps its sequence.
    pub(crate) fn queue_catalog_index(&self) -> Result<(), String> {
        if !self.should_publish_own_store() {
            return Ok(());
        }
        let Some(secret) = self.own_signing_key() else {
            return Ok(());
        };
        let (store, listings) = {
            let catalog = self.catalog();
            let Some(store) = catalog.store(&self.own_store).cloned() else {
                return Ok(());
            };
            let listings = catalog
                .listings
                .iter()
                .filter(|listing| listing.store_id == store.id)
                .cloned()
                .collect::<Vec<_>>();
            (store, listings)
        };
        let digest = store.record_digest().map_err(|err| err.to_string())?;
        let mut hashes = Vec::with_capacity(listings.len());
        for listing in &listings {
            hashes.push(
                *listing
                    .content_hash()
                    .map_err(|err| err.to_string())?
                    .as_bytes(),
            );
        }
        let mut sorted = hashes.clone();
        sorted.sort();
        let mut replica = self
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let previous = replica.catalog_indexes.get(store.id.as_bytes()).cloned();
        if previous
            .as_ref()
            .is_some_and(|index| index.record_digest == digest && index.listings == sorted)
        {
            return Ok(());
        }
        let retracted: Vec<[u8; 32]> = previous
            .as_ref()
            .map(|prev| {
                prev.listings
                    .iter()
                    .filter(|hash| !sorted.contains(hash))
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        let sequence = replica
            .catalog_indexes
            .get(store.id.as_bytes())
            .map(|index| index.sequence.saturating_add(1))
            .unwrap_or(1);
        let index = CatalogIndex::sign(
            sequence,
            crate::own_store::today_yyyymmdd(),
            digest,
            hashes,
            &secret,
        )
        .map_err(|err| err.to_string())?;
        for listing in &listings {
            let hash = *listing
                .content_hash()
                .map_err(|err| err.to_string())?
                .as_bytes();
            replica.save_listing(hash, listing)?;
            let name = format!("listing-{}", hex(&hash));
            if replica.read_outbox(&name).is_none() {
                replica.write_outbox(&name, &listing.encode().map_err(|err| err.to_string())?)?;
            }
        }
        replica.save_store(&store)?;
        replica.queue_store(&store)?;
        let bytes = index.encode().map_err(|err| err.to_string())?;
        replica.write_outbox("catalog-index", &bytes)?;
        replica
            .keep_catalog_index(index.clone())
            .map_err(|err| err.to_string())?;
        drop(replica);
        self.notify_catalog_replicas(&store, &index, &listings, &retracted, true)?;
        Ok(())
    }

    /// Sign a listing for this node's store and keep it in the catalog and
    /// the replica directory, so another peer can pull it after this process
    /// is gone from the network.
    pub(crate) fn publish_listing(&self, body: &Value) -> Result<Value, OrderError> {
        let secret = self.own_signing_key().ok_or(OrderError::Locked("locked"))?;
        let store = self
            .own_record()
            .ok_or(OrderError::Invalid("This node has no store record yet."))?;
        let title = text_field(body, "title", 80)?;
        let category = text_field(body, "category", 40)?;
        let ship_from = text_field(body, "shipFrom", 40)?;
        let description = text_field(body, "description", 2000)?;
        let price = u64_field(body, "priceSats")?;
        let stock = u32_field(body, "stock")?;
        let shipping = u64_field(body, "shippingSats").unwrap_or(0);
        let free_over = u64_field(body, "freeOverSats").unwrap_or(0);
        let kind = match body
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("physical")
        {
            "physical" => openbazaar_protocol::ListingKind::Physical,
            "digital" => openbazaar_protocol::ListingKind::Digital,
            _ => return Err(OrderError::Invalid("Kind is physical or digital.")),
        };
        let listing = Listing::sign(
            store.id,
            title,
            category,
            price,
            ship_from,
            description,
            store.name.clone(),
            stock,
            crate::own_store::today_yyyymmdd(),
            false,
            kind,
            "",
            shipping,
            free_over,
            openbazaar_protocol::ContentLabel::GENERAL,
            &secret,
        )
        .map_err(|err| OrderError::Failed(err.to_string()))?;
        let hash = listing
            .content_hash()
            .map_err(|err| OrderError::Failed(err.to_string()))?;
        {
            let mut replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica.save_store(&store).map_err(OrderError::Failed)?;
            replica
                .save_listing(*hash.as_bytes(), &listing)
                .map_err(OrderError::Failed)?;
        }
        self.catalog_mut().listings.push(listing.clone());
        if self.should_publish_own_store() {
            let replica = self
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica
                .queue_outbox(&store, &listing)
                .map_err(OrderError::Failed)?;
        }
        self.queue_catalog_index().map_err(OrderError::Failed)?;
        listing_value(&self.catalog(), &listing).map_err(|err| OrderError::Failed(err.to_string()))
    }
}

/// Ask `onions` for the directory head and keep the highest sequence that
/// verifies under the shipped key and extends the held terms. `dir` is one
/// network's data directory (`…/testnet4`). No chain is asked, so a head that
/// drops terms is not taken here.
pub(crate) fn pull_onions(
    dir: &Path,
    onions: &[String],
    network: NetworkMode,
) -> Result<(u64, Vec<String>), String> {
    let key = crate::seeds::document_key(network).ok_or_else(|| {
        "this network has no shipped directory operator; fetch-seed cannot verify a head"
            .to_string()
    })?;
    let mut replica = Replica::open(dir, network).map_err(|err| err.to_string())?;
    let transport = DirectoryTransport::open(
        &dir.join("tor-client"),
        None,
        network == NetworkMode::Mainnet,
    )?;
    let sources: Vec<Introduction> = onions
        .iter()
        .map(|onion| Introduction {
            onion: onion.clone(),
            transport: Arc::clone(&transport),
        })
        .collect();
    let reported: Vec<Report<'_>> = sources
        .iter()
        .map(|source| Report { inner: source })
        .collect();
    let refs: Vec<&dyn Source> = reported
        .iter()
        .map(|source| source as &dyn Source)
        .collect();
    replica.pull(&refs, key, [0u8; 32])?;
    let document = replica
        .head()
        .ok_or_else(|| "no introduction returned a document".to_string())?;
    let mut lines = crate::head_plan::describe_head(&document);
    if let Some((sequence, reason)) = replica.head_refused() {
        lines.push(format!("refused sequence {sequence}: {reason}"));
    }
    Ok((document.sequence, lines))
}

/// Read `(head_sequence, next_snapshot_sequence, admitted_store_ids)` from the
/// directory replica stored in `dir` (`…/testnet4` or `…/mainnet`).
pub(crate) fn replica_admission_state(
    dir: &Path,
    network: NetworkMode,
) -> Result<(u64, u64, Vec<[u8; 32]>), String> {
    Replica::open(dir, network)
        .map_err(|err| err.to_string())?
        .admission_state()
}

/// Submit a signed admission snapshot (`OBAX`) to each introduction in `onions`.
pub(crate) fn submit_admission_index(
    dir: &Path,
    onions: &[String],
    bytes: &[u8],
    network: NetworkMode,
) -> Result<Vec<(String, bool)>, String> {
    let key = crate::seeds::document_key(network).ok_or_else(|| {
        "this network has no shipped directory operator; an admission snapshot cannot be verified"
            .to_string()
    })?;
    let index = AdmissionIndex::decode(bytes).map_err(|err| err.to_string())?;
    index.verify_signer(key).map_err(|err| err.to_string())?;
    let transport = DirectoryTransport::open(
        &dir.join("tor-client"),
        None,
        network == NetworkMode::Mainnet,
    )?;
    let mut results = Vec::with_capacity(onions.len());
    for onion in onions {
        let kept = submit_record(&transport, onion, tormail::SUBMIT_ADMISSION_INDEX, bytes)?;
        results.push((onion.clone(), kept));
    }
    Ok(results)
}

struct Report<'a> {
    inner: &'a Introduction,
}

impl Source for Report<'_> {
    fn seed_bytes(&self) -> Result<Vec<u8>, String> {
        self.inner
            .seed_bytes()
            .inspect_err(|err| eprintln!("ob-node: introduction {}: {err}", self.inner.onion))
    }

    fn head_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.inner
            .head_bytes()
            .inspect_err(|err| eprintln!("ob-node: introduction {}: {err}", self.inner.onion))
    }

    fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.inner.store_bytes(id)
    }

    fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
        self.inner.listing_bytes(id)
    }

    fn admission_bytes(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.inner.admission_bytes(cursor)
    }

    fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.inner.catalog_index_bytes(id)
    }

    fn admission_index_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.inner.admission_index_bytes()
    }

    fn discovery_inv_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        self.inner.discovery_inv_bytes()
    }

    fn discovery_inv_page(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        self.inner.discovery_inv_page(cursor)
    }

    fn get_index_bytes(
        &self,
        id: &[u8; 32],
        sequence: Option<u64>,
    ) -> Result<Option<Vec<u8>>, String> {
        self.inner.get_index_bytes(id, sequence)
    }

    fn get_records_bytes(&self, hashes: &[[u8; 32]]) -> Result<Option<Vec<u8>>, String> {
        self.inner.get_records_bytes(hashes)
    }

    fn journal_since_bytes(&self, cursor: &[u8]) -> Result<Option<Vec<u8>>, String> {
        self.inner.journal_since_bytes(cursor)
    }
}

fn text_field(body: &Value, key: &str, max: usize) -> Result<String, OrderError> {
    let text = body
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() || text.len() > max {
        return Err(OrderError::Invalid(
            "Enter a title, category, ship-from, and description within the limits.",
        ));
    }
    Ok(text)
}

fn u64_field(body: &Value, key: &str) -> Result<u64, OrderError> {
    body.get(key)
        .and_then(Value::as_u64)
        .ok_or(OrderError::Invalid("Enter a price in sats."))
}

fn u32_field(body: &Value, key: &str) -> Result<u32, OrderError> {
    let value = u64_field(body, key)?;
    u32::try_from(value).map_err(|_| OrderError::Invalid("Enter a stock count up to 100000."))
}

/// `POST /follow` with `{"storeId": "<64 hex>"}` and nothing else.
pub(crate) fn follow_response(
    node: &Node,
    client: &Client,
    head: &str,
    body: &[u8],
    origin: Option<&str>,
) -> Vec<u8> {
    if let Err(response) = local_guard(node, client, head, origin) {
        return response;
    }
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return json_error("400 Bad Request", "Add store takes a store key.", origin),
    };
    let Some(object) = value.as_object() else {
        return json_error("400 Bad Request", "Add store takes a store key.", origin);
    };
    if object.len() != 1 || !object.contains_key("storeId") {
        return json_error("400 Bad Request", "Add store takes a store key.", origin);
    }
    let Some(id) = object
        .get("storeId")
        .and_then(Value::as_str)
        .and_then(unhex32)
    else {
        return json_error(
            "400 Bad Request",
            "The store key is 64 hex characters.",
            origin,
        );
    };
    if let Err(err) = node.follow_store(id) {
        eprintln!("ob-node: follow: {err}");
        return json_error(
            "500 Internal Server Error",
            "The store key could not be saved.",
            origin,
        );
    }
    json_body("200 OK", &node.directory_value(), origin)
}

/// `GET /directory` lists replicated stores by name. `DELETE /follow` drops a key this person added.
pub(crate) fn directory_response(
    node: &Node,
    client: &Client,
    head: &str,
    origin: Option<&str>,
) -> Vec<u8> {
    if let Err(response) = local_guard(node, client, head, origin) {
        return response;
    }
    json_body("200 OK", &node.directory_value(), origin)
}

pub(crate) fn unfollow_response(
    node: &Node,
    client: &Client,
    head: &str,
    body: &[u8],
    origin: Option<&str>,
) -> Vec<u8> {
    if let Err(response) = local_guard(node, client, head, origin) {
        return response;
    }
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return json_error("400 Bad Request", "Remove store takes a store key.", origin),
    };
    let Some(object) = value.as_object() else {
        return json_error("400 Bad Request", "Remove store takes a store key.", origin);
    };
    if object.len() != 1 || !object.contains_key("storeId") {
        return json_error("400 Bad Request", "Remove store takes a store key.", origin);
    }
    let Some(id) = object
        .get("storeId")
        .and_then(Value::as_str)
        .and_then(unhex32)
    else {
        return json_error(
            "400 Bad Request",
            "The store key is 64 hex characters.",
            origin,
        );
    };
    if let Err(err) = node.unfollow_store(id) {
        eprintln!("ob-node: unfollow: {err}");
        return json_error(
            "500 Internal Server Error",
            "The store key could not be removed.",
            origin,
        );
    }
    json_body("200 OK", &node.directory_value(), origin)
}

pub(crate) fn listing_publish_response(
    node: &Node,
    client: &Client,
    head: &str,
    body: &[u8],
    origin: Option<&str>,
) -> Vec<u8> {
    if let Err(response) = local_guard(node, client, head, origin) {
        return response;
    }
    let value: Value = match serde_json::from_slice(body) {
        Ok(value) => value,
        Err(_) => return json_error("400 Bad Request", "The listing could not be read.", origin),
    };
    if names_destination(&value) {
        return json_error(
            "400 Bad Request",
            "A listing is signed here. An address was not accepted.",
            origin,
        );
    }
    match node.publish_listing(&value) {
        Ok(listing) => json_body("200 OK", &listing, origin),
        Err(OrderError::Locked(_)) => {
            json_error("423 Locked", "Unlock the wallet to sign a listing.", origin)
        }
        Err(OrderError::Invalid(message)) => json_error("400 Bad Request", message, origin),
        Err(OrderError::Failed(err)) => {
            eprintln!("ob-node: listing: {err}");
            json_error("400 Bad Request", "The listing was not signed.", origin)
        }
        Err(OrderError::UnknownListing) => {
            json_error("400 Bad Request", "The listing was not signed.", origin)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::ChainSource;
    use crate::harness::TempDir;
    use openbazaar_protocol::{
        fixture_catalog, secret_from_label, xonly, Admission, ContentLabel, DirectoryTerms,
        ListingKind, SeedDocument, ADMISSION_LEN, FEE_SATS,
    };

    struct Held {
        document: Vec<u8>,
        store: Option<Vec<u8>>,
        listings: Vec<Vec<u8>>,
        up: bool,
    }

    impl Source for Held {
        fn seed_bytes(&self) -> Result<Vec<u8>, String> {
            if self.up {
                Ok(self.document.clone())
            } else {
                Err("stopped".into())
            }
        }
        fn store_bytes(&self, _: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
            if self.up {
                Ok(self.store.clone())
            } else {
                Err("stopped".into())
            }
        }
        fn listing_bytes(&self, _: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
            if self.up {
                Ok(self.listings.clone())
            } else {
                Err("stopped".into())
            }
        }
    }

    fn onion(label: char) -> String {
        format!("{}.onion", label.to_string().repeat(56))
    }

    #[test]
    fn one_stopped_introduction_still_yields_the_higher_document_and_the_listing_survives() {
        let catalog = fixture_catalog();
        let store = catalog.stores[0].clone();
        let listings: Vec<_> = catalog
            .listings
            .iter()
            .filter(|listing| listing.store_id == store.id)
            .cloned()
            .collect();
        let secret = secret_from_label("directory-gate");
        let key = xonly(&secret);
        let terms = DirectoryTerms::standard(key);
        let older = SeedDocument::sign(1, vec![onion('a')], terms, None, &secret).unwrap();
        let newer =
            SeedDocument::sign(5, vec![onion('b'), onion('a')], terms, None, &secret).unwrap();
        let low = Held {
            document: older.encode().unwrap(),
            store: None,
            listings: vec![],
            up: true,
        };
        let high = Held {
            document: newer.encode().unwrap(),
            store: Some(store.encode().unwrap()),
            listings: listings
                .iter()
                .map(|listing| listing.encode().unwrap())
                .collect(),
            up: true,
        };
        let stopped = Held {
            document: newer.encode().unwrap(),
            store: Some(store.encode().unwrap()),
            listings: high.listings.clone(),
            up: false,
        };

        let dir = TempDir::new();
        let mut peer = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.follow(*store.id.as_bytes()).unwrap();
        peer.pull(&[&stopped, &high], &key, [0u8; 32]).unwrap();
        assert_eq!(peer.head().unwrap().sequence, 5);
        assert_eq!(peer.stores.len(), 1);
        assert!(!peer.listings.is_empty());

        peer.pull(&[&low, &stopped], &key, [0u8; 32]).unwrap();
        assert_eq!(
            peer.head().unwrap().sequence,
            5,
            "an older document and a stopped host do not replace it"
        );
        assert!(
            !peer.listings.is_empty(),
            "a stopped introduction does not clear the listings already held"
        );

        drop(high);
        drop(stopped);
        drop(peer);
        // The document file is signed by the test key, not DOCUMENT_KEY, so a
        // reload ignores it. Following the store is what keeps it in the index.
        let mut kept = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        kept.follow(*store.id.as_bytes()).unwrap();
        let reloaded = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        let mut fresh = Catalog {
            stores: vec![],
            moderator: catalog.moderator.clone(),
            listings: vec![],
        };
        reloaded.apply(
            &mut fresh,
            StoreId::from_bytes([9u8; 32]),
            |_| false,
            |_| false,
        );
        assert!(fresh
            .listings
            .iter()
            .any(|listing| listing.store_id == store.id));
        assert!(fresh.stores.iter().any(|item| item.id == store.id));
    }

    #[test]
    fn a_published_listing_verifies_under_the_store_key() {
        let _ = (ContentLabel::GENERAL, ListingKind::Physical);
        let secret = secret_from_label("own-store-listing");
        let id = StoreId::from_bytes(xonly(&secret));
        let listing = Listing::sign(
            id,
            "Cedar spoon",
            "Home",
            2_400,
            "Maine",
            "A small cedar spoon for the kitchen.",
            "My store",
            3,
            20261109,
            false,
            ListingKind::Physical,
            "",
            300,
            0,
            ContentLabel::GENERAL,
            &secret,
        )
        .unwrap();
        listing.verify().unwrap();
        assert_eq!(listing.store_id, id);
    }

    #[test]
    fn the_node_signs_a_posted_listing_and_add_store_takes_only_a_key() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let chain = harness::MockChain::new();
        let node = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let body = r#"{"title":"Cedar spoon","category":"Home","shipFrom":"Maine","description":"A small cedar spoon.","priceSats":2400,"stock":3}"#;
        let (status, value) = harness::request(&node, "POST", "/listings", body);
        assert!(status.contains("200"), "{status} {value}");
        {
            let catalog = node.catalog();
            let listing = catalog
                .listings
                .iter()
                .find(|item| item.title == "Cedar spoon")
                .unwrap();
            listing.verify().unwrap();
            assert_eq!(listing.store_id, node.own_store);
        }
        {
            let replica = node
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let outbox = replica.dir.join("outbox");
            let queued = fs::read(outbox.join("store")).unwrap();
            Store::decode(&queued).unwrap().verify().unwrap();
            let listings = fs::read_dir(&outbox)
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("listing-"))
                .count();
            assert_eq!(
                listings, 1,
                "a publish queues the signed listing for both introductions"
            );
        }

        let extra = format!(
            r#"{{"storeId":"{}","onion":"not-a-destination"}}"#,
            "ab".repeat(32)
        );
        let (status, _) = harness::request(&node, "POST", "/follow", &extra);
        assert!(status.contains("400"), "{status}");
        let (status, value) = harness::request(
            &node,
            "POST",
            "/follow",
            &format!(r#"{{"storeId":"{}"}}"#, "cd".repeat(32)),
        );
        assert!(status.contains("200"), "{status} {value}");
    }

    #[test]
    fn a_shop_publish_queues_the_store_and_one_listing_and_refuses_an_address() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let chain = harness::MockChain::new();
        let node = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let body = r#"{"title":"Bacon","category":"Sporting Goods","kind":"physical","shipFrom":"US","description":"Smoked.","currency":"SAT","price":435,"shipping":0,"stock":1}"#;
        let (status, value) = harness::request(&node, "POST", "/store/listings", body);
        assert!(status.contains("200"), "{status} {value}");
        let record = node.own_record().unwrap().encode().unwrap();
        {
            let replica = node
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let outbox = replica.dir.join("outbox");
            let queued = fs::read(outbox.join("store")).unwrap();
            assert_eq!(
                queued, record,
                "the outbox stores the current signed record"
            );
            Store::decode(&queued).unwrap().verify().unwrap();
            let listings: Vec<_> = fs::read_dir(&outbox)
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("listing-"))
                .collect();
            assert_eq!(
                listings.len(),
                1,
                "a shop publish queues one signed listing"
            );
            let listing = Listing::decode(&fs::read(listings[0].path()).unwrap()).unwrap();
            listing.verify().unwrap();
            assert_eq!(
                (listing.title.as_str(), listing.store_id, listing.price_sats),
                ("Bacon", node.own_store, 435)
            );
        }

        let named = r#"{"title":"Bacon","category":"Sporting Goods","kind":"physical","shipFrom":"US","description":"Smoked.","currency":"SAT","price":435,"shipping":0,"stock":1,"onion":"abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrst.onion","url":"http://shop.example"}"#;
        let (status, _) = harness::request(&node, "POST", "/store/listings", named);
        assert!(status.contains("400"), "{status}");
        {
            let replica = node
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let listings = fs::read_dir(replica.dir.join("outbox"))
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("listing-"))
                .count();
            assert_eq!(
                listings, 1,
                "a body naming an onion or url does not queue another listing"
            );
        }

        let id = value["listingId"].as_str().unwrap();
        let edited = body.replace("\"price\":435", "\"price\":500");
        let (status, updated) =
            harness::request(&node, "PUT", &format!("/store/listings/{id}"), &edited);
        assert!(status.contains("200"), "{status} {updated}");
        let record = node.own_record().unwrap().encode().unwrap();
        let replica = node
            .seed_replica
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        let outbox = replica.dir.join("outbox");
        assert_eq!(
            fs::read(outbox.join("store")).unwrap(),
            record,
            "saving again refreshes the store file"
        );
        let listings: Vec<_> = fs::read_dir(&outbox)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("listing-"))
            .map(|entry| Listing::decode(&fs::read(entry.path()).unwrap()).unwrap())
            .collect();
        assert!(
            listings.iter().any(|listing| listing.price_sats == 500),
            "saving again queues the new signature"
        );
    }

    #[test]
    fn two_nodes_each_keep_the_others_listing_after_that_node_is_gone() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        struct Peer<'a>(&'a crate::Node);
        impl Source for Peer<'_> {
            fn seed_bytes(&self) -> Result<Vec<u8>, String> {
                Err("this peer is not an introduction".into())
            }
            fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
                let replica = self
                    .0
                    .seed_replica
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                Source::store_bytes(&*replica, id)
            }
            fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
                let replica = self
                    .0
                    .seed_replica
                    .lock()
                    .unwrap_or_else(|err| err.into_inner());
                Source::listing_bytes(&*replica, id)
            }
        }

        let a_dir = TempDir::new();
        let b_dir = TempDir::new();
        let chain = harness::MockChain::new();
        let a = harness::open_node(
            &a_dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let b = harness::open_node(
            &b_dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let a_store = *a.own_store.as_bytes();
        let b_store = *b.own_store.as_bytes();
        let cedar = r#"{"title":"Cedar spoon","category":"Home","shipFrom":"Maine","description":"A small cedar spoon.","priceSats":2400,"stock":3}"#;
        let maple = r#"{"title":"Maple spoon","category":"Home","shipFrom":"Vermont","description":"A small maple spoon.","priceSats":2600,"stock":2}"#;
        let (status, value) = harness::request(&a, "POST", "/listings", cedar);
        assert!(status.contains("200"), "{status} {value}");
        let (status, value) = harness::request(&b, "POST", "/listings", maple);
        assert!(status.contains("200"), "{status} {value}");
        a.follow_store(b_store).unwrap();
        b.follow_store(a_store).unwrap();
        a.pull_directory(&[&Peer(&b)]).unwrap();
        b.pull_directory(&[&Peer(&a)]).unwrap();
        {
            let catalog = a.catalog();
            let listing = catalog
                .listings
                .iter()
                .find(|item| item.title == "Maple spoon")
                .unwrap();
            assert_eq!(listing.store_id.as_bytes(), &b_store);
            listing.verify().unwrap();
        }
        {
            let catalog = b.catalog();
            let listing = catalog
                .listings
                .iter()
                .find(|item| item.title == "Cedar spoon")
                .unwrap();
            assert_eq!(listing.store_id.as_bytes(), &a_store);
            listing.verify().unwrap();
        }
        let b_path = format!("/stores/{}", hex(&b_store));
        a.unfollow_store(b_store).unwrap();
        assert!(
            !a.catalog()
                .stores
                .iter()
                .any(|store| store.id.as_bytes() == &b_store),
            "an unfollowed store leaves the shop"
        );
        let (status, _) = harness::request(&a, "GET", &b_path, "");
        assert!(status.contains("404"), "{status}");
        a.follow_store(b_store).unwrap();
        assert!(
            a.catalog()
                .stores
                .iter()
                .any(|store| store.id.as_bytes() == &b_store),
            "following again puts the held record back at once"
        );
        assert!(a
            .catalog()
            .listings
            .iter()
            .any(|item| item.title == "Maple spoon"));
        let (status, value) = harness::request(&a, "GET", &b_path, "");
        assert!(status.contains("200"), "{status} {value}");
        drop(a);
        drop(b);
        let kept = harness::open_node(
            &b_dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let catalog = kept.catalog();
        let listing = catalog
            .listings
            .iter()
            .find(|item| item.title == "Cedar spoon")
            .unwrap();
        assert_eq!(listing.store_id.as_bytes(), &a_store);
        listing.verify().unwrap();
    }

    #[test]
    fn a_new_store_stays_hidden_until_the_next_sequence_and_a_bad_byte_is_dropped() {
        let secret = secret_from_label("inbox-store");
        let key = xonly(&secret);
        let onion_host = format!("{}.onion", "c".repeat(56));
        let store = openbazaar_protocol::Store::sign(
            "Cedar Workshop",
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            openbazaar_protocol::StoreDetails {
                mailbox_key: [4u8; 32],
                onion: onion_host.clone(),
                moderators: vec![],
                profile: openbazaar_protocol::StoreProfile {
                    tagline: String::new(),
                    about: String::new(),
                    avatar: None,
                    banner: None,
                    shipping_policy: String::new(),
                    returns_policy: String::new(),
                    processing_time: String::new(),
                    ships_to: vec![],
                    created_on: 20261109,
                },
                accepts_xmr: false,
                accepts_lightning: false,
                accepts_zec: false,
                accepts_bitcoin: true,
            },
            &secret,
        )
        .unwrap();
        let listing = Listing::sign(
            store.id,
            "Cedar spoon",
            "Home",
            2_400,
            "Maine",
            "A small cedar spoon.",
            "Cedar Workshop",
            3,
            20261109,
            false,
            ListingKind::Digital,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            &secret,
        )
        .unwrap();
        let terms = DirectoryTerms::standard(key);
        let empty = SeedDocument::sign(1, vec![onion('a')], terms, None, &secret).unwrap();
        let named =
            SeedDocument::sign(2, vec![onion('a'), onion('b')], terms, None, &secret).unwrap();
        let intro_dir = TempDir::new();
        let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro
            .accept_document(&empty.encode().unwrap(), &key)
            .unwrap();
        intro.accept_store(&store.encode().unwrap()).unwrap();
        intro.accept_listing(&listing.encode().unwrap()).unwrap();
        assert!(
            intro
                .answer(tormail::QUERY_STORE, store.id.as_bytes())
                .is_some(),
            "an introduction serves the bytes it holds"
        );
        assert!(intro.accept_store(b"http://shop.example").is_err());
        assert!(intro.accept_listing(b"https://shop.example/item").is_err());
        let mut tampered = listing.encode().unwrap();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xff;
        assert!(intro.accept_listing(&tampered).is_err());

        let peer_dir = TempDir::new();
        let mut peer = Replica::open(&peer_dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.pull(&[&intro], &key, [0u8; 32]).unwrap();
        assert!(
            peer.stores.is_empty(),
            "a peer does not copy a store that has not paid the fee"
        );
        assert_eq!(peer.head().unwrap().sequence, 1);

        let other_dir = TempDir::new();
        let mut other = Replica::open(&other_dir.0, crate::NetworkMode::Testnet4).unwrap();
        other
            .accept_document(&empty.encode().unwrap(), &key)
            .unwrap();
        other.accept_store(&store.encode().unwrap()).unwrap();
        other.accept_listing(&listing.encode().unwrap()).unwrap();
        let stopped = Held {
            document: empty.encode().unwrap(),
            store: Some(store.encode().unwrap()),
            listings: vec![listing.encode().unwrap()],
            up: false,
        };
        let admission = Admission::sign(*store.id.as_bytes(), [7u8; 32], 0, 50, &secret).unwrap();
        intro
            .accept_admission(&admission.encode().unwrap())
            .unwrap();
        other
            .accept_admission(&admission.encode().unwrap())
            .unwrap();
        let mut flipped = admission.encode().unwrap();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xff;
        assert!(
            intro.accept_admission(&flipped).is_err(),
            "a flipped admission is not stored"
        );
        assert!(intro.admissions.contains_key(store.id.as_bytes()));
        let _ = named;
        peer.pull(&[&stopped, &other], &key, [0u8; 32]).unwrap();
        assert_eq!(
            peer.head().unwrap().sequence,
            1,
            "admitting a store does not change the head sequence"
        );
        assert!(
            peer.stores.contains_key(store.id.as_bytes()),
            "a second node shows a store no sequence names"
        );
        assert!(peer.admissions.contains_key(store.id.as_bytes()));
        for n in 0..257u16 {
            let extra = secret_from_label(&format!("phase1-store-{n}"));
            let id = xonly(&extra);
            let record = Admission::sign(id, [n as u8; 32], 0, 50, &extra).unwrap();
            intro.accept_admission(&record.encode().unwrap()).unwrap();
        }
        assert!(intro.admissions.len() >= 257, "a 257th store is admitted");
        let page = intro.answer(tormail::QUERY_ADMISSIONS, &[0u8; 32]).unwrap();
        assert!(page.len() % ADMISSION_LEN == 0);
        assert!(page.len() / ADMISSION_LEN >= 257);
        assert!(!page
            .windows(ADMISSION_LEN)
            .any(|chunk| chunk == flipped.as_slice()));
    }

    #[test]
    fn a_second_node_orders_a_named_store_without_a_url() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let secret = secret_from_label("named-sale");
        let onion_host =
            "25njqamcweflpvkl73j4szahhihoc4xt3ktcgjnpaingr5yhkenl5sid.onion".to_string();
        let store = openbazaar_protocol::Store::sign(
            "Cedar Workshop",
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            openbazaar_protocol::StoreDetails {
                mailbox_key: [4u8; 32],
                onion: onion_host.clone(),
                moderators: vec![],
                profile: openbazaar_protocol::StoreProfile {
                    tagline: String::new(),
                    about: String::new(),
                    avatar: None,
                    banner: None,
                    shipping_policy: String::new(),
                    returns_policy: String::new(),
                    processing_time: String::new(),
                    ships_to: vec![],
                    created_on: 20261109,
                },
                accepts_xmr: false,
                accepts_lightning: false,
                accepts_zec: false,
                accepts_bitcoin: true,
            },
            &secret,
        )
        .unwrap();
        let listing = Listing::sign(
            store.id,
            "Cedar spoon",
            "Home",
            2_400,
            "Maine",
            "A small cedar spoon.",
            "Cedar Workshop",
            3,
            20261109,
            false,
            ListingKind::Digital,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            &secret,
        )
        .unwrap();
        let document = SeedDocument::sign(
            1,
            vec![onion('a')],
            DirectoryTerms::standard(xonly(&secret)),
            None,
            &secret,
        )
        .unwrap();
        let dir = TempDir::new();
        let chain = harness::MockChain::new();
        let buyer = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        {
            let mut replica = buyer
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica
                .accept_document(&document.encode().unwrap(), &xonly(&secret))
                .unwrap();
            replica.accept_store(&store.encode().unwrap()).unwrap();
            replica.accept_listing(&listing.encode().unwrap()).unwrap();
            replica.follow(*store.id.as_bytes()).unwrap();
            let own = buyer.own_store;
            replica.apply(
                &mut buyer.catalog.write().unwrap_or_else(|err| err.into_inner()),
                own,
                |item| item.id == own || crate::demo_secret(item).is_some(),
                |_| true,
            );
        }
        let expected = format!("http://{onion_host}");
        assert_eq!(
            buyer.directory_sale_url(&store.id).as_deref(),
            Some(expected.as_str())
        );
        let hash = listing.content_hash().unwrap().to_hex();
        let body = format!(
            r#"{{"deliveryNote":"Send the file.","packages":[{{"settlement":"direct","lines":[{{"listingHash":"{hash}","quantity":1}}]}}]}}"#
        );
        let (status, value) = harness::request(&buyer, "POST", "/checkout", &body);
        let text = value.to_string();
        assert!(
            !text.to_ascii_lowercase().contains("store node address"),
            "{status} {text}"
        );
        assert!(
            status.contains("200") || text.contains("no address for the seller's reply"),
            "the order uses the record's onion, not a typed address: {status} {text}"
        );
        let refused = format!(
            r#"{{"title":"Spoon","category":"Home","shipFrom":"Maine","description":"Wood.","priceSats":1,"stock":1,"onion":"{onion_host}"}}"#
        );
        let (status, _) = harness::request(&buyer, "POST", "/listings", &refused);
        assert!(status.contains("400"), "{status}");
    }

    #[test]
    fn the_shipped_introductions_are_v3_onions() {
        for onion in crate::seeds::INTRODUCTIONS
            .iter()
            .chain(crate::seeds::MAINNET_INTRODUCTIONS.iter())
        {
            tormail::OnionAddress::parse(onion).unwrap();
        }
    }

    #[test]
    fn mainnet_replica_bootstraps_mainnet_introductions_not_testnet4() {
        let dir = TempDir::new();
        let replica = Replica::open(&dir.0, crate::NetworkMode::Mainnet).unwrap();
        let hosts = replica.introduction_hosts();
        assert_eq!(
            hosts,
            crate::seeds::MAINNET_INTRODUCTIONS
                .iter()
                .map(|onion| (*onion).to_string())
                .collect::<Vec<_>>()
        );
        for host in &hosts {
            assert!(
                !crate::seeds::INTRODUCTIONS.contains(&host.as_str()),
                "mainnet must not dial testnet4 introductions: {host}"
            );
        }
        assert!(replica.head().is_none());
    }

    fn terms_for(secret: &bitcoin::secp256k1::SecretKey) -> DirectoryTerms {
        DirectoryTerms::standard(xonly(secret))
    }

    #[test]
    fn phase2_a_running_introduction_learns_a_third_onion_from_the_head() {
        let secret = secret_from_label("phase2-head");
        let key = xonly(&secret);
        let third = onion('c');
        let first = SeedDocument::sign(
            1,
            vec![onion('a'), onion('b')],
            terms_for(&secret),
            None,
            &secret,
        )
        .unwrap();
        let next = SeedDocument::sign(
            2,
            vec![onion('a'), onion('b'), third.clone()],
            terms_for(&secret),
            None,
            &secret,
        )
        .unwrap();
        let dir = TempDir::new();
        let mut intro = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        assert_eq!(
            intro.introduction_hosts(),
            crate::seeds::INTRODUCTIONS
                .iter()
                .map(|onion| (*onion).to_string())
                .collect::<Vec<_>>()
        );
        intro
            .accept_document(&first.encode().unwrap(), &key)
            .unwrap();
        assert_eq!(intro.introduction_hosts().len(), 2);
        intro
            .accept_document(&next.encode().unwrap(), &key)
            .unwrap();
        assert!(
            intro.introduction_hosts().contains(&third),
            "a running introduction keeps the new head without a restart"
        );
        assert!(!crate::seeds::INTRODUCTIONS
            .iter()
            .any(|onion| *onion == third));
        let peer_dir = TempDir::new();
        let mut peer = Replica::open(&peer_dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.accept_document(&next.encode().unwrap(), &key).unwrap();
        assert_eq!(peer.introduction_hosts(), next.introductions);
        assert!(peer
            .introduction_hosts()
            .iter()
            .all(|host| !crate::seeds::INTRODUCTIONS.contains(&host.as_str())));
        let down = Held {
            document: next.encode().unwrap(),
            store: None,
            listings: vec![],
            up: false,
        };
        let up = Held {
            document: next.encode().unwrap(),
            store: None,
            listings: vec![],
            up: true,
        };
        let fresh_dir = TempDir::new();
        let mut fresh = Replica::open(&fresh_dir.0, crate::NetworkMode::Testnet4).unwrap();
        fresh.pull(&[&down, &up, &up], &key, [0u8; 32]).unwrap();
        assert_eq!(
            fresh.head().unwrap().sequence,
            2,
            "one of three introductions down still returns the head"
        );
        assert!(fresh.introduction_hosts().contains(&third));
    }

    #[test]
    fn phase3_listings_follow_opens_and_search_stays_on_held_records() {
        let secret = secret_from_label("phase3-seller");
        let key = xonly(&secret);
        let store = openbazaar_protocol::Store::sign(
            "Cedar Workshop",
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            openbazaar_protocol::StoreDetails {
                mailbox_key: [4u8; 32],
                onion: onion('d'),
                moderators: vec![],
                profile: openbazaar_protocol::StoreProfile {
                    tagline: "Wooden tools".into(),
                    about: String::new(),
                    avatar: None,
                    banner: None,
                    shipping_policy: String::new(),
                    returns_policy: String::new(),
                    processing_time: String::new(),
                    ships_to: vec![],
                    created_on: 20261109,
                },
                accepts_xmr: false,
                accepts_lightning: false,
                accepts_zec: false,
                accepts_bitcoin: true,
            },
            &secret,
        )
        .unwrap();
        let listing = Listing::sign(
            store.id,
            "Cedar spoon",
            "Home",
            2_400,
            "Maine",
            "A small cedar spoon.",
            "Cedar Workshop",
            3,
            20261109,
            false,
            ListingKind::Digital,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            &secret,
        )
        .unwrap();
        let followed_secret = secret_from_label("phase3-followed");
        let followed = openbazaar_protocol::Store::sign(
            "Maple Workshop",
            "Vermont",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            store.details.clone().unwrap(),
            &followed_secret,
        )
        .unwrap();
        let followed_listing = Listing::sign(
            followed.id,
            "Maple spoon",
            "Home",
            2_600,
            "Vermont",
            "A small maple spoon.",
            "Maple Workshop",
            2,
            20261109,
            false,
            ListingKind::Digital,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            &followed_secret,
        )
        .unwrap();
        let head =
            SeedDocument::sign(1, vec![onion('a')], terms_for(&secret), None, &secret).unwrap();
        let intro_dir = TempDir::new();
        let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro
            .accept_document(&head.encode().unwrap(), &key)
            .unwrap();
        for (shop, item, signer) in [
            (&store, &listing, &secret),
            (&followed, &followed_listing, &followed_secret),
        ] {
            intro.accept_store(&shop.encode().unwrap()).unwrap();
            intro.accept_listing(&item.encode().unwrap()).unwrap();
            let admission = Admission::sign(*shop.id.as_bytes(), [9u8; 32], 0, 10, signer).unwrap();
            intro
                .accept_admission(&admission.encode().unwrap())
                .unwrap();
        }
        let peer_dir = TempDir::new();
        let mut peer = Replica::open(&peer_dir.0, crate::NetworkMode::Testnet4).unwrap();
        let own_secret = secret_from_label("phase3-own");
        let own = xonly(&own_secret);
        let own_store = openbazaar_protocol::Store::sign(
            "Own Workshop",
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            store.details.clone().unwrap(),
            &own_secret,
        )
        .unwrap();
        let own_listing = Listing::sign(
            own_store.id,
            "Own spoon",
            "Home",
            100,
            "Maine",
            "Made here.",
            "Own Workshop",
            1,
            20261109,
            false,
            ListingKind::Digital,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            &own_secret,
        )
        .unwrap();
        peer.save_store(&own_store).unwrap();
        peer.save_listing(
            *own_listing.content_hash().unwrap().as_bytes(),
            &own_listing,
        )
        .unwrap();
        peer.follow(*followed.id.as_bytes()).unwrap();
        peer.pull(&[&intro], &key, own).unwrap();
        let ids_of = |replica: &Replica| {
            replica
                .listings
                .values()
                .map(|listing| *listing.store_id.as_bytes())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let held = ids_of(&peer);
        assert!(held.contains(&own), "the own store's listing is on disk");
        assert!(
            held.contains(followed.id.as_bytes()),
            "a follow's listings are on disk"
        );
        assert!(
            held.contains(store.id.as_bytes()),
            "an admitted store now has its listings pulled"
        );
        let live = |_: &Admission| true;
        let (names, titles) = peer.search("Cedar", &own, &live);
        assert_eq!(names, vec!["Cedar Workshop".to_string()]);
        assert_eq!(
            titles,
            vec!["Cedar spoon".to_string()],
            "admitted stores' listings are searchable"
        );
        let primary = Ok(vec![listing.encode().unwrap()]);
        assert_eq!(
            listings_after_dial(primary, Err("the introduction is not asked".into())).len(),
            1
        );
        let timed_out: Result<Vec<Vec<u8>>, String> = Err("introduction timed out".into());
        let fallback = intro.listing_bytes(store.id.as_bytes());
        let lists = listings_after_dial(timed_out, fallback);
        peer.note_opened(*store.id.as_bytes()).unwrap();
        peer.keep_listings(store.id.as_bytes(), &lists).unwrap();
        assert!(ids_of(&peer).contains(store.id.as_bytes()));
        let (names, titles) = peer.search("Cedar spoon", &own, &live);
        assert!(names.is_empty());
        assert_eq!(titles, vec!["Cedar spoon".to_string()]);
        let mut catalog = Catalog {
            stores: vec![],
            moderator: fixture_catalog().moderator,
            listings: vec![],
        };
        peer.apply(&mut catalog, StoreId::from_bytes(own), |_| false, |_| true);
        assert!(catalog
            .stores
            .iter()
            .any(|item| item.name == "Cedar Workshop"));
        assert!(catalog
            .listings
            .iter()
            .any(|item| item.title == "Cedar spoon"));
        assert!(catalog
            .listings
            .iter()
            .any(|item| item.title == "Maple spoon"));
    }

    /// Admission is served on every pass. The store record stays hidden until
    /// the test releases it, and every store or listing ask is recorded.
    struct HeldBack {
        document: Vec<u8>,
        admission: Vec<u8>,
        store: std::cell::RefCell<Option<Vec<u8>>>,
        asked: std::cell::RefCell<Vec<[u8; 32]>>,
        listings: std::cell::RefCell<Vec<[u8; 32]>>,
    }

    impl Source for HeldBack {
        fn seed_bytes(&self) -> Result<Vec<u8>, String> {
            Ok(self.document.clone())
        }

        fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
            self.asked.borrow_mut().push(*id);
            Ok(self.store.borrow().clone())
        }

        fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
            self.listings.borrow_mut().push(*id);
            Ok(Vec::new())
        }

        fn admission_bytes(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
            match Admission::peek_store_id(&self.admission) {
                Some(id) if id > *cursor => Ok(Some(self.admission.clone())),
                _ => Ok(Some(Vec::new())),
            }
        }
    }

    #[test]
    fn a_later_pass_asks_for_an_admitted_store_that_still_has_no_record() {
        let secret = secret_from_label("later-pass-store");
        let key = xonly(&secret);
        let store = openbazaar_protocol::Store::sign(
            "Cedar Workshop",
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            openbazaar_protocol::StoreDetails {
                mailbox_key: [4u8; 32],
                onion: onion('f'),
                moderators: vec![],
                profile: openbazaar_protocol::StoreProfile {
                    tagline: String::new(),
                    about: String::new(),
                    avatar: None,
                    banner: None,
                    shipping_policy: String::new(),
                    returns_policy: String::new(),
                    processing_time: String::new(),
                    ships_to: vec![],
                    created_on: 20261109,
                },
                accepts_xmr: false,
                accepts_lightning: false,
                accepts_zec: false,
                accepts_bitcoin: true,
            },
            &secret,
        )
        .unwrap();
        let id = *store.id.as_bytes();
        let admission = Admission::sign(id, [9u8; 32], 0, 10, &secret).unwrap();
        let head =
            SeedDocument::sign(1, vec![onion('a')], terms_for(&secret), None, &secret).unwrap();
        let source = HeldBack {
            document: head.encode().unwrap(),
            admission: admission.encode().unwrap(),
            store: std::cell::RefCell::new(None),
            asked: std::cell::RefCell::new(Vec::new()),
            listings: std::cell::RefCell::new(Vec::new()),
        };
        let dir = TempDir::new();
        let mut peer = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.pull(&[&source], &key, [0u8; 32]).unwrap();
        assert!(
            peer.admissions.contains_key(&id),
            "the first pass admits the store"
        );
        assert!(
            !peer.stores.contains_key(&id),
            "the first pass does not keep a store record that was not delivered"
        );
        source.asked.borrow_mut().clear();
        let record = store.encode().unwrap();
        *source.store.borrow_mut() = Some(record.clone());
        peer.pull(&[&source], &key, [0u8; 32]).unwrap();
        assert!(
            source.asked.borrow().contains(&id),
            "a later pass asks for an admitted store that still has no record"
        );
        assert_eq!(peer.stores.get(&id).unwrap().name, "Cedar Workshop");
        assert_eq!(
            fs::read(peer.store_path(&id)).unwrap(),
            record,
            "the later pass keeps the store record"
        );
        let mut flipped = record.clone();
        flipped[20] ^= 0xff;
        assert!(
            peer.accept_store(&flipped).is_err(),
            "a flipped store record is refused"
        );
        assert_eq!(
            fs::read(peer.store_path(&id)).unwrap(),
            record,
            "a flipped record leaves the last good record in place"
        );
        *source.store.borrow_mut() = Some(flipped);
        source.asked.borrow_mut().clear();
        peer.pull(&[&source], &key, [0u8; 32]).unwrap();
        assert_eq!(peer.stores.get(&id).unwrap().name, "Cedar Workshop");
        assert_eq!(
            fs::read(peer.store_path(&id)).unwrap(),
            record,
            "a later pass does not replace the kept record with a flipped one"
        );
        assert!(
            source.listings.borrow().contains(&id),
            "admitted stores now have their listings pulled"
        );
    }

    #[test]
    fn phase1_and_phase4_the_fee_admits_one_store_and_a_bad_byte_stays_out() {
        use crate::chain::ChainSource;
        use crate::harness;
        use crate::network::NetworkMode;
        use bitcoin::absolute::LockTime;
        use bitcoin::hashes::Hash;
        use bitcoin::transaction::Version;
        use bitcoin::{Amount, OutPoint, Sequence, Transaction, TxIn, TxOut, Witness};

        let secret = secret_from_label("phase4-fee");
        let key = xonly(&secret);
        let chain = harness::MockChain::new();
        let store_id = key;
        let head = SeedDocument::sign(
            3,
            vec![onion('a')],
            DirectoryTerms::standard(key),
            None,
            &secret,
        )
        .unwrap();
        let send = |output: Vec<TxOut>| {
            let tx = Transaction {
                version: Version::TWO,
                lock_time: LockTime::ZERO,
                input: vec![TxIn {
                    previous_output: OutPoint::default(),
                    script_sig: bitcoin::ScriptBuf::new(),
                    sequence: Sequence::ENABLE_RBF_NO_LOCKTIME,
                    witness: Witness::default(),
                }],
                output,
            };
            chain.broadcast(&tx).unwrap();
            chain.mine();
            tx
        };
        let pay = |sats: u64, id: &[u8; 32]| {
            let script =
                crate::admission::store_fee_address(&key, id, NetworkMode::Testnet4.bitcoin())
                    .unwrap()
                    .script_pubkey();
            send(vec![TxOut {
                value: Amount::from_sat(sats),
                script_pubkey: script,
            }])
        };
        assert_eq!(page_cap(), tormail::MAX_QUERY_LEN / ADMISSION_LEN);
        assert_eq!(20_000 * ADMISSION_LEN, 2_820_000);
        assert_eq!(20_000_usize.div_ceil(page_cap()), 3);
        let tx = pay(FEE_SATS, &store_id);
        assert!(tx
            .output
            .iter()
            .any(|output| output.value.to_sat() >= FEE_SATS));
        assert_eq!(
            tx.output.len(),
            1,
            "the fee transaction is one payment to the store's fee address, not an order"
        );
        let height = chain.tip();
        let admission = Admission::sign(
            store_id,
            tx.compute_txid().to_byte_array(),
            0,
            height,
            &secret,
        )
        .unwrap();
        assert!(crate::admission::fee_confirmed(
            &chain,
            NetworkMode::Testnet4,
            &head,
            &admission
        ));
        let short = pay(FEE_SATS - 1, &store_id);
        let short_admission = Admission::sign(
            store_id,
            short.compute_txid().to_byte_array(),
            0,
            chain.tip(),
            &secret,
        )
        .unwrap();
        assert!(
            !crate::admission::fee_confirmed(
                &chain,
                NetworkMode::Testnet4,
                &head,
                &short_admission
            ),
            "a short fee is not listed"
        );
        let missing = Admission::sign(store_id, [8u8; 32], 0, height, &secret).unwrap();
        assert!(
            !crate::admission::fee_confirmed(&chain, NetworkMode::Testnet4, &head, &missing),
            "a missing transaction is not listed"
        );
        let other = secret_from_label("phase4-other");
        let other_id = xonly(&other);
        let reused = Admission::sign(
            other_id,
            tx.compute_txid().to_byte_array(),
            0,
            height,
            &other,
        )
        .unwrap();
        assert!(
            !crate::admission::fee_confirmed(&chain, NetworkMode::Testnet4, &head, &reused),
            "one fee admits one store id"
        );
        let legacy = send(vec![
            TxOut {
                value: Amount::from_sat(FEE_SATS),
                script_pubkey: crate::admission::fee_script(&key, NetworkMode::Testnet4.bitcoin())
                    .unwrap(),
            },
            TxOut {
                value: Amount::ZERO,
                script_pubkey: crate::admission::fee_return(&store_id).unwrap(),
            },
        ]);
        let legacy_txid = legacy.compute_txid().to_byte_array();
        let v1 = Admission::sign_v1(store_id, legacy_txid, 0, chain.tip(), &secret).unwrap();
        assert!(
            crate::admission::fee_confirmed(&chain, NetworkMode::Testnet4, &head, &v1),
            "a version 1 admission still lists its store"
        );
        let v2_on_legacy = Admission::sign(store_id, legacy_txid, 0, chain.tip(), &secret).unwrap();
        assert!(
            !crate::admission::fee_confirmed(&chain, NetworkMode::Testnet4, &head, &v2_on_legacy),
            "version 2 needs the store's own address"
        );
        let v1_on_store_address = Admission::sign_v1(
            store_id,
            tx.compute_txid().to_byte_array(),
            0,
            height,
            &secret,
        )
        .unwrap();
        assert!(
            !crate::admission::fee_confirmed(
                &chain,
                NetworkMode::Testnet4,
                &head,
                &v1_on_store_address
            ),
            "version 1 needs the head's fee key and the OP_RETURN"
        );

        let dir = TempDir::new();
        let mut intro = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro
            .accept_document(&head.encode().unwrap(), &key)
            .unwrap();
        let store = openbazaar_protocol::Store::sign(
            "Cedar Workshop",
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            openbazaar_protocol::StoreDetails {
                mailbox_key: [4u8; 32],
                onion: onion('e'),
                moderators: vec![],
                profile: openbazaar_protocol::StoreProfile {
                    tagline: String::new(),
                    about: String::new(),
                    avatar: None,
                    banner: None,
                    shipping_policy: String::new(),
                    returns_policy: String::new(),
                    processing_time: String::new(),
                    ships_to: vec![],
                    created_on: 20261109,
                },
                accepts_xmr: false,
                accepts_lightning: false,
                accepts_zec: false,
                accepts_bitcoin: true,
            },
            &secret,
        )
        .unwrap();
        intro.accept_store(&store.encode().unwrap()).unwrap();
        let kept = Listing::sign(
            store.id,
            "Cedar spoon",
            "Home",
            2_400,
            "Maine",
            "A small cedar spoon.",
            "Cedar Workshop",
            3,
            20261109,
            false,
            ListingKind::Digital,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            &secret,
        )
        .unwrap();
        intro.accept_listing(&kept.encode().unwrap()).unwrap();
        let mut flipped_listing = kept.encode().unwrap();
        let listing_last = flipped_listing.len() - 1;
        flipped_listing[listing_last] ^= 0xff;
        assert!(intro.accept_listing(&flipped_listing).is_err());
        assert_eq!(
            intro.listings.len(),
            1,
            "a failed listing verify leaves the last good listing"
        );
        intro
            .accept_admission(&admission.encode().unwrap())
            .unwrap();
        let mut flipped_store = store.encode().unwrap();
        flipped_store[20] ^= 0xff;
        assert!(intro.accept_store(&flipped_store).is_err());
        assert_eq!(
            intro.stores.get(store.id.as_bytes()).unwrap().name,
            "Cedar Workshop"
        );
        let mut catalog = Catalog {
            stores: vec![],
            moderator: fixture_catalog().moderator,
            listings: vec![],
        };
        let live = |record: &Admission| {
            crate::admission::fee_confirmed(&chain, NetworkMode::Testnet4, &head, record)
        };
        intro.apply(
            &mut catalog,
            StoreId::from_bytes([1u8; 32]),
            |_| false,
            &live,
        );
        assert!(catalog
            .stores
            .iter()
            .any(|item| item.name == "Cedar Workshop"));
        assert_eq!(
            catalog.listings.len(),
            1,
            "admitted stores' listings appear in the catalog"
        );
        let hidden = TempDir::new();
        let mut bare = Replica::open(&hidden.0, crate::NetworkMode::Testnet4).unwrap();
        bare.accept_document(&head.encode().unwrap(), &key).unwrap();
        bare.accept_admission(&admission.encode().unwrap()).unwrap();
        let mut empty = Catalog {
            stores: vec![],
            moderator: catalog.moderator.clone(),
            listings: vec![],
        };
        bare.apply(&mut empty, StoreId::from_bytes([1u8; 32]), |_| false, &live);
        assert!(
            empty.stores.is_empty(),
            "an admission with no store record is not a shop"
        );
        *chain.0.tip.lock().unwrap() =
            crate::admission::listed_until(&head.schedule, height).saturating_add(1);
        assert!(
            !crate::admission::fee_confirmed(&chain, NetworkMode::Testnet4, &head, &admission),
            "an old admission leaves the index"
        );
        bare.accept_store(&store.encode().unwrap()).unwrap();
        bare.follow(store_id).unwrap();
        assert!(
            bare.show_store(&store_id, &|_| false),
            "a followed id stays wanted after the epoch"
        );
    }

    #[test]
    fn phase1_an_outside_fee_payment_lists_the_store_without_a_new_sequence() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let chain = harness::MockChain::new();
        let node = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        harness::fund_node_wallet(&node, &chain, 200_000);
        node.sync_buyer_wallet().unwrap();
        let secret = secret_from_label("seller-fee-head");
        let head = SeedDocument::sign(
            4,
            vec![onion('a')],
            DirectoryTerms::standard(xonly(&secret)),
            None,
            &secret,
        )
        .unwrap();
        let sequence = head.sequence;
        {
            let mut replica = node
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica
                .accept_document(&head.encode().unwrap(), &xonly(&secret))
                .unwrap();
        }
        node.publish_admission().unwrap();
        assert!(
            chain.broadcasts().is_empty(),
            "a node that has not chosen to sell pays no fee"
        );
        node.set_role(crate::store_profile::Role::Seller).unwrap();
        node.publish_admission().unwrap();
        assert!(
            chain.broadcasts().is_empty(),
            "the seller node does not pay the directory fee"
        );
        let address = crate::admission::store_fee_address(
            &xonly(&secret),
            node.own_store.as_bytes(),
            NetworkMode::Testnet4.bitcoin(),
        )
        .unwrap();
        let tx = bitcoin::Transaction {
            version: bitcoin::transaction::Version::TWO,
            lock_time: bitcoin::absolute::LockTime::ZERO,
            input: vec![bitcoin::TxIn {
                previous_output: bitcoin::OutPoint {
                    txid: bitcoin::Txid::from_raw_hash(bitcoin::hashes::Hash::all_zeros()),
                    vout: 3,
                },
                script_sig: bitcoin::ScriptBuf::new(),
                sequence: bitcoin::Sequence::ENABLE_RBF_NO_LOCKTIME,
                witness: bitcoin::Witness::default(),
            }],
            output: vec![bitcoin::TxOut {
                value: bitcoin::Amount::from_sat(FEE_SATS),
                script_pubkey: address.script_pubkey(),
            }],
        };
        chain.broadcast(&tx).unwrap();
        node.publish_admission().unwrap();
        assert!(
            node.seed_replica
                .lock()
                .unwrap()
                .read_outbox("admission")
                .is_none(),
            "the admission waits for fee_confs"
        );
        assert_eq!(chain.broadcasts().len(), 1);
        assert!(
            !tx.output
                .iter()
                .any(|output| output.script_pubkey.is_op_return()),
            "the store's fee address names it; no OP_RETURN"
        );
        node.publish_admission().unwrap();
        assert_eq!(
            chain.broadcasts().len(),
            1,
            "a fee in the mempool is not paid again"
        );
        chain.mine();
        node.publish_admission().unwrap();
        let bytes = node
            .seed_replica
            .lock()
            .unwrap()
            .read_outbox("admission")
            .expect("the admission is queued");
        let admission = Admission::decode(&bytes).unwrap();
        assert_eq!(admission.store_id, *node.own_store.as_bytes());
        assert!(crate::admission::fee_confirmed(
            &chain,
            NetworkMode::Testnet4,
            &head,
            &admission
        ));
        assert!(node
            .seed_replica
            .lock()
            .unwrap()
            .read_outbox("store")
            .is_some());
        assert_eq!(
            node.seed_replica.lock().unwrap().head().unwrap().sequence,
            sequence
        );
        assert!(
            node.catalog()
                .stores
                .iter()
                .any(|store| store.id == node.own_store),
            "the own node still shows its store"
        );
        assert!(node.directory_sale_url(&node.own_store).is_none());
        let demo = node
            .catalog()
            .stores
            .iter()
            .find(|store| crate::demo_secret(store).is_some())
            .unwrap()
            .id;
        assert!(node.directory_sale_url(&demo).is_none());
    }

    #[test]
    fn a_node_with_introductions_off_does_not_ask_one_for_listings() {
        use crate::harness::TempDir;
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let mut local = crate::LocalConfig::headless();
        local.introductions = false;
        let node = Node::open_local(
            &dir.0,
            crate::load_catalog(NetworkMode::Testnet4).unwrap(),
            crate::NodeConfig::offline(NetworkMode::Testnet4),
            local,
        )
        .unwrap();
        assert!(node.introduction_listings([7; 32]).is_err());
        assert!(
            !node.data_dir.join("tor-client").exists(),
            "no Tor client was opened to dial one"
        );
    }

    fn shop(
        label: &str,
        name: &str,
    ) -> (bitcoin::secp256k1::SecretKey, openbazaar_protocol::Store) {
        let secret = secret_from_label(label);
        let store = openbazaar_protocol::Store::sign(
            name,
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            openbazaar_protocol::StoreDetails {
                mailbox_key: [4u8; 32],
                onion: format!("{}.onion", "d".repeat(56)),
                moderators: vec![],
                profile: openbazaar_protocol::StoreProfile {
                    created_on: 20261123,
                    ..openbazaar_protocol::StoreProfile::default()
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
        store: &openbazaar_protocol::Store,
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
            "A small spoon.",
            store.name.clone(),
            3,
            20261123,
            false,
            ListingKind::Digital,
            "",
            0,
            0,
            ContentLabel::GENERAL,
            secret,
        )
        .unwrap()
    }

    #[test]
    fn a_snapshot_names_a_store_the_peer_was_not_following() {
        let dir_secret = secret_from_label("snapshot-directory");
        let dir_key = xonly(&dir_secret);
        let (_, store) = shop("snapshot-shop", "Cedar Workshop");
        let (_, hidden) = shop("snapshot-hidden", "Hidden Workshop");
        let head = SeedDocument::sign(
            4,
            vec![onion('a')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        let snapshot =
            AdmissionIndex::sign(1, 20261123, 4, vec![*store.id.as_bytes()], &dir_secret).unwrap();
        let intro_dir = TempDir::new();
        let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();
        intro.accept_store(&store.encode().unwrap()).unwrap();
        intro.accept_store(&hidden.encode().unwrap()).unwrap();
        intro
            .accept_admission_index(&snapshot.encode().unwrap(), &dir_key)
            .unwrap();
        let mut forged = snapshot.encode().unwrap();
        let last = forged.len() - 1;
        forged[last] ^= 0xff;
        assert!(
            intro.accept_admission_index(&forged, &dir_key).is_err(),
            "a bad snapshot signature is dropped"
        );

        let peer_dir = TempDir::new();
        let mut peer = Replica::open(&peer_dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.pull(&[&intro], &dir_key, [0u8; 32]).unwrap();
        assert!(
            peer.stores.contains_key(store.id.as_bytes()),
            "the snapshot's store is fetched"
        );
        assert!(!peer.followed.contains(store.id.as_bytes()));
        assert!(
            !peer.stores.contains_key(hidden.id.as_bytes()),
            "a store the snapshot does not name is not fetched"
        );
        let refuse = |_: &Admission| false;
        let allow = |_: &Admission| true;
        assert!(peer.show_store(store.id.as_bytes(), &refuse));

        let admission = Admission::sign(
            *store.id.as_bytes(),
            [7u8; 32],
            0,
            50,
            &secret_from_label("snapshot-shop"),
        )
        .unwrap();
        intro
            .accept_admission(&admission.encode().unwrap())
            .unwrap();
        peer.pull(&[&intro], &dir_key, [0u8; 32]).unwrap();
        assert!(
            !peer.show_store(store.id.as_bytes(), &refuse),
            "a failed fee check drops the store the snapshot named"
        );
        assert!(peer.show_store(store.id.as_bytes(), &allow));
    }

    #[test]
    fn a_catalog_index_drops_a_listing_it_does_not_name() {
        let (secret, store) = shop("index-shop", "Cedar Workshop");
        let kept = goods(&store, &secret, "Cedar spoon", 2_400);
        let dropped = goods(&store, &secret, "Maple spoon", 2_600);
        let kept_hash = *kept.content_hash().unwrap().as_bytes();
        let digest = store.record_digest().unwrap();
        let intro_dir = TempDir::new();
        let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro.accept_store(&store.encode().unwrap()).unwrap();
        intro.accept_listing(&kept.encode().unwrap()).unwrap();
        intro.accept_listing(&dropped.encode().unwrap()).unwrap();
        let mismatch =
            CatalogIndex::sign(1, 20261123, [9u8; 32], vec![kept_hash], &secret).unwrap();
        intro
            .accept_catalog_index(&mismatch.encode().unwrap())
            .unwrap();
        let loose_dir = TempDir::new();
        let mut loose = Replica::open(&loose_dir.0, crate::NetworkMode::Testnet4).unwrap();
        loose.follow(*store.id.as_bytes()).unwrap();
        loose.pull(&[&intro], &[0u8; 32], [0u8; 32]).unwrap();
        assert_eq!(
            loose.listings.len(),
            2,
            "an index for a different record does not drop listings"
        );

        let matching = CatalogIndex::sign(2, 20261123, digest, vec![kept_hash], &secret).unwrap();
        intro
            .accept_catalog_index(&matching.encode().unwrap())
            .unwrap();
        let mut bad = matching.encode().unwrap();
        let last = bad.len() - 1;
        bad[last] ^= 0xff;
        assert!(intro.accept_catalog_index(&bad).is_err());
        let older = CatalogIndex::sign(
            1,
            20261123,
            digest,
            vec![kept_hash, *dropped.content_hash().unwrap().as_bytes()],
            &secret,
        )
        .unwrap();
        intro
            .accept_catalog_index(&older.encode().unwrap())
            .unwrap();
        assert_eq!(
            intro
                .catalog_indexes
                .get(store.id.as_bytes())
                .unwrap()
                .sequence,
            2
        );

        let peer_dir = TempDir::new();
        let mut peer = Replica::open(&peer_dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.follow(*store.id.as_bytes()).unwrap();
        peer.pull(&[&intro], &[0u8; 32], [0u8; 32]).unwrap();
        peer.keep_listings(
            store.id.as_bytes(),
            &[kept.encode().unwrap(), dropped.encode().unwrap()],
        )
        .unwrap();
        let titles: Vec<_> = peer
            .listings
            .values()
            .map(|listing| listing.title.clone())
            .collect();
        assert_eq!(titles, vec!["Cedar spoon".to_string()]);
    }

    #[test]
    fn publishing_a_listing_signs_the_catalog_index_and_the_directory_list_marks_the_snapshot() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let chain = harness::MockChain::new();
        let node = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let body = r#"{"title":"Cedar spoon","category":"Home","shipFrom":"Maine","description":"A small cedar spoon.","priceSats":2400,"stock":3}"#;
        let (status, value) = harness::request(&node, "POST", "/listings", body);
        assert!(status.contains("200"), "{status} {value}");
        let bytes = node
            .seed_replica
            .lock()
            .unwrap()
            .read_outbox("catalog-index")
            .expect("the catalog index is queued");
        let index = CatalogIndex::decode(&bytes).unwrap();
        index.verify().unwrap();
        assert_eq!(
            (index.store_id, index.sequence),
            (*node.own_store.as_bytes(), 1)
        );
        assert_eq!(
            index.record_digest,
            node.own_record().unwrap().record_digest().unwrap()
        );
        let hash = node
            .catalog()
            .listings
            .iter()
            .find(|listing| listing.title == "Cedar spoon")
            .unwrap()
            .content_hash()
            .unwrap();
        assert!(index.listings.contains(hash.as_bytes()));

        let dir_secret = secret_from_label("listed-directory");
        let dir_key = xonly(&dir_secret);
        let (_, store) = shop("listed-shop", "Cedar Workshop");
        let head = SeedDocument::sign(
            4,
            vec![onion('a')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        let snapshot =
            AdmissionIndex::sign(1, 20261123, 4, vec![*store.id.as_bytes()], &dir_secret).unwrap();
        {
            let mut replica = node.seed_replica.lock().unwrap();
            replica
                .accept_document(&head.encode().unwrap(), &dir_key)
                .unwrap();
            replica.accept_store(&store.encode().unwrap()).unwrap();
            replica
                .accept_admission_index(&snapshot.encode().unwrap(), &dir_key)
                .unwrap();
        }
        let value = node.directory_value();
        let row = value["stores"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "Cedar Workshop")
            .unwrap();
        assert_eq!(
            (row["admitted"].as_bool(), row["added"].as_bool()),
            (Some(true), Some(false))
        );
    }

    #[test]
    fn opening_an_admitted_store_shows_only_listings_the_catalog_index_names() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let chain = harness::MockChain::new();
        let node = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let secret = secret_from_label("browse-admitted");
        let store = openbazaar_protocol::Store::sign(
            "Cedar Workshop",
            "Maine",
            openbazaar_protocol::DirectPay {
                bolt12_offer: String::new(),
                silent_payment_code: String::new(),
            },
            openbazaar_protocol::ContentRating::General,
            openbazaar_protocol::StoreDetails {
                mailbox_key: [4u8; 32],
                onion: String::new(),
                moderators: vec![],
                profile: openbazaar_protocol::StoreProfile {
                    created_on: 20261123,
                    ..openbazaar_protocol::StoreProfile::default()
                },
                accepts_xmr: false,
                accepts_lightning: false,
                accepts_zec: false,
                accepts_bitcoin: true,
            },
            &secret,
        )
        .unwrap();
        let kept = goods(&store, &secret, "Cedar spoon", 2_400);
        let dropped = goods(&store, &secret, "Maple spoon", 2_600);
        let mut bad = dropped.encode().unwrap();
        let flip = bad.len() / 2;
        bad[flip] ^= 0xff;
        let dir_secret = secret_from_label("browse-directory");
        let dir_key = xonly(&dir_secret);
        let head = SeedDocument::sign(
            4,
            vec![onion('a')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        let snapshot =
            AdmissionIndex::sign(1, 20261123, 4, vec![*store.id.as_bytes()], &dir_secret).unwrap();
        let index = CatalogIndex::sign(
            1,
            20261123,
            store.record_digest().unwrap(),
            vec![*kept.content_hash().unwrap().as_bytes()],
            &secret,
        )
        .unwrap();
        {
            let mut replica = node
                .seed_replica
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            replica
                .accept_document(&head.encode().unwrap(), &dir_key)
                .unwrap();
            replica.accept_store(&store.encode().unwrap()).unwrap();
            replica.accept_listing(&kept.encode().unwrap()).unwrap();
            replica.accept_listing(&dropped.encode().unwrap()).unwrap();
            assert!(
                replica.accept_listing(&bad).is_err(),
                "a bad signature is dropped"
            );
            replica
                .accept_catalog_index(&index.encode().unwrap())
                .unwrap();
            replica
                .accept_admission_index(&snapshot.encode().unwrap(), &dir_key)
                .unwrap();
        }
        let key = store.id.to_hex();
        let (status, page) = harness::request(&node, "GET", &format!("/stores/{key}"), "");
        assert!(status.contains("200"), "{status} {page}");
        let titles: Vec<_> = page["listings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["title"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(titles, vec!["Cedar spoon".to_string()]);
        assert_eq!(page["catalogIndex"].as_array().unwrap().len(), 1);
        let (status, catalog) = harness::request(&node, "GET", "/catalog", "");
        assert!(status.contains("200"), "{status}");
        let shown: Vec<_> = catalog["listings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["storeId"] == key)
            .map(|row| row["title"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(shown, vec!["Cedar spoon".to_string()]);
    }

    #[test]
    fn replica_admission_state_reads_head_next_sequence_and_admitted_stores() {
        let dir = TempDir::new();
        assert!(
            replica_admission_state(&dir.0, NetworkMode::Testnet4).is_err(),
            "empty dir has no head"
        );
        let dir_secret = secret_from_label("state-directory");
        let dir_key = xonly(&dir_secret);
        let head = SeedDocument::sign(
            7,
            vec![onion('a')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        let store_secret = secret_from_label("state-store");
        let store_id = xonly(&store_secret);
        let admission = Admission::sign(store_id, [9u8; 32], 0, 100, &store_secret).unwrap();
        let mut replica = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        replica
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();
        replica
            .accept_admission(&admission.encode().unwrap())
            .unwrap();
        assert_eq!(replica.admission_state().unwrap(), (7, 1, vec![store_id]));

        let snapshot = AdmissionIndex::sign(3, 20261123, 7, vec![store_id], &dir_secret).unwrap();
        replica
            .accept_admission_index(&snapshot.encode().unwrap(), &dir_key)
            .unwrap();
        assert_eq!(replica.admission_state().unwrap(), (7, 4, vec![store_id]));
    }

    fn pay_fee_tx(
        chain: &crate::harness::MockChain,
        script: bitcoin::ScriptBuf,
        sats: u64,
        input_vout: u32,
    ) -> bitcoin::Transaction {
        use crate::chain::ChainSource;
        let tx = bitcoin::Transaction {
            version: bitcoin::transaction::Version::TWO,
            lock_time: bitcoin::absolute::LockTime::ZERO,
            input: vec![bitcoin::TxIn {
                previous_output: bitcoin::OutPoint {
                    txid: bitcoin::Txid::from_raw_hash(bitcoin::hashes::Hash::all_zeros()),
                    vout: input_vout,
                },
                script_sig: bitcoin::ScriptBuf::new(),
                sequence: bitcoin::Sequence::ENABLE_RBF_NO_LOCKTIME,
                witness: bitcoin::Witness::default(),
            }],
            output: vec![bitcoin::TxOut {
                value: bitcoin::Amount::from_sat(sats),
                script_pubkey: script,
            }],
        };
        chain.broadcast(&tx).unwrap();
        tx
    }

    #[test]
    fn automatic_admission_verifies_fee_issues_monotonic_obax_and_rejects_invalid_or_underpaid() {
        use crate::admission::store_fee_address;
        use crate::harness::{self, MockChain, TempDir};
        use crate::network::NetworkMode;
        use bitcoin::hashes::Hash;
        use openbazaar_protocol::{EPOCH_BLOCKS, FEE_SATS};

        let dir = TempDir::new();
        let chain = MockChain::new();
        let intro = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let dir_secret = secret_from_label("auto-admit-dir");
        let dir_key = xonly(&dir_secret);
        let head = SeedDocument::sign(
            1,
            vec![onion('a'), onion('b')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        intro
            .seed_replica
            .lock()
            .unwrap()
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();

        let (seller_a_secret, store_a) = shop("auto-seller-a", "Cedar Works");
        let (seller_b_secret, store_b) = shop("auto-seller-b", "Birch Works");
        let id_a = *store_a.id.as_bytes();
        let id_b = *store_b.id.as_bytes();

        // 1. Underpaid fee for seller A is rejected from OBAX.
        let addr_a = store_fee_address(&dir_key, &id_a, NetworkMode::Testnet4.bitcoin()).unwrap();
        let short_tx = pay_fee_tx(&chain, addr_a.script_pubkey(), FEE_SATS - 1, 1);
        chain.mine();
        let short_admit = Admission::sign(
            id_a,
            short_tx.compute_txid().to_byte_array(),
            0,
            chain.tip(),
            &seller_a_secret,
        )
        .unwrap();
        intro
            .seed_replica
            .lock()
            .unwrap()
            .accept_admission(&short_admit.encode().unwrap())
            .unwrap();
        assert!(
            intro
                .try_issue_admission_index_with(&dir_secret, &dir_key)
                .unwrap()
                .is_none(),
            "underpaid fee must not issue OBAX"
        );

        // 2. Unconfirmed full fee for seller B is rejected from OBAX until mined.
        let addr_b = store_fee_address(&dir_key, &id_b, NetworkMode::Testnet4.bitcoin()).unwrap();
        let tx_b = pay_fee_tx(&chain, addr_b.script_pubkey(), FEE_SATS, 2);
        let unconf_admit = Admission::sign(
            id_b,
            tx_b.compute_txid().to_byte_array(),
            0,
            chain.tip() + 1,
            &seller_b_secret,
        )
        .unwrap();
        intro
            .seed_replica
            .lock()
            .unwrap()
            .accept_admission(&unconf_admit.encode().unwrap())
            .unwrap();
        assert!(
            intro
                .try_issue_admission_index_with(&dir_secret, &dir_key)
                .unwrap()
                .is_none(),
            "unconfirmed fee must not issue OBAX"
        );

        // 3. Full confirmed fee for seller A issues OBAX seq 1.
        let tx_a = pay_fee_tx(&chain, addr_a.script_pubkey(), FEE_SATS, 3);
        chain.mine();
        let height_a = chain.tip();
        let admit_a = Admission::sign(
            id_a,
            tx_a.compute_txid().to_byte_array(),
            0,
            height_a,
            &seller_a_secret,
        )
        .unwrap();
        intro
            .seed_replica
            .lock()
            .unwrap()
            .accept_admission(&admit_a.encode().unwrap())
            .unwrap();
        let (seq1, bytes1) = intro
            .try_issue_admission_index_with(&dir_secret, &dir_key)
            .unwrap()
            .expect("confirmed fee issues OBAX seq 1");
        assert_eq!(seq1, 1);
        let snap1 = AdmissionIndex::decode(&bytes1).unwrap();
        snap1.verify_signer(&dir_key).unwrap();
        assert_eq!((snap1.sequence, snap1.head_sequence), (1, 1));
        // Note: mining also confirmed tx_b at height_a, whose admission already matched height_a!
        let mut expected = vec![id_a, id_b];
        expected.sort();
        assert_eq!(snap1.stores, expected);

        // 4. Idempotent when nothing changed: no redundant seq bump.
        assert!(
            intro
                .try_issue_admission_index_with(&dir_secret, &dir_key)
                .unwrap()
                .is_none(),
            "unchanged live set must not bump OBAX sequence"
        );

        // 5. Persisted atomically to disk and survives reload.
        let reloaded = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        assert_eq!(reloaded.admission_index_sequence(), 1);
        assert_eq!(reloaded.admission_index.as_ref().unwrap().stores, expected);

        // 6. A third seller joins -> monotonic seq 2.
        let (seller_c_secret, store_c) = shop("auto-seller-c", "Maple Works");
        let id_c = *store_c.id.as_bytes();
        let addr_c = store_fee_address(&dir_key, &id_c, NetworkMode::Testnet4.bitcoin()).unwrap();
        let tx_c = pay_fee_tx(&chain, addr_c.script_pubkey(), FEE_SATS, 4);
        chain.mine();
        let admit_c = Admission::sign(
            id_c,
            tx_c.compute_txid().to_byte_array(),
            0,
            chain.tip(),
            &seller_c_secret,
        )
        .unwrap();
        intro
            .seed_replica
            .lock()
            .unwrap()
            .accept_admission(&admit_c.encode().unwrap())
            .unwrap();
        let (seq2, bytes2) = intro
            .try_issue_admission_index_with(&dir_secret, &dir_key)
            .unwrap()
            .expect("new seller bumps OBAX to seq 2");
        assert_eq!(seq2, 2);
        let snap2 = AdmissionIndex::decode(&bytes2).unwrap();
        let mut expected2 = vec![id_a, id_b, id_c];
        expected2.sort();
        assert_eq!(snap2.stores, expected2);

        // 7. Advance past EPOCH_BLOCKS -> expired sellers are dropped in seq 3.
        *chain.0.tip.lock().unwrap() = chain.tip() + EPOCH_BLOCKS + 10;
        let (seq3, bytes3) = intro
            .try_issue_admission_index_with(&dir_secret, &dir_key)
            .unwrap()
            .expect("expired admissions update OBAX to seq 3");
        assert_eq!(seq3, 3);
        let snap3 = AdmissionIndex::decode(&bytes3).unwrap();
        assert!(
            snap3.stores.is_empty(),
            "all expired stores removed from OBAX"
        );
    }

    #[test]
    fn transient_chain_error_preserves_existing_obax() {
        use crate::harness::TempDir;
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let node = Node::open_local(
            &dir.0,
            crate::load_catalog(NetworkMode::Testnet4).unwrap(),
            crate::NodeConfig::offline(NetworkMode::Testnet4),
            crate::LocalConfig::headless(),
        )
        .unwrap();
        let dir_secret = secret_from_label("offline-chain-dir");
        let dir_key = xonly(&dir_secret);
        let head = SeedDocument::sign(
            1,
            vec![onion('a')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        let (seller_secret, store) = shop("offline-seller", "Oak Works");
        let id = *store.id.as_bytes();
        let admit = Admission::sign(id, [5u8; 32], 0, 100, &seller_secret).unwrap();
        let existing = AdmissionIndex::sign(2, 20261123, 1, vec![id], &dir_secret).unwrap();
        {
            let mut replica = node.seed_replica.lock().unwrap();
            replica
                .accept_document(&head.encode().unwrap(), &dir_key)
                .unwrap();
            replica.accept_admission(&admit.encode().unwrap()).unwrap();
            replica
                .accept_admission_index(&existing.encode().unwrap(), &dir_key)
                .unwrap();
        }
        assert!(
            node.try_issue_admission_index_with(&dir_secret, &dir_key)
                .is_err(),
            "offline chain must return Err rather than wiping OBAX"
        );
        let replica = node.seed_replica.lock().unwrap();
        assert_eq!(replica.admission_index_sequence(), 2);
        assert_eq!(replica.current_snapshot().unwrap().stores, vec![id]);
    }

    #[test]
    fn older_admission_cannot_downgrade_newer_admission() {
        let dir = TempDir::new();
        let mut replica = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
        let secret = secret_from_label("downgrade-seller");
        let id = xonly(&secret);
        let newer = Admission::sign(id, [2u8; 32], 0, 200, &secret).unwrap();
        let older = Admission::sign(id, [1u8; 32], 0, 100, &secret).unwrap();
        replica.accept_admission(&newer.encode().unwrap()).unwrap();
        replica.accept_admission(&older.encode().unwrap()).unwrap();
        assert_eq!(replica.admissions.get(&id).unwrap().height, 200);
        replica
            .keep_admission_page(&older.encode().unwrap())
            .unwrap();
        assert_eq!(replica.admissions.get(&id).unwrap().height, 200);
    }

    #[test]
    fn pass_introductions_filters_out_own_onion() {
        use crate::harness::{self, MockChain, TempDir};
        use crate::network::NetworkMode;

        let dir = TempDir::new();
        let chain = MockChain::new();
        let intro_a = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        let onion_a = tormail::onion_for_seed(&[1u8; 32]).to_string();
        let onion_b = tormail::onion_for_seed(&[2u8; 32]).to_string();
        let dir_secret = secret_from_label("self-filter-dir");
        let dir_key = xonly(&dir_secret);
        let head = SeedDocument::sign(
            1,
            vec![onion_a.clone(), onion_b.clone()],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        intro_a
            .seed_replica
            .lock()
            .unwrap()
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();
        intro_a
            .publish_onion(&tormail::OnionAddress::parse(&onion_a).unwrap())
            .unwrap();
        let peers: Vec<String> = intro_a
            .pass_introductions(0)
            .into_iter()
            .map(|i| i.onion)
            .collect();
        assert_eq!(peers, vec![onion_b]);
    }

    #[test]
    fn obax_propagates_from_intro_a_to_intro_b_and_moderator_via_socks5() {
        use crate::admission::store_fee_address;
        use crate::harness::{self, MockChain, TempDir};
        use crate::network::NetworkMode;
        use bitcoin::hashes::Hash;
        use openbazaar_protocol::FEE_SATS;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;

        let dir_secret = secret_from_label("socks5-prop-dir");
        let dir_key = xonly(&dir_secret);
        let onion_a = tormail::onion_for_seed(&[11u8; 32]).to_string();
        let onion_b = tormail::onion_for_seed(&[22u8; 32]).to_string();
        let head = SeedDocument::sign(
            1,
            vec![onion_a, onion_b.clone()],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();

        let chain = MockChain::new();
        let intro_a_dir = TempDir::new();
        let intro_b_dir = TempDir::new();
        let mod_dir = TempDir::new();

        let intro_a = harness::open_node(
            &intro_a_dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        intro_a
            .seed_replica
            .lock()
            .unwrap()
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();

        let intro_b_replica = Arc::new(Mutex::new(
            Replica::open(&intro_b_dir.0, crate::NetworkMode::Testnet4).unwrap(),
        ));
        intro_b_replica
            .lock()
            .unwrap()
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();

        // Start a local mock SOCKS5 proxy that speaks SOCKS5 + OBQR/OBSB directly to `intro_b_replica`.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_url = format!("socks5h://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::clone(&stop);
        let rep_srv = Arc::clone(&intro_b_replica);
        let server = thread::spawn(move || {
            listener.set_nonblocking(true).ok();
            while !stop_srv.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                // SOCKS5 greeting
                let mut g = [0u8; 2];
                if stream.read_exact(&mut g).is_err() {
                    continue;
                }
                let mut methods = vec![0u8; g[1] as usize];
                if stream.read_exact(&mut methods).is_err() {
                    continue;
                }
                // Choose username/password auth (method 2) to exercise IsolateSOCKSAuth path.
                let _ = stream.write_all(&[5, 2]);
                let mut u_hdr = [0u8; 2];
                if stream.read_exact(&mut u_hdr).is_err() {
                    continue;
                }
                let mut user = vec![0u8; u_hdr[1] as usize];
                if stream.read_exact(&mut user).is_err() {
                    continue;
                }
                let mut p_len = [0u8; 1];
                if stream.read_exact(&mut p_len).is_err() {
                    continue;
                }
                let mut pass = vec![0u8; p_len[0] as usize];
                if stream.read_exact(&mut pass).is_err() {
                    continue;
                }
                let _ = stream.write_all(&[1, 0]);
                // SOCKS5 CONNECT
                let mut req = [0u8; 5];
                if stream.read_exact(&mut req).is_err() {
                    continue;
                }
                let mut host = vec![0u8; req[4] as usize];
                if stream.read_exact(&mut host).is_err() {
                    continue;
                }
                let mut port = [0u8; 2];
                if stream.read_exact(&mut port).is_err() {
                    continue;
                }
                let _ = stream.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 80]);

                // Directory frame: OBQR or OBSB
                let mut magic = [0u8; 4];
                if stream.read_exact(&mut magic).is_err() {
                    continue;
                }
                let mut vh = [0u8; 2];
                if stream.read_exact(&mut vh).is_err() {
                    continue;
                }
                let kind = vh[1];
                if &magic == tormail::query_magic(false) {
                    let mut id = [0u8; 32];
                    if stream.read_exact(&mut id).is_err() {
                        continue;
                    }
                    let request_body = if tormail::query_kind_has_body(kind) {
                        let mut lb = [0u8; 4];
                        if stream.read_exact(&mut lb).is_err() {
                            continue;
                        }
                        let len = u32::from_le_bytes(lb) as usize;
                        if len > tormail::MAX_QUERY_LEN {
                            continue;
                        }
                        let mut body = vec![0u8; len];
                        if len > 0 && stream.read_exact(&mut body).is_err() {
                            continue;
                        }
                        body
                    } else {
                        Vec::new()
                    };
                    let reply = rep_srv
                        .lock()
                        .unwrap()
                        .answer_with_body(kind, &id, &request_body);
                    match reply {
                        Some(body) => {
                            let _ = stream.write_all(&[0]);
                            let _ = stream.write_all(&(body.len() as u32).to_le_bytes());
                            let _ = stream.write_all(&body);
                        }
                        None => {
                            let _ = stream.write_all(&[1, 0, 0, 0, 0]);
                        }
                    }
                } else if &magic == tormail::submit_magic(false) {
                    let mut lb = [0u8; 4];
                    if stream.read_exact(&mut lb).is_err() {
                        continue;
                    }
                    let len = u32::from_le_bytes(lb) as usize;
                    let mut body = vec![0u8; len];
                    if len > 0 && stream.read_exact(&mut body).is_err() {
                        continue;
                    }
                    let mut rep = rep_srv.lock().unwrap();
                    let ok = match kind {
                        tormail::SUBMIT_STORE => rep.accept_store(&body).is_ok(),
                        tormail::SUBMIT_ADMISSION => rep.accept_admission(&body).is_ok(),
                        tormail::SUBMIT_ADMISSION_INDEX => {
                            rep.accept_admission_index(&body, &dir_key).is_ok()
                        }
                        _ => false,
                    };
                    let _ = stream.write_all(&[if ok { 0 } else { 1 }]);
                }
            }
        });

        // Seller pays fee, signs admission, submits store + admission to intro_a and intro_b via SOCKS5.
        let (seller_secret, store) = shop("socks5-seller", "Harbor Craft");
        let id = *store.id.as_bytes();
        let addr = store_fee_address(&dir_key, &id, NetworkMode::Testnet4.bitcoin()).unwrap();
        let tx = pay_fee_tx(&chain, addr.script_pubkey(), FEE_SATS, 10);
        chain.mine();
        let admit = Admission::sign(
            id,
            tx.compute_txid().to_byte_array(),
            0,
            chain.tip(),
            &seller_secret,
        )
        .unwrap();

        // Simulate vendor submitting store + admission through SOCKS5 proxy (no Arti tor-client created).
        let vendor_state = TempDir::new();
        let vendor_transport = DirectoryTransport::open_socks5(&proxy_url, false).unwrap();
        assert_eq!(vendor_transport.arti_opens(), 0);
        assert!(submit_record(
            &vendor_transport,
            &onion_b,
            tormail::SUBMIT_STORE,
            &store.encode().unwrap()
        )
        .unwrap());
        assert!(submit_record(
            &vendor_transport,
            &onion_b,
            tormail::SUBMIT_ADMISSION,
            &admit.encode().unwrap()
        )
        .unwrap());
        assert!(
            !vendor_state.0.join("state").exists(),
            "SOCKS5 path must not open Arti"
        );

        // intro_a receives admission, auto-issues OBAX seq 1, and propagates to intro_b via SOCKS5.
        intro_a
            .seed_replica
            .lock()
            .unwrap()
            .accept_admission(&admit.encode().unwrap())
            .unwrap();
        let (seq, obax_bytes) = intro_a
            .try_issue_admission_index_with(&dir_secret, &dir_key)
            .unwrap()
            .expect("intro_a issues OBAX seq 1");
        assert_eq!(seq, 1);
        let intro_transport = DirectoryTransport::open_socks5(&proxy_url, false).unwrap();
        assert!(submit_record(
            &intro_transport,
            &onion_b,
            tormail::SUBMIT_ADMISSION_INDEX,
            &obax_bytes
        )
        .unwrap());

        // Moderator pulls from intro_b via SOCKS5 and sees the seller admitted!
        let source_b = Introduction {
            onion: onion_b,
            transport: DirectoryTransport::open_socks5(&proxy_url, false).unwrap(),
        };
        let mut moderator = Replica::open(&mod_dir.0, crate::NetworkMode::Testnet4).unwrap();
        moderator.pull(&[&source_b], &dir_key, [0u8; 32]).unwrap();
        assert_eq!(moderator.admission_index_sequence(), 1);
        assert!(
            moderator.snapshot_names(&id),
            "moderator received OBAX naming the seller"
        );
        assert!(
            moderator.stores.contains_key(&id),
            "moderator fetched the seller's store record"
        );

        stop.store(true, Ordering::Relaxed);
        server.join().unwrap();
    }

    #[test]
    fn snapshot_admitted_store_wants_and_pulls_listings() {
        let dir_secret = secret_from_label("snapshot-listings-dir");
        let dir_key = xonly(&dir_secret);
        let (store_secret, store) = shop("snapshot-listings-shop", "Cedar Workshop");
        let listing = goods(&store, &store_secret, "Cedar bowl", 4_200);
        let head = SeedDocument::sign(
            4,
            vec![onion('a')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();
        let snapshot =
            AdmissionIndex::sign(1, 20261128, 4, vec![*store.id.as_bytes()], &dir_secret).unwrap();

        let intro_dir = TempDir::new();
        let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();
        intro.accept_store(&store.encode().unwrap()).unwrap();
        intro.accept_listing(&listing.encode().unwrap()).unwrap();
        intro
            .accept_admission_index(&snapshot.encode().unwrap(), &dir_key)
            .unwrap();

        let peer_dir = TempDir::new();
        let mut peer = Replica::open(&peer_dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.pull(&[&intro], &dir_key, [0u8; 32]).unwrap();
        assert!(
            peer.listing_wanted(store.id.as_bytes(), &[0u8; 32]),
            "snapshot-admitted store wants listings"
        );
        assert_eq!(
            peer.listings.len(),
            1,
            "snapshot-admitted store listings are pulled from introduction"
        );

        let mut catalog = Catalog {
            stores: vec![],
            moderator: fixture_catalog().moderator,
            listings: vec![],
        };
        peer.apply(
            &mut catalog,
            StoreId::from_bytes([1u8; 32]),
            |_| false,
            |_| false,
        );
        assert_eq!(catalog.stores.len(), 1);
        assert_eq!(catalog.listings.len(), 1);
        assert_eq!(catalog.listings[0].title, "Cedar bowl");
    }

    #[test]
    fn missing_listing_hashes_are_reconciled_after_partial_hold() {
        let dir_secret = secret_from_label("reconcile-dir");
        let dir_key = xonly(&dir_secret);
        let (store_secret, store) = shop("reconcile-shop", "Cedar Workshop");
        let first = goods(&store, &store_secret, "Cedar spoon", 2_400);
        let second = goods(&store, &store_secret, "Maple spoon", 2_600);
        let first_hash = *first.content_hash().unwrap().as_bytes();
        let second_hash = *second.content_hash().unwrap().as_bytes();
        let digest = store.record_digest().unwrap();
        let index = CatalogIndex::sign(
            1,
            20261219,
            digest,
            vec![first_hash, second_hash],
            &store_secret,
        )
        .unwrap();
        let head = SeedDocument::sign(
            4,
            vec![onion('a')],
            DirectoryTerms::standard(dir_key),
            None,
            &dir_secret,
        )
        .unwrap();

        let intro_dir = TempDir::new();
        let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro
            .accept_document(&head.encode().unwrap(), &dir_key)
            .unwrap();
        intro.accept_store(&store.encode().unwrap()).unwrap();
        intro
            .accept_catalog_index(&index.encode().unwrap())
            .unwrap();
        intro.accept_listing(&first.encode().unwrap()).unwrap();
        intro.accept_listing(&second.encode().unwrap()).unwrap();

        let peer_dir = TempDir::new();
        let mut peer = Replica::open(&peer_dir.0, crate::NetworkMode::Testnet4).unwrap();
        peer.follow(*store.id.as_bytes()).unwrap();
        peer.accept_store(&store.encode().unwrap()).unwrap();
        peer.accept_catalog_index(&index.encode().unwrap()).unwrap();
        peer.accept_listing(&first.encode().unwrap()).unwrap();
        assert!(peer.holds_listing(store.id.as_bytes()));
        assert!(
            peer.listing_pull_needed(store.id.as_bytes()),
            "one listing must not skip the rest of the index"
        );
        assert_eq!(
            peer.missing_listing_hashes(store.id.as_bytes()),
            vec![second_hash]
        );

        peer.pull(&[&intro], &dir_key, [0u8; 32]).unwrap();
        assert!(!peer.listing_pull_needed(store.id.as_bytes()));
        let titles: BTreeSet<_> = peer
            .listings
            .values()
            .map(|listing| listing.title.clone())
            .collect();
        assert_eq!(
            titles,
            BTreeSet::from(["Cedar spoon".into(), "Maple spoon".into()])
        );
    }

    #[test]
    fn free_discovery_shows_unpaid_store_without_follow_or_admission() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let (store_secret, store) = shop("free-disc-shop", "Cedar Workshop");
        let listing = goods(&store, &store_secret, "Cedar spoon", 2_400);
        let hash = *listing.content_hash().unwrap().as_bytes();
        let index = CatalogIndex::sign(
            1,
            20261219,
            store.record_digest().unwrap(),
            vec![hash],
            &store_secret,
        )
        .unwrap();

        let intro_dir = TempDir::new();
        let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
        intro.accept_store(&store.encode().unwrap()).unwrap();
        intro
            .accept_catalog_index(&index.encode().unwrap())
            .unwrap();
        intro.accept_listing(&listing.encode().unwrap()).unwrap();
        assert!(
            !intro.discovery_inv().is_empty(),
            "introductions advertise unpaid stores in INV"
        );

        let buyer_dir = TempDir::new();
        let chain = harness::MockChain::new();
        let buyer = harness::open_node(
            &buyer_dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        buyer.pull_directory(&[&intro]).unwrap();

        assert!(
            buyer
                .discovery
                .lock()
                .unwrap()
                .get(store.id.as_bytes())
                .is_some(),
            "buyer discovery holds the unpaid store"
        );
        assert!(
            buyer
                .catalog()
                .stores
                .iter()
                .any(|have| have.id == store.id),
            "refresh_market merges discovered store into the catalog"
        );
        assert!(
            buyer
                .catalog()
                .listings
                .iter()
                .any(|have| have.title == "Cedar spoon"),
            "buyer sees the unpaid listing metadata"
        );
        assert!(
            !buyer
                .seed_replica
                .lock()
                .unwrap()
                .followed
                .contains(store.id.as_bytes()),
            "discovery must not create a follow"
        );
        assert!(
            !buyer
                .seed_replica
                .lock()
                .unwrap()
                .admissions
                .contains_key(store.id.as_bytes()),
            "discovery must not create an admission"
        );
        assert!(
            buyer.replicas().follows.is_empty(),
            "replicas.obv follows stay empty"
        );
        assert!(
            buyer.replicas().admitted.is_empty(),
            "replicas.obv admitted stays empty"
        );
        let refuse = |_: &Admission| false;
        assert!(
            !buyer
                .seed_replica
                .lock()
                .unwrap()
                .show_store(store.id.as_bytes(), &refuse),
            "show_store stays false so admitted_replica_urls does not widen"
        );
        assert!(
            buyer.admitted_replica_urls().is_empty(),
            "discovered stores must not schedule full HTTP/image replication"
        );
        assert!(buyer.media.get(&[0u8; 32]).is_none());
    }

    #[test]
    fn directory_submit_feeds_discovery_without_images() {
        use crate::harness::{self, TempDir};
        use crate::network::NetworkMode;

        let (store_secret, store) = shop("submit-disc-shop", "Maple Goods");
        let listing = goods(&store, &store_secret, "Maple bowl", 3_100);
        let hash = *listing.content_hash().unwrap().as_bytes();
        let index = CatalogIndex::sign(
            1,
            20261219,
            store.record_digest().unwrap(),
            vec![hash],
            &store_secret,
        )
        .unwrap();

        let dir = TempDir::new();
        let chain = harness::MockChain::new();
        let node = harness::open_node(
            &dir.0,
            NetworkMode::Testnet4,
            &chain,
            1,
            harness::unreachable_escrow(),
        );
        assert!(node.directory_submit(tormail::SUBMIT_STORE, &store.encode().unwrap()));
        assert!(node.directory_submit(tormail::SUBMIT_CATALOG_INDEX, &index.encode().unwrap()));
        assert!(node.directory_submit(tormail::SUBMIT_LISTING, &listing.encode().unwrap()));
        assert!(node
            .discovery
            .lock()
            .unwrap()
            .get(store.id.as_bytes())
            .is_some());
        assert!(node
            .catalog()
            .listings
            .iter()
            .any(|have| have.title == "Maple bowl"));
        assert!(node.admitted_replica_urls().is_empty());
    }
}
