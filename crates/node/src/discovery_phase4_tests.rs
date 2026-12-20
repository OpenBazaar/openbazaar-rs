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
