//! Phase 3 warm replica mesh / transport / peer-exchange tests.

use std::sync::{Arc, Mutex};

use openbazaar_protocol::{
    secret_from_label, CatalogIndex, ContentLabel, ContentRating, DirectPay, Listing, ListingKind,
    Store, StoreDetails, StoreProfile,
};

use crate::directory::{Replica, Source};
use crate::discovery_mesh::{seed_bootstraps, MeshConfig};
use crate::discovery_peers::{
    encode_pex, normalize_onion, parse_pex, PeerSource, PeerTable, MAX_PEER_TABLE,
    MAX_PEX_ACCEPT_FROM_ONE, PUSH_PEER_TARGETS, WARM_PEERS_DEFAULT,
};
use crate::discovery_transport::{DirectoryTransport, TransportKind};
use crate::harness::{self, TempDir};
use crate::network::NetworkMode;
use crate::seeds::INTRODUCTIONS;
use crate::{LocalConfig, Node, NodeConfig};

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
            onion: format!("{}.onion", "e".repeat(56)),
            moderators: vec![],
            profile: StoreProfile {
                created_on: 20261220,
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
        20261220,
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

fn fake_onion(n: u8) -> String {
    tormail::onion_for_seed(&[n; 32]).to_string()
}

/// In-process mesh peer backed by a Replica + optional peer-ad list.
struct MeshReplica {
    inner: Mutex<Replica>,
    ads: Mutex<Vec<String>>,
    seed_intros_used: Mutex<bool>,
}

impl MeshReplica {
    fn new(_label: &str, dir: &TempDir) -> Self {
        Self {
            inner: Mutex::new(Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap()),
            ads: Mutex::new(Vec::new()),
            seed_intros_used: Mutex::new(false),
        }
    }

    fn accept_catalog(&self, store: &Store, index: &CatalogIndex, listings: &[Listing]) {
        let mut replica = self.inner.lock().unwrap();
        replica.accept_store(&store.encode().unwrap()).unwrap();
        replica
            .accept_catalog_index(&index.encode().unwrap())
            .unwrap();
        for listing in listings {
            replica.accept_listing(&listing.encode().unwrap()).unwrap();
        }
    }

    fn set_ads(&self, ads: Vec<String>) {
        *self.ads.lock().unwrap() = ads;
    }
}

impl Source for MeshReplica {
    fn seed_bytes(&self) -> Result<Vec<u8>, String> {
        *self.seed_intros_used.lock().unwrap() = true;
        Err("phase3 acceptance must not touch seed introductions".into())
    }

    fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Source::store_bytes(&*self.inner.lock().unwrap(), id)
    }

    fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
        Source::listing_bytes(&*self.inner.lock().unwrap(), id)
    }

    fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Source::catalog_index_bytes(&*self.inner.lock().unwrap(), id)
    }

    fn discovery_inv_page(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Source::discovery_inv_page(&*self.inner.lock().unwrap(), cursor)
    }

    fn get_index_bytes(
        &self,
        id: &[u8; 32],
        sequence: Option<u64>,
    ) -> Result<Option<Vec<u8>>, String> {
        Source::get_index_bytes(&*self.inner.lock().unwrap(), id, sequence)
    }

    fn get_records_bytes(&self, hashes: &[[u8; 32]]) -> Result<Option<Vec<u8>>, String> {
        Source::get_records_bytes(&*self.inner.lock().unwrap(), hashes)
    }

    fn journal_since_bytes(&self, cursor: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let _ = cursor;
        Ok(None)
    }
}

#[test]
fn phase3_acceptance_independent_replicas_propagate_without_seed_intros() {
    // Disable both original seed introduction onions: peer discovery is only
    // via bootstrap + PEX. Seller -> Replica A -> Replica B -> Buyer.
    for seed in INTRODUCTIONS {
        let _ = normalize_onion(seed).expect("compiled seed onion parses");
    }

    let (secret, store) = shop("phase3-seller", "Cedar Mesh Shop");
    let first = goods(&store, &secret, "Cedar spoon", 2_400);
    let first_hash = *first.content_hash().unwrap().as_bytes();
    let index1 = CatalogIndex::sign(
        1,
        20261220,
        store.record_digest().unwrap(),
        vec![first_hash],
        &secret,
    )
    .unwrap();

    let replica_a_dir = TempDir::new();
    let replica_b_dir = TempDir::new();
    let replica_a = MeshReplica::new("A", &replica_a_dir);
    let replica_b = MeshReplica::new("B", &replica_b_dir);
    let onion_a = fake_onion(1);
    let onion_b = fake_onion(2);
    replica_a.set_ads(vec![onion_b.clone()]);
    replica_b.set_ads(vec![onion_a.clone()]);

    // Seller publishes unpaid catalog only to Replica A.
    replica_a.accept_catalog(&store, &index1, &[first]);

    // Independent bootstraps (not seeds::INTRODUCTIONS).
    let peer_dir = TempDir::new();
    let mut peers = PeerTable::open(&peer_dir.0).unwrap();
    seed_bootstraps(&mut peers, &[onion_a.clone(), onion_b.clone()]).unwrap();
    assert!(!peers
        .peers()
        .keys()
        .any(|onion| INTRODUCTIONS.contains(&onion.as_str())));

    // PEX: A advertises B; ingest must not require seed intros.
    let advertised = parse_pex(&encode_pex(&replica_a.ads.lock().unwrap())).unwrap();
    let added = peers.ingest_pex(&onion_a, &advertised, &[]).unwrap();
    assert!(added <= MAX_PEX_ACCEPT_FROM_ONE);
    peers.mark_ok(&onion_a).unwrap();
    peers.mark_ok(&onion_b).unwrap();

    // Replica B pulls from A (mesh INV path), then Buyer pulls from B.
    {
        let mut b = replica_b.inner.lock().unwrap();
        // Mirror discovery pull: take INV from A into B's replica storage.
        let inv = replica_a.discovery_inv_page(&[0u8; 32]).unwrap().unwrap();
        let entries = crate::discovery::parse_inv(&inv);
        assert_eq!(entries.len(), 1);
        let store_bytes = replica_a
            .store_bytes(&entries[0].store_id)
            .unwrap()
            .unwrap();
        b.accept_store(&store_bytes).unwrap();
        let index_bytes = replica_a
            .get_index_bytes(&entries[0].store_id, Some(1))
            .unwrap()
            .unwrap();
        b.accept_catalog_index(&index_bytes).unwrap();
        let records = replica_a.get_records_bytes(&[first_hash]).unwrap().unwrap();
        for (tag, bytes) in crate::discovery::parse_records(&records).unwrap() {
            assert_eq!(tag, crate::discovery::RECORD_LISTING);
            b.accept_listing(&bytes).unwrap();
        }
    }

    let chain = harness::MockChain::new();
    let buyer_dir = TempDir::new();
    let buyer = harness::open_node(
        &buyer_dir.0,
        NetworkMode::Testnet4,
        &chain,
        1,
        Default::default(),
    );
    buyer
        .pull_discovery_only(&[&replica_b as &dyn Source])
        .unwrap();

    let discovered = buyer
        .discovery
        .lock()
        .unwrap()
        .get(store.id.as_bytes())
        .cloned()
        .expect("buyer discovered unpaid store via mesh");
    assert_eq!(discovered.store.name, "Cedar Mesh Shop");
    assert!(discovered.listings.contains_key(&first_hash));
    assert!(!*replica_a.seed_intros_used.lock().unwrap());
    assert!(!*replica_b.seed_intros_used.lock().unwrap());

    // Listing edit + delete propagate A -> B -> Buyer without seed intros.
    let edited = goods(&store, &secret, "Cedar spoon deluxe", 2_800);
    let edited_hash = *edited.content_hash().unwrap().as_bytes();
    let index2 = CatalogIndex::sign(
        2,
        20261220,
        store.record_digest().unwrap(),
        vec![edited_hash],
        &secret,
    )
    .unwrap();
    replica_a.accept_catalog(&store, &index2, &[edited]);
    {
        let mut b = replica_b.inner.lock().unwrap();
        let index_bytes = replica_a
            .get_index_bytes(store.id.as_bytes(), Some(2))
            .unwrap()
            .unwrap();
        b.accept_catalog_index(&index_bytes).unwrap();
        let records = replica_a
            .get_records_bytes(&[edited_hash])
            .unwrap()
            .unwrap();
        for (_, bytes) in crate::discovery::parse_records(&records).unwrap() {
            b.accept_listing(&bytes).unwrap();
        }
    }
    buyer
        .pull_discovery_only(&[&replica_b as &dyn Source])
        .unwrap();
    {
        let discovered = buyer.discovery.lock().unwrap();
        let have = discovered.get(store.id.as_bytes()).unwrap();
        assert!(have.listings.contains_key(&edited_hash));
        assert!(
            !have.listings.contains_key(&first_hash),
            "retracted listing must leave discovery"
        );
    }

    // Privacy: still no follows / admissions / eager images.
    assert!(buyer.replicas().follows.is_empty());
    assert!(buyer.replicas().admitted.is_empty());
    assert!(buyer.admitted_replica_urls().is_empty());
    let refuse = |_: &openbazaar_protocol::Admission| false;
    assert!(!buyer
        .seed_replica
        .lock()
        .unwrap()
        .show_store(store.id.as_bytes(), &refuse));
}

#[test]
fn reusable_transport_arti_and_socks5_paths() {
    let dir = TempDir::new();
    let arti =
        DirectoryTransport::open(&dir.0.join("tor-client"), None, false).expect("arti transport");
    assert_eq!(arti.kind(), TransportKind::Arti);
    assert_eq!(arti.arti_opens(), 1);
    let again = Arc::clone(&arti);
    assert!(Arc::ptr_eq(&arti, &again));

    let socks = DirectoryTransport::open_socks5("socks5h://127.0.0.1:9050", false)
        .expect("socks transport");
    assert_eq!(socks.kind(), TransportKind::Socks5);
    assert_eq!(socks.arti_opens(), 0);
}

#[test]
fn push_targets_prefer_healthy_peer_table_over_flooding_intros() {
    let dir = TempDir::new();
    let mut table = PeerTable::open(&dir.0).unwrap();
    for n in 1u8..=4 {
        table
            .upsert_bootstrap(&fake_onion(n), PeerSource::Bootstrap)
            .unwrap();
        table.mark_ok(&fake_onion(n)).unwrap();
    }
    let targets = table.push_targets(&[]);
    assert_eq!(targets.len(), PUSH_PEER_TARGETS);
    assert!(targets
        .iter()
        .all(|onion| !INTRODUCTIONS.contains(&onion.as_str())));
}

#[test]
fn mesh_config_defaults_and_cli_clamp() {
    let defaults = MeshConfig::default();
    assert!(!defaults.enabled);
    assert_eq!(defaults.warm_budget(), WARM_PEERS_DEFAULT);
    let clamped = MeshConfig {
        enabled: true,
        bootstraps: vec![fake_onion(1)],
        warm_peers: 2,
    };
    assert_eq!(clamped.warm_budget(), 4);
}

#[test]
fn discovery_replica_node_answers_pex_and_keeps_phase1_privacy() {
    let chain = harness::MockChain::new();
    let dir = TempDir::new();
    let mut local = LocalConfig::headless();
    local.introductions = false;
    local.discovery_mesh = MeshConfig {
        enabled: true,
        bootstraps: vec![fake_onion(1), fake_onion(2)],
        warm_peers: 4,
    };
    let node = Node::open_local(
        &dir.0,
        harness::test_catalog(NetworkMode::Testnet4),
        NodeConfig {
            network: NetworkMode::Testnet4,
            confirmations: 1,
            public_server: false,
            chain: Box::new(chain.clone()),
            escrow: Default::default(),
        },
        local,
    )
    .unwrap();
    harness::unlock(&node);
    node.bootstrap_discovery_peers().unwrap();
    {
        let table = node.discovery_peers.lock().unwrap();
        assert_eq!(table.len(), 2);
        assert!(table.peers().contains_key(&fake_onion(1)));
        assert!(!table
            .peers()
            .keys()
            .any(|onion| INTRODUCTIONS.contains(&onion.as_str())));
    }
    let body = encode_pex(&[fake_onion(3)]);
    let reply = node
        .directory_reply(tormail::QUERY_PEX, &[0u8; 32], &body)
        .expect("pex reply");
    let ads = parse_pex(&reply).unwrap();
    assert!(!ads.is_empty());
    assert!(ads.len() <= MAX_PEER_TABLE);
    // Flood from one peer still bounded.
    let flood: Vec<String> = (10u8..=30).map(fake_onion).collect();
    {
        let mut table = node.discovery_peers.lock().unwrap();
        let before = table.len();
        let added = table.ingest_pex(&fake_onion(99), &flood, &[]).unwrap();
        assert!(added <= MAX_PEX_ACCEPT_FROM_ONE);
        assert!(table.len() <= before + MAX_PEX_ACCEPT_FROM_ONE);
        assert!(table.peers().contains_key(&fake_onion(1)));
    }
}

#[test]
fn discovery_push_peers_cap_at_three_from_peer_table() {
    let chain = harness::MockChain::new();
    let dir = TempDir::new();
    let mut local = LocalConfig::headless();
    local.discovery_mesh = MeshConfig {
        enabled: true,
        bootstraps: vec![fake_onion(1), fake_onion(2), fake_onion(3), fake_onion(4)],
        warm_peers: 6,
    };
    let node = Node::open_local(
        &dir.0,
        harness::test_catalog(NetworkMode::Testnet4),
        NodeConfig {
            network: NetworkMode::Testnet4,
            confirmations: 1,
            public_server: false,
            chain: Box::new(chain.clone()),
            escrow: Default::default(),
        },
        local,
    )
    .unwrap();
    harness::unlock(&node);
    node.bootstrap_discovery_peers().unwrap();
    {
        let mut table = node.discovery_peers.lock().unwrap();
        for n in 1u8..=4 {
            table.mark_ok(&fake_onion(n)).unwrap();
        }
    }
    // Indirectly: push_targets path used by notify.
    let targets = node.discovery_peers.lock().unwrap().push_targets(&[]);
    assert_eq!(targets.len(), PUSH_PEER_TARGETS);
}
