//! Monero direct pay on this node, over [`openbazaar_xmr`].
//!
//! Every node wallet (`wallets/node`, `wallets/store-*`) has a Monero wallet
//! next to its bitcoin one, from the same phrase (`seed.rs`, path
//! `m/1984'/coin'/5'/0'`):
//!
//! | tier | file in `wallets/<name>/` | sealed with | holds |
//! |---|---|---|---|
//! | receive | `xmr-watch.obv` | vault key | private view key, public spend key |
//! | receive | `xmr-state.obv` | vault key | scanned height, outputs, next subaddress |
//! | spend | `spend.obv` (shared) | spend key | the phrase; the Monero spend key is derived from it for one signature |
//!
//! So a locked node still scans, issues subaddresses, and marks orders paid.
//! A wallet made before Monero existed gets its view keys from `seed.obv`
//! while that exists, or at the first unlock.
//!
//! Monero is off until `ob-node serve --xmr-daemon URL` (no default node, no
//! light-wallet server). Stores opt in one by one (`PUT /xmr/stores`), which
//! signs the store's v3 record again with `acceptsXmr` set. Checkout and the
//! catalog read the flag from the signed record only. `xmr-stores.obv` keeps
//! the choice for the demo stores, whose records are rebuilt from fixtures at
//! every boot. The node's own store opts in the same way and is paid by
//! buyers on other nodes through a sale (see `sale.rs`). Escrow is Bitcoin-only.

mod checkout;
mod http;
mod pay;
#[cfg(test)]
mod pool_tests;
mod rate;
mod sale;
#[cfg(test)]
mod sale_tests;
mod send;
#[cfg(test)]
mod send_tests;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use bitcoin::secp256k1::SecretKey;
use openbazaar_protocol::{Catalog, Store};
use openbazaar_xmr::{BackendStatus, PoolWatch, SpendKey, ViewKeys, XmrChain, XmrNetwork, XmrWallet};
use serde_json::{json, Value};

use crate::buyer_orders::now_secs;
use crate::network::NetworkMode;
use crate::seed::Seed;
use crate::vault::Vault;
use crate::wallet_keys::{self, SEED_FILE};
use crate::{Egress, Error, Node};

pub(crate) use checkout::{add_xmr_flags, catalog_response, rail_of};
pub(crate) use http::response;
pub(crate) use pay::XmrTerms;
pub(crate) use sale::{add_terms, follow_seller, payment_from_terms};
pub(crate) use send::XmrSendTerms;

const WATCH_FILE: &str = "xmr-watch.obv";
const STATE_FILE: &str = "xmr-state.obv";
const STORES_FILE: &str = "xmr-stores.obv";
/// Blocks per sync step. One step is one request over Tor (see the daemon's
/// chunk size), and the wallet saves its height when the step returns, so a
/// later failure does not throw away a scan that already finished.
const SYNC_BLOCKS: u64 = 4;
/// Requests per wallet per round, so one wallet far behind does not starve the others.
const SYNC_STEPS: usize = 20;
/// A round ends after the step that passes this, so progress over a slow
/// (Tor) node is saved and shown every few minutes.
const SYNC_ROUND: Duration = Duration::from_secs(120);

/// One Monero wallet. `wallet` is `None` until its view keys are known.
pub(crate) struct Slot {
    dir: PathBuf,
    pub(crate) wallet: Option<XmrWallet>,
    pub(crate) last_sync: Option<u64>,
    pub(crate) error: Option<String>,
    /// Incoming payments in the mempool. Memory only, never saved, never counted.
    pub(crate) pool: PoolWatch,
}

impl Slot {
    fn open(dir: &Path, vault: &Vault, network: NetworkMode) -> Result<Self, Error> {
        let keys = match vault.read_sealed(&dir.join(WATCH_FILE))? {
            Some(bytes) => Some(ViewKeys::decode(&bytes).map_err(Error::Detail)?),
            None if dir.join(SEED_FILE).exists() => {
                let seed = Seed::load_or_create(&dir.join(SEED_FILE), vault, network)?;
                Some(write_view_keys(dir, vault, &seed)?)
            }
            None => None,
        };
        let mut slot = Self { dir: dir.to_path_buf(), wallet: None, last_sync: None, error: None, pool: PoolWatch::default() };
        if let Some(keys) = keys {
            slot.load(keys, vault, network)?;
        }
        Ok(slot)
    }

    fn load(&mut self, keys: ViewKeys, vault: &Vault, network: NetworkMode) -> Result<(), Error> {
        let wallet = match vault.read_sealed(&self.dir.join(STATE_FILE))? {
            Some(bytes) => XmrWallet::decode(&bytes, network.monero(), keys).map_err(Error::Detail)?,
            None => XmrWallet::new(network.monero(), keys),
        };
        self.wallet = Some(wallet);
        Ok(())
    }

    pub(crate) fn save(&self, vault: &Vault) -> Result<(), Error> {
        match &self.wallet {
            Some(wallet) => vault.write_sealed(&self.dir.join(STATE_FILE), &wallet.encode()),
            None => Ok(()),
        }
    }
}

fn write_view_keys(dir: &Path, vault: &Vault, seed: &Seed) -> Result<ViewKeys, Error> {
    let keys = SpendKey::from_seed_secret(&seed.monero_secret()).view_keys();
    vault.write_sealed(&dir.join(WATCH_FILE), &keys.encode())?;
    Ok(keys)
}

pub(crate) struct XmrNode {
    network: NetworkMode,
    pub(crate) vault: Vault,
    chain: OnceLock<Arc<dyn XmrChain>>,
    buyer: Mutex<Slot>,
    stores: BTreeMap<String, Mutex<Slot>>,
    accepts: Mutex<BTreeSet<String>>,
    accepts_path: PathBuf,
    pub(crate) rate: rate::XmrRate,
    jobs: pay::XmrJobs,
    /// Held while the node wallet signs and broadcasts, so an order payment
    /// and a send never pick the same outputs.
    spending: Mutex<()>,
}

fn guard<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

impl XmrNode {
    /// `wallets` names each wallet directory under `dir/wallets`: the buyer's, then `(seller, dir name)`.
    pub(crate) fn open(
        dir: &Path,
        vault: &Vault,
        network: NetworkMode,
        sellers: &[(String, String)],
        egress: Egress,
    ) -> Result<Self, Error> {
        let wallets = dir.join("wallets");
        let buyer = Slot::open(&wallets.join("node"), vault, network)?;
        let mut stores = BTreeMap::new();
        for (seller, name) in sellers {
            stores.insert(seller.clone(), Mutex::new(Slot::open(&wallets.join(name), vault, network)?));
        }
        let accepts_path = dir.join(STORES_FILE);
        let accepts = read_accepts(&accepts_path, vault)?;
        Ok(Self {
            network,
            vault: vault.clone(),
            chain: OnceLock::new(),
            buyer: Mutex::new(buyer),
            stores,
            accepts: Mutex::new(accepts),
            accepts_path,
            rate: rate::XmrRate::new(egress),
            jobs: pay::XmrJobs::new(),
            spending: Mutex::new(()),
        })
    }

    pub(crate) fn xmr_network(&self) -> XmrNetwork {
        self.network.monero()
    }

    pub(crate) fn chain(&self) -> Option<&Arc<dyn XmrChain>> {
        self.chain.get()
    }

    pub(crate) fn buyer(&self) -> MutexGuard<'_, Slot> {
        guard(&self.buyer)
    }

    pub(crate) fn store(&self, seller: &str) -> Option<MutexGuard<'_, Slot>> {
        self.stores.get(seller).map(guard)
    }

    /// Remember a demo store's choice for the next boot.
    fn save_accepts(&self, seller: &str, accept: bool) -> Result<(), String> {
        let mut accepts = guard(&self.accepts);
        if accept {
            accepts.insert(seller.to_string());
        } else {
            accepts.remove(seller);
        }
        let list: Vec<&String> = accepts.iter().collect();
        let bytes = serde_json::to_vec(&list).map_err(|err| err.to_string())?;
        self.vault.write_sealed(&self.accepts_path, &bytes).map_err(|err| err.to_string())
    }
}

fn read_accepts(path: &Path, vault: &Vault) -> Result<BTreeSet<String>, Error> {
    match vault.read_sealed(path)? {
        Some(bytes) => Ok(serde_json::from_slice::<Vec<String>>(&bytes)
            .map_err(|_| Error::Detail(format!("{STORES_FILE} could not be read")))?
            .into_iter()
            .collect()),
        None => Ok(BTreeSet::new()),
    }
}

/// Sign each demo store that opted in to Monero again with `acceptsXmr`.
pub(crate) fn apply_signed_accepts(dir: &Path, vault: &Vault, catalog: &mut Catalog, network: NetworkMode) -> Result<(), Error> {
    let accepts = read_accepts(&dir.join(STORES_FILE), vault)?;
    for store in &mut catalog.stores {
        if !accepts.contains(&store.name) {
            continue;
        }
        let Some(secret) = crate::fixture_secret(store, network) else { continue };
        *store = with_xmr(store, true, &secret).map_err(Error::Protocol)?;
    }
    Ok(())
}

/// `store` signed again with `accept` as its Monero flag.
fn with_xmr(store: &Store, accept: bool, secret: &SecretKey) -> Result<Store, openbazaar_protocol::Error> {
    let mut next = store.clone();
    if let Some(details) = next.details.as_mut() {
        details.accepts_xmr = accept;
    }
    next.resign(secret)
}

pub(crate) const NEEDS_DAEMON: &str = "Monero is off on this node. Start it with --xmr-daemon.";

/// Why a store's Monero choice could not change.
pub(crate) enum AcceptError {
    Unknown(String),
    Locked,
    /// The own store cannot take Monero until `--xmr-daemon` is set.
    Off,
    Failed(String),
}

impl Node {
    /// What the store named `seller` signed about Monero.
    pub(crate) fn accepts_xmr(&self, seller: &str) -> bool {
        self.catalog()
            .stores
            .iter()
            .find(|store| store.name == seller)
            .and_then(|store| store.details.as_ref())
            .is_some_and(|details| details.accepts_xmr)
    }

    /// Opt a store in or out by signing its record again. Only stores whose
    /// Monero wallets this node holds; the own store's key needs an unlock.
    pub(crate) fn set_accepts_xmr(&self, seller: &str, accept: bool) -> Result<(), AcceptError> {
        let store = self.seller_store(seller).map_err(AcceptError::Unknown)?;
        if store.id == self.own_store {
            if accept && (!self.monero_on() || self.xmr.chain().is_none()) {
                return Err(AcceptError::Off);
            }
            let secret = self.store_secret(&store.id).ok_or(AcceptError::Locked)?;
            let rating = store.rating.unwrap_or(openbazaar_protocol::ContentRating::General);
            let rails = crate::own_store::Rails { xmr: accept, ..crate::own_store::Rails::of(Some(&store)) };
            return self.publish_own(rating, rails, &secret).map_err(|err| AcceptError::Failed(err.to_string()));
        }
        if !self.xmr.stores.contains_key(seller) {
            return Err(AcceptError::Unknown("That seller has no wallet on this node.".into()));
        }
        if store.details.is_none() {
            return Err(AcceptError::Unknown("That store's record cannot carry a Monero choice.".into()));
        }
        let secret = self
            .store_secret(&store.id)
            .ok_or_else(|| AcceptError::Unknown("This node does not hold that store's key.".into()))?;
        let signed = with_xmr(&store, accept, &secret).map_err(|err| AcceptError::Failed(err.to_string()))?;
        self.xmr.save_accepts(seller, accept).map_err(AcceptError::Failed)?;
        let mut catalog = self.catalog_mut();
        if let Some(old) = catalog.stores.iter_mut().find(|old| old.id == signed.id) {
            *old = signed;
        }
        Ok(())
    }

    pub(crate) fn xmr_stores_value(&self) -> Value {
        json!({
            "network": self.xmr.xmr_network().as_str(),
            "enabled": self.xmr.chain().is_some(),
            "stores": self.own_xmr_value().into_iter().chain(self.xmr.stores.keys().map(|seller| json!({ "seller": seller, "acceptsXmr": self.accepts_xmr(seller) }))).collect::<Vec<_>>(),
        })
    }

    /// The own store's row in `GET /xmr/stores`, once it is set up and has a record.
    fn own_xmr_value(&self) -> Option<Value> {
        if !self.own_store_set_up() {
            return None;
        }
        let store = self.own_record()?;
        let accepts = store.details.is_some_and(|details| details.accepts_xmr);
        let problem = (accepts && self.xmr.chain().is_none()).then_some(NEEDS_DAEMON);
        Some(json!({ "seller": store.name, "own": true, "acceptsXmr": accepts, "problem": problem }))
    }

    /// The seller's Monero wallet: the node wallet for the own store, else a demo store slot.
    pub(crate) fn xmr_seller_slot(&self, seller: &str) -> Option<MutexGuard<'_, Slot>> {
        if self.own_record().is_some_and(|store| store.name == seller) {
            return Some(self.xmr.buyer());
        }
        self.xmr.store(seller)
    }

    /// Whether this node holds a Monero wallet that can take that seller's orders.
    fn xmr_holds_wallet(&self, seller: &str) -> bool {
        self.own_record().is_some_and(|store| store.name == seller) || self.xmr.stores.contains_key(seller)
    }
}

impl XmrNode {

    pub(crate) fn backend_value(&self) -> Value {
        let status = match self.chain() {
            Some(chain) => chain.status(),
            None => BackendStatus::off(self.xmr_network()),
        };
        let mut value = status.value();
        value["scannedHeight"] = json!(self.buyer().wallet.as_ref().and_then(XmrWallet::scanned));
        value
    }

    fn slots(&self) -> impl Iterator<Item = &Mutex<Slot>> {
        std::iter::once(&self.buyer).chain(self.stores.values())
    }
}

impl Node {
    /// Use `chain` for Monero. Without one, Monero checkout and pay are refused.
    pub fn set_xmr_chain(&self, chain: Arc<dyn XmrChain>) -> Result<(), String> {
        self.xmr.chain.set(chain).map_err(|_| "the Monero daemon is already set".to_string())
    }

    /// Derive view keys for wallets that had only a spend tier, while unlocked.
    fn xmr_fill_keys(&self) {
        let Ok(key) = self.lock.spend_key() else { return };
        for slot in self.xmr.slots() {
            let mut slot = guard(slot);
            if slot.wallet.is_some() {
                continue;
            }
            let loaded = wallet_keys::spend_seed(&slot.dir, &key, self.network)
                .and_then(|seed| write_view_keys(&slot.dir, &self.xmr.vault, &seed))
                .and_then(|keys| slot.load(keys, &self.xmr.vault, self.network));
            if let Err(err) = loaded {
                slot.error = Some(err.to_string());
            }
        }
    }

    /// One Monero round: sync every wallet, then update Monero orders and sales. Returns how many changed.
    pub fn xmr_sync_once(&self) -> Result<usize, String> {
        let chain = self.xmr.chain().ok_or("Monero is off")?.clone();
        self.xmr_fill_keys();
        let mut failed = None;
        for slot in self.xmr.slots() {
            // A queued spend is one request, and it has to go out before the
            // next wallet's scan. The scan used to hold this thread for the
            // whole round, so a payment sat in memory until every wallet finished.
            self.run_xmr_pay_job(Duration::ZERO);
            if let Err(err) = self.sync_slot(slot, chain.as_ref()) {
                failed = Some(err);
            }
        }
        self.poll_xmr_escrows();
        let changed = self.xmr_update_orders() + self.xmr_update_sales();
        match failed {
            Some(err) if changed == 0 => Err(err),
            _ => Ok(changed),
        }
    }

    /// Write a finished step back before the next request starts.
    fn keep_height(&self, slot: &Mutex<Slot>, copy: &openbazaar_xmr::XmrWallet) -> Result<(), String> {
        let mut slot = guard(slot);
        let Some(wallet) = slot.wallet.as_mut() else { return Ok(()) };
        if wallet.merge_sync(copy.clone()) {
            slot.save(&self.xmr.vault).map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    /// Sync a copy of the wallet without holding its lock, then merge it back.
    fn sync_slot(&self, slot: &Mutex<Slot>, chain: &dyn XmrChain) -> Result<(), String> {
        let mut copy = {
            let slot = guard(slot);
            let Some(mut copy) = slot.wallet.clone() else { return Ok(()) };
            // A wallet that has never saved a height still has to cover payments
            // that arrived while no daemon would answer. The watch file is written
            // when the wallet is created; Monero's block time is about two minutes.
            if copy.scanned().is_none() && copy.sync_from().is_none() {
                let age = std::fs::metadata(slot.dir.join(WATCH_FILE))
                    .and_then(|meta| meta.modified())
                    .ok()
                    .and_then(|time| time.elapsed().ok());
                let blocks = age.map(|age| age.as_secs() / 120 + 30).unwrap_or(30);
                copy.cover_unscanned(blocks);
            }
            copy
        };
        let mut result = Ok(());
        let started = Instant::now();
        for _ in 0..SYNC_STEPS {
            match copy.sync_step(chain, SYNC_BLOCKS) {
                Ok(step) => {
                    // Save before the next request. A later daemon that never
                    // answers must not throw away a height already scanned.
                    self.keep_height(slot, &copy)?;
                    if step.caught_up() || started.elapsed() >= SYNC_ROUND {
                        break;
                    }
                }
                Err(err) => {
                    result = Err(err);
                    break;
                }
            }
        }
        {
            let mut slot = guard(slot);
            match &result {
                Ok(()) => {
                    slot.last_sync = Some(now_secs());
                    slot.error = None;
                }
                // The backend reports itself as connecting; a chain error here is not news yet.
                Err(_) if chain.status().connecting => slot.error = None,
                Err(err) => slot.error = Some(err.clone()),
            }
        }
        if result.is_ok() {
            self.refresh_pool(slot, chain);
        }
        result
    }

    /// Check the mempool for incoming payments. A failure is logged and
    /// changes nothing else: not the sync error, not the next block scan.
    fn refresh_pool(&self, slot: &Mutex<Slot>, chain: &dyn XmrChain) {
        let (mut pool, wallet) = {
            let mut slot = guard(slot);
            let Some(wallet) = slot.wallet.clone() else { return };
            (std::mem::take(&mut slot.pool), wallet)
        };
        if let Err(err) = pool.refresh(&wallet, chain) {
            eprintln!("ob-node: Monero mempool: {err}");
        }
        guard(slot).pool = pool;
    }

    /// Sync and pay on one thread until `stop`: payments as they are queued, a sync every `every`.
    pub(crate) fn run_xmr(&self, every: Duration, stop: &AtomicBool) {
        while self.xmr.chain().is_none() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        // A queued payment lives only in memory. After a restart nothing is
        // sending it, so the order can be paid again.
        let stuck: Vec<String> = self
            .orders()
            .on_network()
            .filter(|order| order.paying && order.pay_txid.is_none())
            .map(|order| order.id.clone())
            .collect();
        for id in stuck {
            let _ = self.orders().update(&id, |order| order.paying = false);
        }
        let mut next_sync = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            if Instant::now() >= next_sync {
                match self.xmr_sync_once() {
                    Ok(0) => {}
                    Ok(changed) => eprintln!("ob-node: {changed} Monero order status change(s)"),
                    Err(err) => eprintln!("ob-node: Monero: {err}"),
                }
                next_sync = Instant::now() + every;
            }
            self.run_xmr_pay_job(Duration::from_millis(250));
        }
    }
}
