//! Phase 4 abuse resistance, curation overlay, and ranking hook tests.

use openbazaar_protocol::{
    secret_from_label, CatalogIndex, ContentLabel, ContentRating, DirectPay, Listing, ListingKind,
    PublishingLease, Store, StoreDetails, StoreId, StoreProfile, TEST_DIFFICULTY, TEST_EPOCH_SECS,
};

use crate::discovery::Discovery;
use crate::discovery_curation::{CurationDirectory, CurationOverlay};
use crate::discovery_quota::{unix_now, AbusePolicy};
use crate::discovery_rank::{bond_ranking_signal, score_store, CURATED_DIRECTORY_BOOST};
use crate::harness::{self, TempDir};
use crate::network::NetworkMode;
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
            onion: format!("{}.onion", "f".repeat(56)),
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

fn open_policy(dir: &std::path::Path, policy: AbusePolicy) -> Discovery {
    Discovery::open_with_policy(dir, policy).unwrap()
}

#[test]
fn pow_lease_accepts_valid_rejects_expired_wrong_store_and_renews() {
    let dir = TempDir::new();
    let mut discovery = open_policy(&dir.0, AbusePolicy::test());
    let (secret, store) = shop("phase4-lease", "Cedar Lease");
    let now = unix_now();
    let lease = PublishingLease::mint(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, now).unwrap();
    discovery.keep_lease(lease.clone()).unwrap();
    discovery
        .keep_store_with_lease(store.clone(), Some(lease.clone()))
        .unwrap();
    assert!(discovery.get(store.id.as_bytes()).is_some());

    let other = secret_from_label("phase4-other");
    assert!(lease
        .verify_for(&openbazaar_protocol::xonly(&other), TEST_DIFFICULTY, now)
        .is_err());
    assert!(lease
        .verify_for(store.id.as_bytes(), TEST_DIFFICULTY, lease.expires_at)
        .is_err());
    assert!(lease
        .verify_for(store.id.as_bytes(), TEST_DIFFICULTY + 5, now)
        .is_err());

    let renewed =
        PublishingLease::renew(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, &lease).unwrap();
    assert_eq!(renewed.epoch, lease.epoch + 1);
    discovery.keep_lease(renewed).unwrap();
}

#[test]
fn require_pow_rejects_store_without_lease() {
    let dir = TempDir::new();
    let mut discovery = open_policy(&dir.0, AbusePolicy::test());
    let (_secret, store) = shop("phase4-nolease", "No Lease Shop");
    let err = discovery.keep_store(store).unwrap_err();
    assert!(err.contains("publishing lease"), "{err}");
}

#[test]
fn spam_flood_hits_quotas_and_eviction_keeps_legitimate_store() {
    let dir = TempDir::new();
    let mut policy = AbusePolicy::test();
    policy.max_stores = 8;
    policy.max_global_bytes = 48 * 1024;
    policy.max_updates_per_hour = 3;
    let mut discovery = open_policy(&dir.0, policy.clone());

    // Legitimate store with a strong-enough lease.
    let now = unix_now();
    let (good_secret, good) = shop("phase4-good", "Good Shop");
    let good_lease =
        PublishingLease::mint(&good_secret, TEST_DIFFICULTY + 2, TEST_EPOCH_SECS, now).unwrap();
    discovery
        .keep_store_with_lease(good.clone(), Some(good_lease))
        .unwrap();
    let listing = goods(&good, &good_secret, "Good spoon", 1_000);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261220,
        good.record_digest().unwrap(),
        vec![hash],
        &good_secret,
    )
    .unwrap();
    discovery.keep_index(index).unwrap();
    discovery.keep_listing(listing).unwrap();

    // Sybil flood: many stores with minimum difficulty leases.
    for n in 0..32u8 {
        let (secret, store) = shop(&format!("phase4-sybil-{n}"), &format!("Sybil {n}"));
        let lease = PublishingLease::mint(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, now).unwrap();
        let _ = discovery.keep_store_with_lease(store, Some(lease));
    }
    assert!(discovery.stores().len() <= policy.max_stores);
    assert!(
        discovery.get(good.id.as_bytes()).is_some(),
        "legitimate store should survive eviction under a Sybil flood"
    );
    assert!(discovery.quotas().global_bytes() <= policy.max_global_bytes);

    // Update budget: further index bumps for a sybil should eventually fail.
    let (flood_secret, flood) = shop("phase4-flood-updates", "Flood Updates");
    let flood_lease =
        PublishingLease::mint(&flood_secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, now).unwrap();
    if discovery
        .keep_store_with_lease(flood.clone(), Some(flood_lease))
        .is_ok()
    {
        let mut last_err = None;
        for seq in 1..=policy.max_updates_per_hour + 2 {
            let index = CatalogIndex::sign(
                seq as u64,
                20261220,
                flood.record_digest().unwrap(),
                vec![],
                &flood_secret,
            )
            .unwrap();
            match discovery.keep_index(index) {
                Ok(()) => {}
                Err(err) => {
                    last_err = Some(err);
                    break;
                }
            }
        }
        assert!(
            last_err
                .as_deref()
                .is_some_and(|err| err.contains("update budget")),
            "expected update budget error, got {last_err:?}"
        );
    }
}

#[test]
fn curation_overlay_annotates_without_hiding_unpaid_discovery() {
    let dir = TempDir::new();
    let mut discovery = open_policy(&dir.0, AbusePolicy::permissive());
    let (secret, store) = shop("phase4-curated", "Free Discovered");
    discovery.keep_store(store.clone()).unwrap();
    let listing = goods(&store, &secret, "Free mug", 800);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261220,
        store.record_digest().unwrap(),
        vec![hash],
        &secret,
    )
    .unwrap();
    discovery.keep_index(index).unwrap();
    discovery.keep_listing(listing).unwrap();

    let mut curation = CurationOverlay::open(&dir.0.join("discovery")).unwrap();
    // No directory subscribed: store is still applied to the market.
    let mut catalog = openbazaar_protocol::fixture_catalog();
    catalog.stores.clear();
    catalog.listings.clear();
    discovery.apply(&mut catalog, StoreId::from_bytes([1u8; 32]), |_| false);
    assert_eq!(catalog.stores.len(), 1);
    assert!(curation.listed_by(store.id.as_bytes()).is_empty());

    let key = [0xabu8; 32];
    curation
        .subscribe(CurationDirectory {
            key,
            label: "Cedar Directory".into(),
            bootstraps: vec![],
        })
        .unwrap();
    // Directory lists someone else — free store stays visible, without badge.
    curation.set_listed(key, [[9u8; 32]]);
    let score = score_store(&store.id, &curation, false);
    assert_eq!(score.score, 0);
    assert!(score.signals.curated_directories.is_empty());

    curation.set_listed(key, [*store.id.as_bytes()]);
    let boosted = score_store(&store.id, &curation, bond_ranking_signal(true));
    assert!(boosted.score >= CURATED_DIRECTORY_BOOST);
    assert_eq!(
        boosted.signals.curated_directories,
        vec!["Cedar Directory".to_string()]
    );
}

#[test]
fn node_with_test_pow_policy_accepts_lease_submit() {
    let data = TempDir::new();
    let chain = harness::MockChain::new();
    let mut local = LocalConfig::headless();
    local.discovery_abuse = AbusePolicy::test();
    let node = Node::open_local(
        &data.0,
        harness::test_catalog(NetworkMode::Testnet4),
        NodeConfig {
            network: NetworkMode::Testnet4,
            confirmations: 1,
            public_server: false,
            chain: Box::new(chain.clone()),
            escrow: harness::unreachable_escrow(),
        },
        local,
    )
    .unwrap();
    harness::unlock(&node);

    let (secret, store) = shop("phase4-submit", "Submit Lease");
    let lease = PublishingLease::mint(
        &secret,
        TEST_DIFFICULTY,
        TEST_EPOCH_SECS,
        crate::discovery_quota::unix_now(),
    )
    .unwrap();
    assert!(node.directory_submit(tormail::SUBMIT_POW_LEASE, &lease.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_STORE, &store.encode().unwrap()));
    let listing = goods(&store, &secret, "Lease spoon", 900);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261220,
        store.record_digest().unwrap(),
        vec![hash],
        &secret,
    )
    .unwrap();
    assert!(node.directory_submit(tormail::SUBMIT_CATALOG_INDEX, &index.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_LISTING, &listing.encode().unwrap()));

    let discovery = node.discovery.lock().unwrap_or_else(|err| err.into_inner());
    assert!(discovery.get(store.id.as_bytes()).is_some());
    assert!(discovery.get(store.id.as_bytes()).unwrap().lease.is_some());
}

/// Regression: one INV row without a PoW lease must not block merging other
/// successfully pulled discovery stores into the HTTP catalog.
#[test]
fn pull_discovery_skips_leaseless_inv_and_still_refreshes_catalog() {
    use crate::directory::Source;
    use crate::discovery::{encode_inv, encode_records, RECORD_LEASE};
    use openbazaar_protocol::CatalogIndex;
    use std::collections::BTreeMap;

    struct MeshSource {
        inv: Vec<u8>,
        stores: BTreeMap<[u8; 32], Vec<u8>>,
        indexes: BTreeMap<[u8; 32], Vec<u8>>,
        listings: BTreeMap<[u8; 32], Vec<u8>>,
        leases: BTreeMap<[u8; 32], Vec<u8>>,
    }

    impl Source for MeshSource {
        fn seed_bytes(&self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }
        fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
            Ok(self.stores.get(id).cloned())
        }
        fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
            Ok(self.listings.get(id).cloned().into_iter().collect())
        }
        fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
            Ok(self.indexes.get(id).cloned())
        }
        fn discovery_inv_page(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
            let _ = cursor;
            Ok(Some(self.inv.clone()))
        }
        fn get_records_bytes(&self, hashes: &[[u8; 32]]) -> Result<Option<Vec<u8>>, String> {
            let mut records = Vec::new();
            for hash in hashes {
                if let Some(bytes) = self.leases.get(hash) {
                    records.push((RECORD_LEASE, bytes.clone()));
                }
                if let Some(bytes) = self.listings.get(hash) {
                    records.push((crate::discovery::RECORD_LISTING, bytes.clone()));
                }
            }
            if records.is_empty() {
                Ok(None)
            } else {
                Ok(Some(encode_records(&records)))
            }
        }
    }

    let (good_secret, good_store) = shop("phase4-good-mesh", "Cedar Mesh Shop");
    let good_listing = goods(&good_store, &good_secret, "Cedar spoon", 15_000);
    let good_hash = *good_listing.content_hash().unwrap().as_bytes();
    let good_index = CatalogIndex::sign(
        1,
        20261220,
        good_store.record_digest().unwrap(),
        vec![good_hash],
        &good_secret,
    )
    .unwrap();
    let good_lease =
        PublishingLease::mint(&good_secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, unix_now()).unwrap();

    let (bad_secret, bad_store) = shop("phase4-bad-mesh", "Leaseless Peer");
    let bad_index = CatalogIndex::sign(
        1,
        20261220,
        bad_store.record_digest().unwrap(),
        vec![],
        &bad_secret,
    )
    .unwrap();

    let inv = encode_inv([
        (good_store.id.as_bytes(), Some(&good_index)),
        (bad_store.id.as_bytes(), Some(&bad_index)),
    ]);
    let source = MeshSource {
        inv,
        stores: BTreeMap::from([
            (*good_store.id.as_bytes(), good_store.encode().unwrap()),
            (*bad_store.id.as_bytes(), bad_store.encode().unwrap()),
        ]),
        indexes: BTreeMap::from([
            (*good_store.id.as_bytes(), good_index.encode().unwrap()),
            (*bad_store.id.as_bytes(), bad_index.encode().unwrap()),
        ]),
        listings: BTreeMap::from([(good_hash, good_listing.encode().unwrap())]),
        leases: BTreeMap::from([(*good_store.id.as_bytes(), good_lease.encode().unwrap())]),
    };

    let data = TempDir::new();
    let chain = harness::MockChain::new();
    let mut local = LocalConfig::headless();
    local.discovery_abuse = AbusePolicy::test();
    let buyer = Node::open_local(
        &data.0,
        harness::test_catalog(NetworkMode::Testnet4),
        NodeConfig {
            network: NetworkMode::Testnet4,
            confirmations: 1,
            public_server: false,
            chain: Box::new(chain.clone()),
            escrow: harness::unreachable_escrow(),
        },
        local,
    )
    .unwrap();

    let pull = buyer.pull_discovery_only(&[&source as &dyn Source]);
    assert!(
        pull.is_err(),
        "leaseless INV row should still surface as a soft error"
    );
    assert!(
        buyer
            .discovery
            .lock()
            .unwrap()
            .get(good_store.id.as_bytes())
            .is_some(),
        "leased store must be kept despite a sibling INV failure"
    );
    assert!(
        buyer
            .catalog()
            .listings
            .iter()
            .any(|listing| listing.title == "Cedar spoon"),
        "refresh_market must run even when pull_discovery returns Err"
    );
    assert!(
        buyer
            .discovery
            .lock()
            .unwrap()
            .get(bad_store.id.as_bytes())
            .is_none(),
        "leaseless store must not be kept under require_pow"
    );
}

/// Regression: DISCOVERY_INV must advertise mesh discovery stores even when the
/// seed replica already holds the node's own store (non-empty replica INV).
#[test]
fn discovery_inv_query_includes_mesh_stores_not_only_seed_replica() {
    use openbazaar_protocol::CatalogIndex;

    let data = TempDir::new();
    let chain = harness::MockChain::new();
    let mut local = LocalConfig::headless();
    local.discovery_abuse = AbusePolicy::test();
    let node = Node::open_local(
        &data.0,
        harness::test_catalog(NetworkMode::Testnet4),
        NodeConfig {
            network: NetworkMode::Testnet4,
            confirmations: 1,
            public_server: false,
            chain: Box::new(chain.clone()),
            escrow: harness::unreachable_escrow(),
        },
        local,
    )
    .unwrap();
    harness::unlock(&node);

    let (own_secret, own_store) = shop("phase4-inv-own", "My store");
    // Seed the replica with the node's own store so replica INV is non-empty —
    // the old handler preferred that INV and hid mesh discovery rows.
    node.seed_replica
        .lock()
        .unwrap()
        .accept_store(&own_store.encode().unwrap())
        .unwrap();
    assert!(
        !node.seed_replica.lock().unwrap().discovery_inv().is_empty(),
        "precondition: seed replica INV is non-empty"
    );

    let (secret, store) = shop("phase4-inv-mesh", "Cedar Mesh Shop");
    let lease =
        PublishingLease::mint(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, unix_now()).unwrap();
    let listing = goods(&store, &secret, "Cedar spoon", 15_000);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261220,
        store.record_digest().unwrap(),
        vec![hash],
        &secret,
    )
    .unwrap();
    assert!(node.directory_submit(tormail::SUBMIT_POW_LEASE, &lease.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_STORE, &store.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_CATALOG_INDEX, &index.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_LISTING, &listing.encode().unwrap()));

    let inv = node
        .directory_reply(tormail::QUERY_DISCOVERY_INV, &[0u8; 32], &[])
        .expect("DISCOVERY_INV reply");
    let entries = crate::discovery::parse_inv(&inv);
    assert!(
        entries
            .iter()
            .any(|entry| entry.store_id == *store.id.as_bytes()),
        "mesh discovery store must appear in DISCOVERY_INV, got {} entries",
        entries.len()
    );
    let _ = own_secret;
}

#[test]
fn own_publishing_lease_is_reused_and_served_without_a_discovery_row() {
    let data = TempDir::new();
    let chain = harness::MockChain::new();
    let mut local = LocalConfig::headless();
    local.discovery_abuse = AbusePolicy::test();
    let node = Node::open_local(
        &data.0,
        harness::test_catalog(NetworkMode::Testnet4),
        NodeConfig {
            network: NetworkMode::Testnet4,
            confirmations: 1,
            public_server: false,
            chain: Box::new(chain.clone()),
            escrow: harness::unreachable_escrow(),
        },
        local,
    )
    .unwrap();
    harness::unlock(&node);
    node.set_role(crate::store_profile::Role::Seller).unwrap();
    node.publish_listing(&serde_json::json!({
        "title": "Lease spoon",
        "category": "Home",
        "shipFrom": "Maine",
        "description": "A small item.",
        "priceSats": 2400,
        "stock": 1
    }))
    .unwrap();

    // First mint may run on a background thread; wait until the outbox is written.
    node.ensure_own_publishing_lease_blocking().unwrap();
    let first = node
        .seed_replica
        .lock()
        .unwrap()
        .read_outbox("pow-lease")
        .expect("first mint writes the outbox");
    // Subsequent calls must reuse without reminting (and without blocking HTTP).
    node.ensure_own_publishing_lease().unwrap();
    let second = node
        .seed_replica
        .lock()
        .unwrap()
        .read_outbox("pow-lease")
        .expect("reuse keeps the outbox");
    assert_eq!(first, second, "a live own lease must not be reminted");

    let own_id = *node.own_store.as_bytes();
    assert!(
        node.discovery.lock().unwrap().get(&own_id).is_none(),
        "precondition: own store is not a discovered-store row"
    );
    let reply = node
        .directory_reply(tormail::QUERY_GET_RECORDS, &[0u8; 32], &own_id)
        .expect("GET_RECORDS reply");
    let records = crate::discovery::parse_records(&reply).unwrap();
    assert!(
        records
            .iter()
            .any(|(tag, bytes)| *tag == crate::discovery::RECORD_LEASE && bytes == &first),
        "peers must be able to fetch the own publishing lease"
    );

    let inv = node
        .directory_reply(tormail::QUERY_DISCOVERY_INV, &[0u8; 32], &[])
        .expect("DISCOVERY_INV reply");
    let entries = crate::discovery::parse_inv(&inv);
    assert!(
        entries.iter().any(|entry| entry.store_id == own_id),
        "own store with a live lease must appear in DISCOVERY_INV"
    );
}

fn open_test_node(data: &TempDir) -> Node {
    let chain = harness::MockChain::new();
    let mut local = LocalConfig::headless();
    local.discovery_abuse = AbusePolicy::test();
    let node = Node::open_local(
        &data.0,
        harness::test_catalog(NetworkMode::Testnet4),
        NodeConfig {
            network: NetworkMode::Testnet4,
            confirmations: 1,
            public_server: false,
            chain: Box::new(chain),
            escrow: harness::unreachable_escrow(),
        },
        local,
    )
    .unwrap();
    harness::unlock(&node);
    node
}

#[test]
fn buyer_and_empty_store_are_not_queued_for_discovery() {
    let data = TempDir::new();
    let node = open_test_node(&data);
    node.queue_catalog_index().unwrap();
    assert!(
        node.seed_replica
            .lock()
            .unwrap()
            .read_outbox("store")
            .is_none(),
        "a fresh node with no listings must not queue its default store"
    );

    node.set_role(crate::store_profile::Role::Buyer).unwrap();
    node.publish_listing(&serde_json::json!({
        "title": "Buyer spoon",
        "category": "Home",
        "shipFrom": "Maine",
        "description": "A small item.",
        "priceSats": 2400,
        "stock": 1
    }))
    .unwrap();
    node.queue_catalog_index().unwrap();
    assert!(
        node.seed_replica
            .lock()
            .unwrap()
            .read_outbox("store")
            .is_none(),
        "a buyer must not publish a store"
    );
}

#[test]
fn seller_without_onboarding_role_publishes_once_a_listing_exists() {
    let data = TempDir::new();
    let node = open_test_node(&data);
    assert!(node.role().is_none());
    node.publish_listing(&serde_json::json!({
        "title": "Upgrade spoon",
        "category": "Home",
        "shipFrom": "Maine",
        "description": "A small item.",
        "priceSats": 2400,
        "stock": 1
    }))
    .unwrap();
    assert!(
        node.seed_replica
            .lock()
            .unwrap()
            .read_outbox("store")
            .is_some(),
        "an upgraded seller with a listing must still publish"
    );
}

#[test]
fn blocked_store_submit_is_refused() {
    let data = TempDir::new();
    let node = open_test_node(&data);
    let (secret, store) = shop("phase4-block-submit", "Blocked Submit");
    let lease =
        PublishingLease::mint(&secret, TEST_DIFFICULTY, TEST_EPOCH_SECS, unix_now()).unwrap();
    let listing = goods(&store, &secret, "Cedar spoon", 15_000);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261220,
        store.record_digest().unwrap(),
        vec![hash],
        &secret,
    )
    .unwrap();
    assert!(node.directory_submit(tormail::SUBMIT_POW_LEASE, &lease.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_STORE, &store.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_CATALOG_INDEX, &index.encode().unwrap()));
    assert!(node.directory_submit(tormail::SUBMIT_LISTING, &listing.encode().unwrap()));
    node.discovery
        .lock()
        .unwrap()
        .block_stores(&[*store.id.as_bytes()])
        .unwrap();
    assert!(!node.directory_submit(tormail::SUBMIT_POW_LEASE, &lease.encode().unwrap()));
    assert!(!node.directory_submit(tormail::SUBMIT_STORE, &store.encode().unwrap()));
    assert!(node
        .discovery
        .lock()
        .unwrap()
        .get(store.id.as_bytes())
        .is_none());
}
