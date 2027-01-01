//! Local shop node: signed fixture catalog, sealed orders, checkout rails,
//! a node wallet, and a chain watcher.
//!
//! The HTTP server listens on loopback. Catalog, order mail, reviews, and
//! escrow mail for a node on another machine go through this process's Tor
//! client to that node's sale onion (`--remote`). A redirect off that onion
//! is not followed. `--onion` accepts one sealed letter on a v3 onion and
//! serves the same public shop routes there. It also answers a seed-document
//! query from the introduction replica. Wallet, escrow spend, and mail
//! secrets stay closed. `send-letter` dials that onion with Arti, or posts
//! to a loopback `http://` URL. A clearnet host is refused before a socket opens.
//! The server broadcasts a transaction only when `POST /orders/{id}/pay`
//! asks it to, with a spend ticket the user confirmed, while the wallet is
//! unlocked ([`wallet_lock`], [`spend_tickets`]).

#![forbid(unsafe_code)]

mod addresses;
mod admission;
mod backoff;
mod browser;
mod build_info;
mod buyer_light;
mod buyer_orders;
mod chain;
mod chain_backend;
mod chain_filters;
mod checkout_terms;
mod classifieds;
mod classifieds_http;
mod coin_locks;
mod coin_provenance;
mod coins;
mod commerce_draft;
mod commerce_http;
mod coupons;
mod directory;
mod directory_head;
mod discovery;
mod discovery_curation;
mod discovery_journal;
mod discovery_mesh;
mod discovery_peers;
mod discovery_push;
mod discovery_quota;
mod discovery_rank;
mod discovery_transport;
mod dms;
mod dms_http;
mod egress;
mod escrow_bump;
mod escrow_buyer;
mod escrow_choice;
mod escrow_dispute_fee;
mod escrow_fee;
mod escrow_fixture;
mod escrow_http;
mod escrow_limits;
mod escrow_mail;
mod escrow_moderator;
mod escrow_outbox;
mod escrow_rulings;
mod escrow_store;
mod escrow_tracking;
mod escrow_vendor;
mod fiat;
mod guest_checkout;
mod head_plan;
mod http;
mod http_guard;
mod http_parse;
mod image_sanitize;
mod instructions;
mod labelers;
mod letter_auth;
mod lightning;
mod listing_bulk;
mod catalog_import;
mod listing_drafts;
mod live_stock;
mod lock_http;
mod mail_drop;
mod media;
mod messages;
mod moderator_http;
mod moderator_identity;
mod moderator_track;
mod moderators;
mod network;
mod nostr;
mod nostr_http;
mod nostr_publish;
mod offers;
mod onion_mail;
mod order_mail;
mod order_terms;
mod orders;
mod own_listings;
mod own_store;
mod pairing;
mod pay_bump;
mod pay_order;
mod peer_http;
mod public_http;
mod rates;
mod remote;
mod remote_orders;
mod replicas;
mod reputation;
mod return_case;
mod review_publish;
mod reviews;
mod reviews_http;
mod sale_gate;
mod sale_terms;
mod sales;
mod sales_http;
mod seed;
mod seeds;
mod spend_tickets;
mod stock;
mod store_http;
mod store_profile;
mod stores;
mod test_network;
mod tor_socks;
mod tor_status;
mod tracking;
mod tx_watch;
mod vacation;
mod vault;
mod vault_key;
mod vendor_labels;
mod wallet;
mod wallet_http;
mod wallet_keys;
mod wallet_lock;
mod wallet_send;
mod wallet_session;
mod wallet_restore;
mod watch;
mod xmr;
mod xmr_escrow;
mod zec;

#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod buyer_light_tests;
#[cfg(test)]
mod checkout_tests;
#[cfg(test)]
mod classifieds_tests;
#[cfg(test)]
mod coins_tests;
#[cfg(test)]
mod discovery_phase2_tests;
#[cfg(test)]
mod discovery_phase3_tests;
#[cfg(test)]
mod discovery_phase4_tests;
#[cfg(test)]
mod dms_tests;
#[cfg(test)]
mod fee_schedule_tests;
#[cfg(test)]
mod harness;
#[cfg(test)]
mod lock_receive_tests;
#[cfg(test)]
mod lock_tests;
#[cfg(test)]
mod wallet_restore_tests;
#[cfg(test)]
mod multinode_dropped_fee_tests;
#[cfg(test)]
mod multinode_durable_tests;
#[cfg(test)]
mod multinode_fee_tests;
#[cfg(test)]
mod multinode_moderator_tests;
#[cfg(test)]
mod multinode_payment_tests;
#[cfg(test)]
mod multinode_refund_tests;
#[cfg(test)]
mod multinode_review_tests;
#[cfg(test)]
mod multinode_seller_tests;
#[cfg(test)]
mod multinode_tests;
#[cfg(test)]
mod multinode_variant_tests;
#[cfg(test)]
mod offers_tests;
#[cfg(test)]
mod own_store_tests;
#[cfg(test)]
mod pay_bump_tests;
#[cfg(test)]
mod payment_tests;
#[cfg(test)]
mod record_magics_tests;
#[cfg(test)]
mod catalog_import_tests;
#[cfg(test)]
mod seller_store_tests;
#[cfg(test)]
mod stores_tests;
#[cfg(test)]
mod surface_tests;
#[cfg(test)]
mod vacation_tests;
#[cfg(test)]
mod wallet_send_tests;

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};

use openbazaar_protocol::{
    fixture_catalog, fixture_keys, fixture_store_keys, Catalog, ContentRating,
    Error as ProtocolError, Listing, Moderator, StoreId,
};
use serde_json::{json, Value};
use tormail::Mailbox;

use addresses::AddressBook;
use buyer_orders::BuyerOrders;
use labelers::Labelers;
use rates::Rates;
use vault::Vault;
use vendor_labels::VendorLabels;
use wallet::NodeWallet;

pub use build_info::{BuildInfo, BUILD};
pub use buyer_light::{
    build_pull_request, open_pull_response, BuyerOrderKeys, BuyerSeed, OfflineDisputePayload,
    RetainedContract, RetainedEscrow, VerifiedEscrow,
};
pub use chain::{AddressTx, ChainSource, ChainStatus, EsploraChain, OfflineChain, WalletRequest};
pub use chain_backend::ChainPlan;
pub use chain_filters::{ChainStore, FilterChain, FilterConfig};
pub use coins::{load as load_coins, CoinSet};
pub use discovery_mesh::MeshConfig;
pub use discovery_quota::AbusePolicy;
pub use egress::Egress;
pub use escrow_fixture::MODERATOR_FEE_SATS;
pub use head_plan::{
    describe_head, sign_admission_index, sign_head, AdmissionIndexPlan, HeadPlan, SignedHeads,
    TermsChange,
};
pub use http::{http_response, serve_on};
pub use lightning::LnFlags;
pub use media::MAX_MEDIA;
pub use network::{resolve_vault_mode, NetworkMode, ServeOptions, VaultChoice};
pub use onion_mail::{
    deliver_letter, letter_digest, poll_mailbox, PollMail, SendLetter, StoredLetter,
};
pub use tor_socks::TorSocks;

/// Fetch the directory head from `onions` into `data_dir`. Returns the
/// sequence kept and one line per scheduled fee entry.
pub fn pull_seed(
    data_dir: &std::path::Path,
    onions: &[String],
    network: NetworkMode,
) -> Result<(u64, Vec<String>), String> {
    directory::pull_onions(data_dir, onions, network)
}

/// Read `(head_sequence, next_snapshot_sequence, admitted_store_ids)` from the
/// pulled directory replica in `data_dir`.
pub fn replica_admission_state(
    data_dir: &std::path::Path,
    network: NetworkMode,
) -> Result<(u64, u64, Vec<[u8; 32]>), String> {
    directory::replica_admission_state(data_dir, network)
}

/// Submit a signed admission snapshot (`OBAX`) to each introduction onion.
pub fn submit_admission_index(
    data_dir: &std::path::Path,
    onions: &[String],
    bytes: &[u8],
    network: NetworkMode,
) -> Result<Vec<(String, bool)>, String> {
    directory::submit_admission_index(data_dir, onions, bytes, network)
}
pub use orders::OrderError;
pub use pay_order::PayError;
pub use remote::{devices_command, pair_command, RemoteConfig};
pub use vault_key::VaultMode;
pub use watch::{
    AWAITING_FUNDING, AWAITING_PAYMENT, AWAITING_TERMS, DISPUTED, FUNDED, FUNDED_WITHOUT_REFUND,
    FUNDING_SEEN, PAID, PAYMENT_SEEN, RELEASED, SETTLED,
};

/// How the node reaches the chain and when it calls a payment settled.
pub struct NodeConfig {
    pub network: NetworkMode,
    pub confirmations: u32,
    /// True when `chain` may ask a server outside this machine or LAN.
    /// `GET /network` reports what `chain.status()` says right now instead.
    pub public_server: bool,
    pub chain: Box<dyn ChainSource>,
    pub escrow: EscrowConfig,
}

/// Where this node's escrow peers are (testnet4 only). Loopback HTTP for now.
///
/// Without a `mailbox_url` and a vendor for the seller, escrow checkout is
/// refused: this node never plays both parties of one escrow.
#[derive(Clone, Debug, Default)]
pub struct EscrowConfig {
    /// Base URL of this node's own HTTP server (`http://127.0.0.1:PORT`). Peers reply here.
    pub mailbox_url: Option<String>,
    /// Seller name to the base URL of the node that holds that seller's escrow keys.
    pub vendors: BTreeMap<String, String>,
    /// Base URL of the node that runs the testnet4 fixture moderator.
    pub moderator_url: Option<String>,
    /// This node answers dispute letters as the testnet4 fixture moderator.
    pub moderates: bool,
}

/// The node's local attack surface and at-rest secrets.
#[derive(Clone, Debug)]
pub struct LocalConfig {
    pub vault: VaultMode,
    /// The one browser origin besides the desktop webview that may call the node.
    pub shop_origin: String,
    /// `POST /pair` prints one-time codes. The desktop app turns this off.
    pub pair_codes: bool,
    pub egress: Egress,
    /// Ask the directory's introductions. `--no-introductions` turns this off.
    pub introductions: bool,
    /// Warm discovery replica mesh (`--discovery-replica`).
    pub discovery_mesh: discovery_mesh::MeshConfig,
    /// `--local-shop`: the web export a browser on this machine loads.
    /// Remote browsers keep using `--web-dir` on the onion gateway.
    pub local_shop: Option<PathBuf>,
    /// PoW lease, update budgets, and retention for free discovery.
    pub discovery_abuse: discovery_quota::AbusePolicy,
}

impl LocalConfig {
    /// `vault.key` in the data dir, the default shop origin, no proxy.
    /// Tests and headless tools; `ob-node serve` picks each field from flags.
    pub fn headless() -> Self {
        Self {
            vault: VaultMode::File,
            shop_origin: http_guard::DEFAULT_SHOP_ORIGIN.to_string(),
            pair_codes: true,
            egress: Egress::default(),
            introductions: true,
            discovery_mesh: discovery_mesh::MeshConfig::default(),
            local_shop: None,
            discovery_abuse: discovery_quota::AbusePolicy::permissive(),
        }
    }
}

impl NodeConfig {
    /// No chain source. Status never moves and the pay endpoint reports the chain as unreachable.
    pub fn offline(network: NetworkMode) -> Self {
        Self {
            network,
            confirmations: network.default_confirmations(),
            public_server: false,
            chain: Box::new(OfflineChain),
            escrow: EscrowConfig::default(),
        }
    }
}

pub(crate) struct ChainSettings {
    pub confirmations: u32,
}

#[derive(Debug)]
pub enum Error {
    Protocol(ProtocolError),
    Detail(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Protocol(err) => write!(f, "{err}"),
            Error::Detail(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

pub struct Node {
    /// Written only by `POST /content-labels`.
    catalog: RwLock<Catalog>,
    /// This node's own store, signed with the store key from its seed.
    pub(crate) own_store: StoreId,
    /// The own store's served record is behind its inputs until the next unlock.
    pub(crate) own_pending: AtomicBool,
    /// The listings the own store signed, current and superseded.
    pub(crate) own_listings: Mutex<own_listings::OwnListings>,
    /// Listings the seller has not published. Not signed and not in the catalog.
    pub(crate) listing_drafts: Mutex<listing_drafts::ListingDrafts>,
    pub(crate) catalog_import: Mutex<catalog_import::CatalogImportStore>,
    /// Stores followed on other nodes, as signed copies.
    pub(crate) replicas: Mutex<replicas::Replicas>,
    /// Sales to buyers on other nodes.
    pub(crate) sales: Mutex<sales::Sales>,
    /// Live stock and the units held for unpaid quotes.
    pub(crate) stock: Mutex<stock::StockLedger>,
    /// Coupon uses and spent offers.
    pub(crate) order_terms: Mutex<order_terms::TermsLedger>,
    pub(crate) coupons: Mutex<coupons::CouponBook>,
    /// Bids waiting for this store to answer.
    pub(crate) offers: Mutex<offers::OfferBook>,
    /// Local WTB / WTS board and contact threads.
    pub(crate) classifieds: Mutex<classifieds::ClassifiedBoard>,
    /// Direct-message threads outside a specific order.
    pub(crate) dms: Mutex<dms::DmBook>,
    pub(crate) reviews: Mutex<reviews::ReviewPool>,
    /// Order letters and replies on their way to other nodes.
    pub(crate) order_outbox: escrow_outbox::Outbox,
    /// Loopback or Tor, for catalog, order mail, and reviews.
    pub(crate) peers: Arc<peer_http::PeerLink>,
    /// Seller-side shipment tracking provider, enabled by the operator.
    /// Holds the provider key in memory only; off by default.
    pub(crate) tracking: Mutex<Option<Arc<dyn tracking::TrackingProvider>>>,
    pub(crate) data_dir: PathBuf,
    pub(crate) media: media::Media,
    pub(crate) letter_guard: letter_auth::LetterGuard,
    pub(crate) vendor_labels: Mutex<VendorLabels>,
    pub(crate) mailbox: Mailbox,
    /// `{data}/tor` when this process should accept letters on an onion.
    onion_dir: Mutex<Option<PathBuf>>,
    /// Sale gate the onion relays public shop requests to. Absent until serve binds it.
    onion_shop: Mutex<Option<std::net::SocketAddr>>,
    /// v3 address published by the onion listener. Absent until it has an identity.
    advertised_onion: Mutex<Option<String>>,
    /// Signed seed document and the store records replicated from introductions.
    pub(crate) seed_replica: Mutex<directory::Replica>,
    /// Free-discovery metadata (unpaid stores/listings). Not follows, not admissions.
    discovery: Mutex<discovery::Discovery>,
    /// Opt-in multi-directory curation badges (never a visibility gate).
    pub(crate) discovery_curation: Mutex<discovery_curation::CurationOverlay>,
    /// Local catalog change journal for incremental catch-up (Phase 2).
    discovery_journal: Mutex<discovery_journal::ChangeJournal>,
    /// Persisted retry queue for immediate publish pushes (Phase 2).
    discovery_push: Mutex<discovery_push::PushQueue>,
    /// Opaque catch-up cursors persisted per peer (Phase 2).
    discovery_cursors: Mutex<discovery_journal::PeerCursors>,
    /// Bounded warm-replica peer table (Phase 3).
    pub(crate) discovery_peers: Mutex<discovery_peers::PeerTable>,
    /// Shared Arti / SOCKS5 directory dialer, opened on first use (Phase 3).
    directory_transport: OnceLock<Arc<discovery_transport::DirectoryTransport>>,
    /// Set when a seller publish or replica ingest should wake mesh/intro early.
    discovery_nudge: AtomicBool,
    /// Background PoW lease mint result (HTTP never blocks on grinding).
    pending_pow_lease: Arc<Mutex<Option<openbazaar_protocol::PublishingLease>>>,
    /// True while a background PoW mint thread is running (or finished pending apply).
    pow_mint_inflight: Arc<AtomicBool>,
    /// What the last directory pass saw of this store's fee. Requests read it; they do not ask the chain.
    directory_fee: Mutex<Option<admission::FeeSeen>>,
    /// Optional directory operator key for automatic `OBAX` admission snapshot signing.
    admission_signer: Mutex<Option<bitcoin::secp256k1::SecretKey>>,
    /// Highest `OBAX` sequence successfully pushed to each peer introduction onion.
    admission_index_pushed: Mutex<BTreeMap<String, u64>>,
    pub(crate) escrow: escrow_mail::Escrow,
    pairing_token: String,
    /// True only in the process that created `pairing.token`.
    pairing_fresh: bool,
    pub(crate) pairing_codes: pairing::PairingCodes,
    pub(crate) mail_drop: mail_drop::MailDrop,
    pub(crate) local: LocalConfig,
    rates: Rates,
    pub(crate) addresses: Mutex<AddressBook>,
    pub(crate) buyer_orders: Mutex<BuyerOrders>,
    pub(crate) labelers: Mutex<Labelers>,
    pub(crate) network: NetworkMode,
    pub(crate) settings: ChainSettings,
    pub(crate) chain: Box<dyn ChainSource>,
    /// The buyer's wallet: what `GET /wallet` shows and `POST /orders/{id}/pay` spends.
    buyer_wallet: Mutex<NodeWallet>,
    /// One wallet per fixture store, keyed by seller name. The node plays these vendors.
    pub(crate) store_wallets: BTreeMap<String, Mutex<NodeWallet>>,
    pub(crate) pay_jobs: pay_order::PayJobs,
    /// Held from building a direct payment or a send until the wallet has
    /// recorded its broadcast, so two of them never pick the same coins.
    pub(crate) spending: Mutex<()>,
    /// The spend tier: closed until `POST /unlock`, and again on lock.
    pub(crate) lock: wallet_lock::WalletLock,
    /// Monero direct pay, off until [`Node::set_xmr_chain`].
    pub(crate) xmr: xmr::XmrNode,
    /// Zcash direct pay, off until [`Node::set_zec_chain`].
    pub(crate) zec: zec::ZecNode,
    /// Paired devices and the home node this node is a client of.
    pub(crate) remote: remote::Remote,
    pub(crate) ln: lightning::LnNode,
    /// Which payment coins this node uses. Missing `coins.json` means every coin stays on.
    pub(crate) coins: coins::CoinState,
    /// One-time paths and short-lived cookies for a browser on this machine.
    pub(crate) browser: browser::Browser,
}

impl Node {
    /// Open `dir` on testnet4 with no chain source. Tests and offline tools use this.
    pub fn open(dir: impl Into<PathBuf>, catalog: Catalog) -> Result<Self, Error> {
        Self::open_with(dir, catalog, NodeConfig::offline(NetworkMode::Testnet4))
    }

    /// Open one network's data directory (`data/testnet4`, `data/mainnet`).
    ///
    /// The catalog must carry payment codes for `config.network`. The
    /// mailbox lives in `mailbox/`, wallets in `wallets/`, and the vault key,
    /// pairing token, address book, and orders at the top of `dir`.
    pub fn open_with(
        dir: impl Into<PathBuf>,
        catalog: Catalog,
        config: NodeConfig,
    ) -> Result<Self, Error> {
        Self::open_local(dir, catalog, config, LocalConfig::headless())
    }

    /// [`Node::open_with`] with the vault mode, allowed shop origin, pairing
    /// codes, and proxy chosen by the caller. Refuses a data dir whose secret
    /// files other users can read.
    pub fn open_local(
        dir: impl Into<PathBuf>,
        mut catalog: Catalog,
        config: NodeConfig,
        local: LocalConfig,
    ) -> Result<Self, Error> {
        let dir = dir.into();
        let network = config.network;
        check_catalog_network(&catalog, network)?;
        fs::create_dir_all(&dir).map_err(|err| Error::Detail(err.to_string()))?;
        vault_key::check_private(&dir)?;
        // Each step is logged. The desktop shell treats a silent node as stuck
        // and kills it, so a slow step has to say what it is doing.
        eprintln!("ob-node: opening the vault");
        let vault = Vault::open(&dir, &local.vault)?;
        let wallets = dir.join("wallets");
        wallet_restore::apply_staged(&dir)?;
        eprintln!("ob-node: opening the bitcoin wallet");
        let mut buyer_wallet = NodeWallet::open(&wallets, "node", &vault, network)?;
        wallet_restore::start_escrow_domain(&mut buyer_wallet)?;
        let moderators = moderators::accepted_at_boot(&dir, &mut catalog, network)?;
        xmr::apply_signed_accepts(&dir, &vault, &mut catalog, network)?;
        zec::apply_signed_accepts(&dir, &vault, &mut catalog, network)?;
        lightning::apply_signed_accepts(&dir, &vault, &mut catalog, network)?;
        let own = own_store::open(&dir, &vault, &buyer_wallet, network, &moderators)?;
        let own_store = own.id;
        catalog.stores.retain(|store| store.id != own_store);
        catalog.stores.extend(own.record);
        let mut seed_replica = directory::Replica::open(&dir, network)?;
        let mut discovery =
            discovery::Discovery::open_with_policy(&dir, local.discovery_abuse.clone())?;
        if let Ok(list) = std::env::var("OB_BLOCK_STORES") {
            let ids = discovery::parse_block_list(&list);
            if !ids.is_empty() {
                discovery.block_stores(&ids).map_err(Error::Detail)?;
            }
        }
        let discovery_root = dir.join("discovery");
        let discovery_curation = discovery_curation::CurationOverlay::open(&discovery_root)?;
        let discovery_journal = discovery_journal::ChangeJournal::open(&discovery_root)?;
        let discovery_push = discovery_push::PushQueue::open(&discovery_root)?;
        let discovery_cursors = discovery_journal::PeerCursors::open(&discovery_root)?;
        let discovery_peers = discovery_peers::PeerTable::open(&discovery_root)?;
        eprintln!("ob-node: checking directory admissions");
        let coins = coins::CoinState::open(&dir);
        let live = if coins.started.bitcoin {
            admission::live_admissions(
                config.chain.as_ref(),
                network,
                seed_replica.head().as_ref(),
                &seed_replica.admissions(),
            )
        } else {
            // Directory fee confirmation needs a Bitcoin tip. Keep stored
            // admissions without asking the chain.
            seed_replica
                .admissions()
                .into_iter()
                .map(|admission| admission.store_id)
                .collect()
        };
        seed_replica.set_live(live);
        // Capture the fixture/demo sellers before `seed_replica.apply` adds
        // directory-replicated listings to `catalog.listings`, so admitted
        // vendors on disk are never mistaken for local demo stores.
        let mut demo_listing_sellers = Vec::new();
        for listing in &catalog.listings {
            if !demo_listing_sellers.contains(&listing.seller) {
                demo_listing_sellers.push(listing.seller.clone());
            }
        }
        // Nothing replicated is in the catalog yet: every store in it is one
        // this node serves itself, and a pull never removes those.
        seed_replica.apply(
            &mut catalog,
            own_store,
            |_| true,
            |admission| seed_replica.is_live(admission),
        );
        discovery.apply(&mut catalog, own_store, |_| true);
        let own_secret = wallet_keys::vault_tier_seed(&buyer_wallet.dir, &vault, network)?
            .map(|seed| seed.store_signing_key());
        let secrets: Vec<_> = catalog
            .stores
            .iter()
            .filter_map(|store| {
                if store.id == own_store {
                    own_secret.map(|secret| (store.id, secret))
                } else {
                    fixture_secret(store, network).map(|secret| (store.id, secret))
                }
            })
            .collect();
        let vendor_labels = VendorLabels::open(&dir, &mut catalog, &secrets)?;
        if let Some(record) = catalog.store(&own_store) {
            own_store::write_cached(&dir, &vault, record)?;
        }
        let mailbox =
            Mailbox::open(dir.join("mailbox")).map_err(|err| Error::Detail(err.to_string()))?;
        let escrow_inbox =
            Mailbox::open(dir.join("escrow-mail")).map_err(|err| Error::Detail(err.to_string()))?;
        let (pairing_token, pairing_fresh) = load_pairing(&dir)?;
        let addresses = AddressBook::open(&dir, vault.clone())?;
        let buyer_orders = BuyerOrders::open(&dir, vault.clone(), network.as_str())?;
        let labelers = Labelers::open(&dir, vault.clone())?;
        let mut store_wallets = BTreeMap::new();
        eprintln!("ob-node: opening the demo store wallets");
        for seller in &demo_listing_sellers {
            let name = format!("store-{}", slug(seller));
            let wallet = NodeWallet::open(&wallets, &name, &vault, network)?;
            store_wallets.insert(seller.clone(), Mutex::new(wallet));
        }
        // After the store wallets, which are only for the demo sellers, and
        // after the vendor labels, which index the demo listings.
        let own_listings = own_listings::OwnListings::open(&dir, vault.clone(), &own_store)?;
        own_listings::serve_at_boot(&mut catalog, &own_listings);
        let replicas = replicas::Replicas::open(&dir, vault.clone())?;
        let demo_sellers: Vec<String> = store_wallets.keys().cloned().collect();
        Self::serve_replicas_at_boot(
            &replicas,
            &mut catalog,
            &own_store,
            &demo_sellers,
            &dir.join("media"),
        );
        let peers = Arc::new(peer_http::PeerLink::default());
        let escrow_peers = Arc::clone(&peers);
        let lock = wallet_lock::WalletLock::open(&dir, vault.clone(), &local.vault)?;
        wallet_restore::settle_marker(&buyer_wallet.dir, &lock)?;
        let demo_wallets: Vec<(String, String)> = store_wallets
            .keys()
            .map(|seller| (seller.clone(), format!("store-{}", slug(seller))))
            .collect();
        eprintln!("ob-node: opening the Monero and Zcash state");
        let xmr = xmr::XmrNode::open(&dir, &vault, network, &demo_wallets, local.egress.clone())?;
        let zec = zec::ZecNode::open(&dir, &vault, network, &demo_wallets, local.egress.clone())?;
        let wallet_tip = buyer_wallet.wallet.latest_checkpoint().block_id();
        if coins.started.bitcoin {
            eprintln!("ob-node: opening the chain store");
            config
                .chain
                .open(ChainStore {
                    dir: dir.join("filters"),
                    vault: vault.clone(),
                    wallet_tip: Some(wallet_tip),
                })
                .map_err(Error::Detail)?;
        } else {
            eprintln!("ob-node: Bitcoin is off, so the chain store is not opened");
        }
        let node = Self {
            catalog: RwLock::new(catalog),
            own_store,
            own_pending: AtomicBool::new(own.pending),
            own_listings: Mutex::new(own_listings),
            listing_drafts: Mutex::new(listing_drafts::ListingDrafts::open(&dir, vault.clone())?),
            catalog_import: Mutex::new(catalog_import::CatalogImportStore::open(&dir, vault.clone())?),
            replicas: Mutex::new(replicas),
            sales: Mutex::new(sales::Sales::open(&dir, vault.clone())?),
            stock: Mutex::new(stock::StockLedger::open(&dir, vault.clone())?),
            order_terms: Mutex::new(order_terms::TermsLedger::open(&dir, vault.clone())?),
            coupons: Mutex::new(coupons::CouponBook::open(&dir, vault.clone())?),
            offers: Mutex::new(offers::OfferBook::open(&dir, vault.clone())?),
            classifieds: Mutex::new(classifieds::ClassifiedBoard::open(&dir, vault.clone())?),
            dms: Mutex::new(dms::DmBook::open(&dir, vault.clone())?),
            reviews: Mutex::new(reviews::ReviewPool::open(&dir, vault.clone())?),
            order_outbox: order_mail::open_outbox(&dir, vault.clone(), Arc::clone(&peers))?,
            peers,
            tracking: Mutex::new(None),
            data_dir: dir.clone(),
            media: media::Media::open(dir.join("media"), network)?,
            letter_guard: letter_auth::LetterGuard::open(&dir)?,
            vendor_labels: Mutex::new(vendor_labels),
            mailbox,
            onion_dir: Mutex::new(None),
            onion_shop: Mutex::new(None),
            advertised_onion: Mutex::new(None),
            seed_replica: Mutex::new(seed_replica),
            discovery: Mutex::new(discovery),
            discovery_curation: Mutex::new(discovery_curation),
            discovery_journal: Mutex::new(discovery_journal),
            discovery_push: Mutex::new(discovery_push),
            discovery_cursors: Mutex::new(discovery_cursors),
            discovery_peers: Mutex::new(discovery_peers),
            directory_transport: OnceLock::new(),
            discovery_nudge: AtomicBool::new(false),
            pending_pow_lease: Arc::new(Mutex::new(None)),
            pow_mint_inflight: Arc::new(AtomicBool::new(false)),
            directory_fee: Mutex::new(None),
            admission_signer: Mutex::new(None),
            admission_index_pushed: Mutex::new(BTreeMap::new()),
            escrow: escrow_mail::Escrow::open(
                config.escrow,
                escrow_inbox,
                &dir,
                &vault,
                escrow_peers,
            )?,
            pairing_token,
            pairing_fresh,
            pairing_codes: pairing::PairingCodes::new(local.pair_codes),
            mail_drop: mail_drop::MailDrop::new(),
            rates: Rates::new(local.egress.clone()),
            local,
            addresses: Mutex::new(addresses),
            buyer_orders: Mutex::new(buyer_orders),
            labelers: Mutex::new(labelers),
            network,
            settings: ChainSettings {
                confirmations: config.confirmations,
            },
            chain: config.chain,
            buyer_wallet: Mutex::new(buyer_wallet),
            store_wallets,
            pay_jobs: pay_order::PayJobs::new(),
            spending: Mutex::new(()),
            lock,
            xmr,
            zec,
            remote: remote::Remote::open(&dir, vault.clone())?,
            ln: lightning::LnNode::open(&dir, &vault)?,
            coins,
            browser: browser::Browser::new(),
        };
        node.drop_uncommitted_spend()?;
        if node.bitcoin_on() {
            node.hold_moderator_fee_addresses();
        }
        eprintln!("ob-node: the data dir is open");
        Ok(node)
    }

    pub fn network(&self) -> NetworkMode {
        self.network
    }

    pub(crate) fn catalog(&self) -> RwLockReadGuard<'_, Catalog> {
        self.catalog.read().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn catalog_mut(&self) -> RwLockWriteGuard<'_, Catalog> {
        self.catalog.write().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn buyer_wallet(&self) -> MutexGuard<'_, NodeWallet> {
        self.buyer_wallet
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    /// Wallet that holds `seller`'s escrow keys: a demo store wallet, or this
    /// node's wallet when `seller` is the own store.
    pub(crate) fn store_wallet(
        &self,
        seller: &str,
    ) -> Result<MutexGuard<'_, NodeWallet>, OrderError> {
        if let Some(wallet) = self.store_wallets.get(seller) {
            return Ok(wallet.lock().unwrap_or_else(|err| err.into_inner()));
        }
        if self.own_record().is_some_and(|store| store.name == seller) {
            return Ok(self.buyer_wallet());
        }
        Err(OrderError::Invalid(
            "That seller has no wallet on this node.",
        ))
    }

    pub(crate) fn orders(&self) -> MutexGuard<'_, BuyerOrders> {
        self.buyer_orders
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    /// `--fixed-rates`: price orders from these dollar figures for 1 BTC, 1 ZEC,
    /// and optionally 1 XMR instead of a rate server's. Refused on any network but testnet4.
    pub fn set_fixed_rates(
        &self,
        btc_usd: u32,
        zec_usd: u32,
        xmr_usd: Option<u32>,
    ) -> Result<(), String> {
        if self.network != NetworkMode::Testnet4 {
            return Err("fixed rates are for testnet4 only".to_string());
        }
        *self.rates.fixed.lock().unwrap() = Some([("USD".to_string(), f64::from(btc_usd))].into());
        *self.zec.rate.fixed.lock().unwrap() =
            openbazaar_zec::amount::sats_per_zec(f64::from(zec_usd), f64::from(btc_usd));
        self.xmr
            .rate
            .set_fixed(xmr_usd.map(|xmr| u64::from(xmr) * 100_000_000 / u64::from(btc_usd)));
        Ok(())
    }

    pub(crate) fn rates_value(&self) -> Value {
        let mut value = self.rates.value();
        // A coin this node cannot take is not priced, so its price server is not asked.
        value["xmr"] = if self.xmr.chain().is_some() {
            self.xmr.rate.value(&value)
        } else {
            Value::Null
        };
        let btc = if self.rates.answered_within(zec::rate::USABLE) {
            &value
        } else {
            &Value::Null
        };
        value["zec"] = if self.zec.chain().is_some() {
            self.zec.rate.value(btc)
        } else {
            Value::Null
        };
        value
    }

    pub fn mailbox_path(&self) -> &Path {
        self.mailbox.path()
    }

    pub(crate) fn pairing_token(&self) -> &str {
        &self.pairing_token
    }

    /// One line for the console, only when this process just wrote the token:
    /// where the token is kept, and never the token.
    ///
    /// The console can be a log that others read and keep (a service
    /// manager's, a hosting platform's). Whatever needs the token reads the
    /// file: the desktop app, `ob-node pair`, `ob-node devices`.
    pub fn fresh_pairing_token_notice(&self) -> Option<String> {
        self.pairing_fresh.then(|| {
            format!(
                "ob-node: pairing token saved in {} (a secret; it is not shown here)",
                self.data_dir.join("pairing.token").display()
            )
        })
    }

    /// Serve HTTP on this thread. The chain watcher (every `poll`), the pay
    /// worker, the escrow mail loop, and the auto-lock each run on their own
    /// thread, so chain and peer calls never block HTTP.
    pub fn serve(&self, port: u16, poll: Duration) -> std::io::Result<()> {
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| self.run_watcher(poll, &stop));
            scope.spawn(|| self.run_pay_worker(&stop));
            scope.spawn(|| self.run_escrow_mail(&stop));
            scope.spawn(|| self.run_auto_lock(&stop));
            scope.spawn(|| self.run_xmr(poll, &stop));
            scope.spawn(|| self.run_zec(poll, &stop));
            scope.spawn(|| remote::run(self, port, &stop));
            scope.spawn(|| self.run_lightning(&stop));
            scope.spawn(|| self.run_order_mail(&stop));
            scope.spawn(|| self.run_replicas(poll.min(Duration::from_secs(30)), &stop));
            if self.local.introductions {
                scope.spawn(|| self.run_introductions(&stop));
            }
            if self.local.discovery_mesh.enabled {
                scope.spawn(|| self.run_discovery_mesh(&stop));
            }
            // Pre-mint the own PoW lease off the HTTP thread so first store /
            // listing saves never stall the single-threaded request loop.
            scope.spawn(|| {
                if let Err(err) = self.ensure_own_publishing_lease_blocking() {
                    eprintln!("ob-node: publishing lease pre-mint: {err}");
                }
            });
            // `--external-tor` republishes `ob-orders` from `remote::run`.
            // Starting Arti here would fight that sidecar for the same identity.
            if self.onion_requested() && !self.remote.uses_external_tor() {
                match crate::sale_gate::bind() {
                    Ok(listener) => match listener.local_addr() {
                        Ok(addr) => {
                            *self
                                .onion_shop
                                .lock()
                                .unwrap_or_else(|err| err.into_inner()) = Some(addr);
                            scope.spawn(|| {
                                crate::sale_gate::serve(listener, port, None, Some(self), &stop)
                            });
                        }
                        Err(err) => eprintln!("ob-node: store onion: {err}"),
                    },
                    Err(err) => eprintln!("ob-node: store onion could not listen: {err}"),
                }
                scope.spawn(|| self.run_onion(&stop));
            }
            let result = http::serve(self, port);
            stop.store(true, Ordering::Relaxed);
            result
        })
    }
}

fn slug(name: &str) -> String {
    name.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

/// The fixture catalog with store payment codes for `network`.
/// Exit the process once stdin reaches end of file.
///
/// The desktop app holds the write end of this pipe. The OS closes it when the
/// app quits or crashes, so the node does not outlive the app.
pub fn exit_when_stdin_closes() {
    std::thread::spawn(|| {
        let mut sink = [0u8; 64];
        let mut stdin = std::io::stdin();
        while matches!(std::io::Read::read(&mut stdin, &mut sink), Ok(n) if n > 0) {}
        std::process::exit(0);
    });
}

/// The catalog this node serves before it adds its own store.
///
/// Testnet4: the demo stores and listings, with payment codes for testnet4,
/// accepting the testnet4 fixture moderator. Mainnet: empty; the demo data
/// is never served there.
pub fn load_catalog(network: NetworkMode) -> Result<Catalog, Error> {
    let catalog = match network {
        NetworkMode::Testnet4 => {
            let mut catalog = fixture_catalog();
            prepare_fixture_stores(&mut catalog, network)?;
            catalog
        }
        NetworkMode::Mainnet => Catalog {
            stores: Vec::new(),
            moderator: Moderator {
                name: String::new(),
                id: [0; 32],
            },
            listings: Vec::new(),
        },
    };
    catalog.verify().map_err(Error::Protocol)?;
    Ok(catalog)
}

/// The secret of `store` if it is a demo store, whose key is a public fixture.
pub(crate) fn demo_secret(
    store: &openbazaar_protocol::Store,
) -> Option<bitcoin::secp256k1::SecretKey> {
    let secret = fixture_store_keys(&store.name)?.store;
    let id = secret
        .x_only_public_key(&bitcoin::secp256k1::Secp256k1::new())
        .0
        .serialize();
    (id == *store.id.as_bytes()).then_some(secret)
}

/// The demo store secret for `store`, on testnet4 only.
fn fixture_secret(
    store: &openbazaar_protocol::Store,
    network: NetworkMode,
) -> Option<bitcoin::secp256k1::SecretKey> {
    (network == NetworkMode::Testnet4)
        .then(|| demo_secret(store))
        .flatten()
}

/// Refuse a catalog whose store payment codes belong to another network,
/// or demo stores on mainnet.
fn check_catalog_network(catalog: &Catalog, network: NetworkMode) -> Result<(), Error> {
    if network == NetworkMode::Mainnet
        && catalog
            .stores
            .iter()
            .any(|store| demo_secret(store).is_some())
    {
        return Err(Error::Detail(
            "The demo stores are testnet4 data; a mainnet node does not serve them.".into(),
        ));
    }
    for store in &catalog.stores {
        let pay = &store.direct_pay;
        network::offer_for(&pay.bolt12_offer, network).map_err(Error::Detail)?;
        network::code_for(&pay.silent_payment_code, network).map_err(Error::Detail)?;
    }
    Ok(())
}

/// Give each demo store a BOLT 12 offer and BIP 352 code for `network` and
/// the real escrow moderator id, and sign it again with its own key.
fn prepare_fixture_stores(catalog: &mut Catalog, network: NetworkMode) -> Result<(), Error> {
    let keys = fixture_keys();
    let record = escrow_fixture::moderator_record(network).map_err(Error::Detail)?;
    let moderator: [u8; 32] = record.signing_key[1..].try_into().expect("compressed key");
    catalog.moderator.id = moderator;
    let code =
        openbazaar_pay::SilentPaymentCode::from_keys(&keys.scan, &keys.spend, network.bitcoin())
            .map_err(|err| Error::Detail(err.to_string()))?
            .to_string();
    let secp = bitcoin::secp256k1::Secp256k1::new();
    for store in &mut catalog.stores {
        let secret = fixture_store_keys(&store.name)
            .ok_or_else(|| Error::Detail(format!("{} is not a demo store", store.name)))?
            .store;
        let mut next = store.clone();
        let pubkey = bitcoin::secp256k1::PublicKey::from_secret_key(&secp, &secret);
        next.direct_pay = stores::direct_pay(pubkey, code.clone(), &store.name, network)?;
        if let Some(details) = next.details.as_mut() {
            details.moderators = vec![moderator];
        }
        *store = next.resign(&secret).map_err(Error::Protocol)?;
    }
    Ok(())
}

/// A listing takes escrow when it says so and its store's signed record
/// names the moderator this node uses.
pub(crate) fn accepts_moderator(catalog: &Catalog, listing: &Listing) -> bool {
    listing.moderated
        && !catalog.moderator.name.is_empty()
        && catalog
            .store_of(listing)
            .and_then(|store| store.details.as_ref())
            .is_some_and(|details| !details.moderators.is_empty())
}

pub(crate) fn find_listing<'a>(catalog: &'a Catalog, hash: &str) -> Option<&'a Listing> {
    let hash = hash.trim().trim_end_matches('/');
    catalog.listings.iter().find(|listing| {
        listing
            .content_hash()
            .ok()
            .is_some_and(|value| value.to_hex() == hash)
    })
}

pub(crate) fn listing_value(catalog: &Catalog, listing: &Listing) -> Result<Value, ProtocolError> {
    let mut value = json!({
        "hash": listing.content_hash()?.to_hex(),
        "storeId": listing.store_id.to_hex(),
        "title": listing.title,
        "category": listing.category,
        "priceSats": listing.price_sats,
        "shipFrom": listing.ship_from,
        "kind": listing.kind.as_str(),
        "description": listing.description,
        "seller": listing.seller,
        "stock": listing.stock,
        "listedOn": listing.listed_on,
        "product": listing.product,
        "shippingSats": listing.shipping_sats,
        "freeOverSats": listing.free_over_sats,
        "acceptsModerator": accepts_moderator(catalog, listing),
        "sample": openbazaar_protocol::fixture_store_keys(&listing.seller).is_some(),
        "contentRating": rating_name(listing.content.map(|label| label.rating)),
        "contentTags": listing.content.map(|label| label.tags.names()).unwrap_or_default(),
        "record": listing.encode()?.iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
    });
    if let Some(details) = &listing.details {
        value["listingId"] = json!(details.id.to_hex());
        value["images"] = json!(details
            .images
            .iter()
            .map(|hash| escrow_mail::hex(hash))
            .collect::<Vec<_>>());
        value["price"] = details.price.as_ref().map_or(Value::Null, |price| {
            json!({ "currency": price.currency, "amount": price.amount, "shipping": price.shipping })
        });
    }
    if let Some(commerce) = &listing.commerce {
        value["commerce"] = commerce_draft::value(commerce);
    }
    Ok(value)
}

/// A record signed before labels existed is "unrated", not "general".
pub(crate) fn rating_name(rating: Option<ContentRating>) -> &'static str {
    rating.map_or("unrated", ContentRating::as_str)
}

pub fn catalog_value(catalog: &Catalog) -> Result<Value, ProtocolError> {
    let mut listings = Vec::with_capacity(catalog.listings.len());
    for listing in &catalog.listings {
        listings.push(listing_value(catalog, listing)?);
    }
    let mut stores = Vec::with_capacity(catalog.stores.len());
    for store in &catalog.stores {
        stores.push(stores::store_summary(catalog, store, None)?);
    }
    // `store` is the first store, for clients that predate `stores`.
    let first = catalog.stores.first().map(|store| {
        json!({
            "id": store.id.to_hex(),
            "name": store.name,
            "region": store.region,
            "contentRating": rating_name(store.rating),
        })
    });
    Ok(json!({
        "store": first,
        "stores": stores,
        "moderator": {
            "name": catalog.moderator.name,
            "id": catalog.moderator.id_hex(),
        },
        "listings": listings,
    }))
}

/// Shared secret for `POST /orders`, stored as `pairing.token` in the node data dir.
///
/// The first boot creates it. [`Node::fresh_pairing_token_notice`] is what the
/// process prints then: the file's path, not the token. The desktop app reads the file
/// and hands the token to its webview; a browser shop trades a one-time code
/// from the terminal for it at `POST /pair`.
fn load_pairing(dir: &Path) -> Result<(String, bool), Error> {
    let path = dir.join("pairing.token");
    if let Some(token) = read_pairing(&path)? {
        return Ok((token, false));
    }
    if path.exists() {
        fs::remove_file(&path).map_err(|err| Error::Detail(err.to_string()))?;
    }
    let token = generate_pairing_token();
    if write_pairing(&path, &token)? {
        return Ok((token, true));
    }
    // Another process created the file between the read and the write.
    match read_pairing(&path)? {
        Some(token) => Ok((token, false)),
        None => Err(Error::Detail(
            "the pairing token could not be read".to_string(),
        )),
    }
}

fn read_pairing(path: &Path) -> Result<Option<String>, Error> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let token = text.trim();
            if is_pairing_token(token) {
                Ok(Some(token.to_string()))
            } else {
                Ok(None)
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::Detail(err.to_string())),
    }
}

fn is_pairing_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn generate_pairing_token() -> String {
    let mut bytes = [0u8; 32];
    StdRng::from_os_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Returns `true` when this process created the file.
fn write_pairing(path: &Path, token: &str) -> Result<bool, Error> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(err) => return Err(Error::Detail(err.to_string())),
    };
    file.write_all(token.as_bytes())
        .and_then(|_| file.write_all(b"\n"))
        .and_then(|_| file.sync_all())
        .map_err(|err| Error::Detail(err.to_string()))?;
    Ok(true)
}

pub fn catalog_json(catalog: &Catalog) -> Result<String, ProtocolError> {
    let value = catalog_value(catalog)?;
    Ok(serde_json::to_string_pretty(&value).expect("catalog json is finite"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn testnet4_serves_three_demo_stores_each_signing_its_own_listings() {
        use openbazaar_pay::{Bolt12Offer, SilentPaymentCode};
        let catalog = load_catalog(NetworkMode::Testnet4).unwrap();
        let names: Vec<&str> = catalog
            .stores
            .iter()
            .map(|store| store.name.as_str())
            .collect();
        assert_eq!(names, ["Marlow Goods", "Hale Paper", "North Kitchen"]);
        assert_eq!(catalog.moderator.name, "June Pell");
        let record = escrow_fixture::moderator_record(NetworkMode::Testnet4).unwrap();
        assert_eq!(catalog.moderator.id[..], record.signing_key[1..]);
        for store in &catalog.stores {
            store.verify().unwrap();
            assert_eq!(store.version(), 3);
            assert_eq!(
                store.details.as_ref().unwrap().moderators,
                [catalog.moderator.id]
            );
            assert!(
                network::offer_for(&store.direct_pay.bolt12_offer, NetworkMode::Testnet4).is_ok()
            );
            assert!(
                network::offer_for(&store.direct_pay.bolt12_offer, NetworkMode::Mainnet).is_err()
            );
            assert!(store.direct_pay.silent_payment_code.starts_with("tsp1"));
            assert!(Bolt12Offer::parse(&store.direct_pay.bolt12_offer).is_ok());
            assert!(SilentPaymentCode::parse(&store.direct_pay.silent_payment_code).is_ok());
            let own = catalog
                .listings
                .iter()
                .filter(|listing| listing.store_id == store.id);
            assert!(own.clone().count() > 0, "{}", store.name);
            assert!(own.clone().all(|listing| listing.seller == store.name));
        }
        assert!(catalog
            .listings
            .iter()
            .any(|listing| listing.kind.as_str() == "physical"));
        assert!(catalog
            .listings
            .iter()
            .any(|listing| listing.kind.as_str() == "digital"));
        assert!(catalog
            .listings
            .iter()
            .all(|listing| accepts_moderator(&catalog, listing) == listing.moderated));
    }

    #[test]
    fn mainnet_serves_no_demo_data() {
        let main = load_catalog(NetworkMode::Mainnet).unwrap();
        assert!(main.stores.is_empty() && main.listings.is_empty());
        assert!(main.moderator.name.is_empty());
        let test = load_catalog(NetworkMode::Testnet4).unwrap();
        assert!(check_catalog_network(&test, NetworkMode::Mainnet).is_err());
        assert!(check_catalog_network(&test, NetworkMode::Testnet4).is_ok());
    }

    #[test]
    fn shared_ui_catalog_matches_signed_records() {
        let catalog = load_catalog(NetworkMode::Testnet4).unwrap();
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../apps/mobile/src/catalog.json");
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        let committed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(committed, catalog_value(&catalog).unwrap());
    }

    #[test]
    fn catalog_headers_carry_the_signed_labels() {
        use openbazaar_protocol::{ContentLabel, ContentTags};
        let mut catalog = load_catalog(NetworkMode::Testnet4).unwrap();
        let value = catalog_value(&catalog).unwrap();
        assert_eq!(value["store"]["contentRating"], "general");
        assert!(value["listings"]
            .as_array()
            .unwrap()
            .iter()
            .all(|listing| listing["contentRating"] == "general"
                && listing["contentTags"] == json!([])));

        catalog.listings[0].content = Some(ContentLabel::new(
            ContentRating::Sensitive,
            ContentTags::WEAPONS.with(ContentTags::VIOLENCE),
        ));
        catalog.listings[1].content = None;
        let value = catalog_value(&catalog).unwrap();
        assert_eq!(value["listings"][0]["contentRating"], "sensitive");
        assert_eq!(
            value["listings"][0]["contentTags"],
            json!(["violence", "weapons"])
        );
        assert_eq!(value["listings"][1]["contentRating"], "unrated");
        assert_eq!(value["listings"][1]["contentTags"], json!([]));
    }

    #[test]
    fn catalog_response_carries_the_json_body() {
        let json = catalog_json(&load_catalog(NetworkMode::Testnet4).unwrap()).unwrap();
        let response = http_response("200 OK", "application/json", json.as_bytes());
        let text = String::from_utf8(response).unwrap();
        let (header, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(header.contains("200 OK"));
        assert!(header.contains(&format!("Content-Length: {}", json.len())));
        assert!(header.contains("Access-Control-Allow-Origin: http://127.0.0.1:4173"));
        assert_eq!(body, json);
        assert!(body.contains("Marlow Goods"));
        assert!(body.contains("Paperback novel"));
        assert!(body.contains("June Pell"));
    }
}
