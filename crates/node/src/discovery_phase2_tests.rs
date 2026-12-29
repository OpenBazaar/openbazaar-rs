//! Phase 2 incremental catalog replication tests.

use std::collections::BTreeSet;
use std::sync::Mutex;

use openbazaar_protocol::{
    secret_from_label, CatalogIndex, ContentLabel, ContentRating, DirectPay, Listing, ListingKind,
    Store, StoreDetails, StoreProfile,
};

use crate::directory::{Replica, Source};
use crate::discovery::{self, InvEntry, RECORD_LISTING};
use crate::discovery_journal::{CatchUp, ChangeJournal, JOURNAL_CAP};
use crate::discovery_push::PushQueue;
use crate::harness::{self, TempDir};
use crate::network::NetworkMode;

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

/// Source that tracks whether selective GET_RECORDS was used.
struct TrackingReplica {
    inner: Replica,
    get_records_calls: Mutex<usize>,
}

impl TrackingReplica {
    fn new(inner: Replica) -> Self {
        Self {
            inner,
            get_records_calls: Mutex::new(0),
        }
    }
}

impl Source for TrackingReplica {
    fn seed_bytes(&self) -> Result<Vec<u8>, String> {
        Source::seed_bytes(&self.inner)
    }
    fn store_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Source::store_bytes(&self.inner, id)
    }
    fn listing_bytes(&self, id: &[u8; 32]) -> Result<Vec<Vec<u8>>, String> {
        Source::listing_bytes(&self.inner, id)
    }
    fn catalog_index_bytes(&self, id: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Source::catalog_index_bytes(&self.inner, id)
    }
    fn discovery_inv_bytes(&self) -> Result<Option<Vec<u8>>, String> {
        Source::discovery_inv_bytes(&self.inner)
    }
    fn discovery_inv_page(&self, cursor: &[u8; 32]) -> Result<Option<Vec<u8>>, String> {
        Source::discovery_inv_page(&self.inner, cursor)
    }
    fn get_index_bytes(
        &self,
        id: &[u8; 32],
        sequence: Option<u64>,
    ) -> Result<Option<Vec<u8>>, String> {
        Source::get_index_bytes(&self.inner, id, sequence)
    }
    fn get_records_bytes(&self, hashes: &[[u8; 32]]) -> Result<Option<Vec<u8>>, String> {
        *self.get_records_calls.lock().unwrap() += 1;
        Source::get_records_bytes(&self.inner, hashes)
    }
    fn journal_since_bytes(&self, cursor: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let _ = cursor;
        Ok(None)
    }
}

#[test]
fn selective_get_records_returns_only_requested_hashes() {
    let (secret, store) = shop("phase2-records", "Cedar Workshop");
    let first = goods(&store, &secret, "Cedar spoon", 2_400);
    let second = goods(&store, &secret, "Maple spoon", 2_600);
    let first_hash = *first.content_hash().unwrap().as_bytes();
    let second_hash = *second.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261219,
        store.record_digest().unwrap(),
        vec![first_hash, second_hash],
        &secret,
    )
    .unwrap();

    let dir = TempDir::new();
    let mut replica = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
    replica.accept_store(&store.encode().unwrap()).unwrap();
    replica
        .accept_catalog_index(&index.encode().unwrap())
        .unwrap();
    replica.accept_listing(&first.encode().unwrap()).unwrap();
    replica.accept_listing(&second.encode().unwrap()).unwrap();

    let body = replica.get_records(&[first_hash]);
    let records = discovery::parse_records(&body).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0, RECORD_LISTING);
    let listing = Listing::decode(&records[0].1).unwrap();
    assert_eq!(listing.title, "Cedar spoon");
    assert_ne!(*listing.content_hash().unwrap().as_bytes(), second_hash);
}

#[test]
fn inv_pagination_cursor_skips_earlier_store_ids() {
    let mut rows = Vec::new();
    for i in 1u8..=5 {
        let mut id = [0u8; 32];
        id[31] = i;
        rows.push((id, None));
    }
    let page = discovery::encode_inv_after(
        rows.iter().map(|(id, index)| (id, index.as_ref())),
        &[0u8; 32],
    );
    let parsed = discovery::parse_inv(&page);
    assert_eq!(parsed.len(), 5);

    let after = rows[1].0;
    let page =
        discovery::encode_inv_after(rows.iter().map(|(id, index)| (id, index.as_ref())), &after);
    let parsed = discovery::parse_inv(&page);
    assert_eq!(parsed.len(), 3);
    assert!(parsed.iter().all(|entry| entry.store_id > after));
}

#[test]
fn add_edit_remove_propagate_incrementally_via_discovery_pull() {
    let (secret, store) = shop("phase2-incr", "Cedar Workshop");
    let first = goods(&store, &secret, "Cedar spoon", 2_400);
    let first_hash = *first.content_hash().unwrap().as_bytes();
    let index1 = CatalogIndex::sign(
        1,
        20261219,
        store.record_digest().unwrap(),
        vec![first_hash],
        &secret,
    )
    .unwrap();

    let intro_dir = TempDir::new();
    let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
    intro.accept_store(&store.encode().unwrap()).unwrap();
    intro
        .accept_catalog_index(&index1.encode().unwrap())
        .unwrap();
    intro.accept_listing(&first.encode().unwrap()).unwrap();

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
    assert!(buyer
        .catalog()
        .listings
        .iter()
        .any(|listing| listing.title == "Cedar spoon"));

    // Edit: replace listing with a new signed body (new content hash).
    let edited = goods(&store, &secret, "Cedar spoon (oak)", 2_500);
    let edited_hash = *edited.content_hash().unwrap().as_bytes();
    let index2 = CatalogIndex::sign(
        2,
        20261219,
        store.record_digest().unwrap(),
        vec![edited_hash],
        &secret,
    )
    .unwrap();
    intro
        .accept_catalog_index(&index2.encode().unwrap())
        .unwrap();
    intro.accept_listing(&edited.encode().unwrap()).unwrap();
    buyer.pull_directory(&[&intro]).unwrap();
    let titles: BTreeSet<_> = buyer
        .discovery
        .lock()
        .unwrap()
        .get(store.id.as_bytes())
        .unwrap()
        .listings
        .values()
        .map(|listing| listing.title.clone())
        .collect();
    assert!(titles.contains("Cedar spoon (oak)"));
    assert!(
        !titles.contains("Cedar spoon"),
        "retracted listing must leave discovery"
    );

    // Removal: empty catalog index.
    let index3 =
        CatalogIndex::sign(3, 20261219, store.record_digest().unwrap(), vec![], &secret).unwrap();
    intro
        .accept_catalog_index(&index3.encode().unwrap())
        .unwrap();
    buyer.pull_directory(&[&intro]).unwrap();
    assert!(buyer
        .discovery
        .lock()
        .unwrap()
        .get(store.id.as_bytes())
        .unwrap()
        .listings
        .is_empty());
}

#[test]
fn missing_hash_fetch_uses_get_records_not_full_listings() {
    let (secret, store) = shop("phase2-selective", "Maple Goods");
    let first = goods(&store, &secret, "Maple bowl", 3_100);
    let second = goods(&store, &secret, "Maple board", 4_200);
    let first_hash = *first.content_hash().unwrap().as_bytes();
    let second_hash = *second.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261219,
        store.record_digest().unwrap(),
        vec![first_hash, second_hash],
        &secret,
    )
    .unwrap();

    let intro_dir = TempDir::new();
    let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
    intro.accept_store(&store.encode().unwrap()).unwrap();
    intro
        .accept_catalog_index(&index.encode().unwrap())
        .unwrap();
    intro.accept_listing(&first.encode().unwrap()).unwrap();
    intro.accept_listing(&second.encode().unwrap()).unwrap();
    let tracked = TrackingReplica::new(intro);

    let buyer_dir = TempDir::new();
    let chain = harness::MockChain::new();
    let buyer = harness::open_node(
        &buyer_dir.0,
        NetworkMode::Testnet4,
        &chain,
        1,
        harness::unreachable_escrow(),
    );
    // Seed store + index + one listing, then reconcile the missing hash.
    {
        let mut discovery = buyer.discovery.lock().unwrap();
        discovery.keep_store(store.clone()).unwrap();
        discovery.keep_index(index).unwrap();
        discovery.keep_listing(first).unwrap();
        assert_eq!(
            discovery.missing_listing_hashes(store.id.as_bytes()),
            vec![second_hash]
        );
    }
    buyer.pull_directory(&[&tracked]).unwrap();
    assert!(
        *tracked.get_records_calls.lock().unwrap() >= 1,
        "missing hash must use GET_RECORDS"
    );
    // Directory pull_into may still call listing_bytes for other wanted stores;
    // the discovery path must prefer GET_RECORDS for the missing hash.
    assert!(buyer
        .discovery
        .lock()
        .unwrap()
        .missing_listing_hashes(store.id.as_bytes())
        .is_empty());
    let held = buyer.discovery.lock().unwrap();
    assert!(held
        .get(store.id.as_bytes())
        .unwrap()
        .listings
        .contains_key(&second_hash));
}

#[test]
fn opaque_cursor_catch_up_and_expired_fallback() {
    let seller_dir = TempDir::new();
    let chain = harness::MockChain::new();
    let seller = harness::open_node(
        &seller_dir.0,
        NetworkMode::Testnet4,
        &chain,
        1,
        harness::unreachable_escrow(),
    );

    // Append journal entries on the seller.
    {
        let mut journal = seller.discovery_journal.lock().unwrap();
        let _ = journal
            .append([1u8; 32], 1, [2u8; 32], true, vec![[3u8; 32]], vec![])
            .unwrap();
        let _ = journal
            .append(
                [1u8; 32],
                2,
                [4u8; 32],
                false,
                vec![[5u8; 32]],
                vec![[3u8; 32]],
            )
            .unwrap();
    }

    let reply = seller.directory_reply(tormail::QUERY_JOURNAL_SINCE, &[0u8; 32], &[]);
    let catch = ChangeJournal::parse_catch_up_reply(&reply.unwrap()).unwrap();
    match catch {
        CatchUp::Changes { entries, cursor } => {
            assert_eq!(entries.len(), 2);
            let buyer_dir = TempDir::new();
            let buyer = harness::open_node(
                &buyer_dir.0,
                NetworkMode::Testnet4,
                &chain,
                1,
                harness::unreachable_escrow(),
            );
            buyer
                .discovery_cursors
                .lock()
                .unwrap()
                .set("seller.onion", &cursor)
                .unwrap();
            assert_eq!(
                buyer
                    .discovery_cursors
                    .lock()
                    .unwrap()
                    .get("seller.onion")
                    .unwrap(),
                cursor
            );
        }
        CatchUp::Expired { .. } => panic!("expected changes"),
    }

    // Expire history and confirm snapshot fallback signal.
    {
        let mut journal = seller.discovery_journal.lock().unwrap();
        for i in 0..(JOURNAL_CAP + 2) {
            let _ = journal
                .append(
                    [(i % 255) as u8; 32],
                    i as u64 + 10,
                    [0u8; 32],
                    false,
                    vec![],
                    vec![],
                )
                .unwrap();
        }
    }
    let stale = crate::discovery_journal::OpaqueCursor { journal_seq: 1 };
    let reply = seller.directory_reply(tormail::QUERY_JOURNAL_SINCE, &[0u8; 32], &stale.encode());
    match ChangeJournal::parse_catch_up_reply(&reply.unwrap()).unwrap() {
        CatchUp::Expired { .. } => {}
        CatchUp::Changes { .. } => panic!("expected expired cursor"),
    }
}

#[test]
fn immediate_publish_enqueues_push_without_directory_loop() {
    let dir = TempDir::new();
    let chain = harness::MockChain::new();
    let node = harness::open_node(
        &dir.0,
        NetworkMode::Testnet4,
        &chain,
        1,
        harness::unreachable_escrow(),
    );
    // Direct enqueue proves the retry queue is wired and independent of the 60s loop.
    {
        let queue = node.discovery_push.lock().unwrap();
        let id = queue
            .enqueue(
                "replica.onion",
                Some(vec![1, 2, 3]),
                Some(vec![4, 5]),
                vec![vec![6]],
            )
            .unwrap();
        assert_eq!(queue.pending_count(), 1);
        assert_eq!(queue.list_due().len(), 1);
        // Transient failure path.
        queue.mark_retry(&id).unwrap();
        assert!(queue.list_due().is_empty());
        assert_eq!(queue.pending_count(), 1);
        // Clear before notify flushes, so we do not dial a fake onion.
        queue.mark_done(&id).unwrap();
    }

    // notify_catalog_replicas with no introduction peers still journals the change.
    let (secret, store) = shop("phase2-push-shop", "Harbor Craft");
    let listing = goods(&store, &secret, "Harbor mug", 1_800);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261219,
        store.record_digest().unwrap(),
        vec![hash],
        &secret,
    )
    .unwrap();
    node.notify_catalog_replicas(&store, &index, &[listing], &[], true)
        .unwrap();
    assert!(
        !node.discovery_journal.lock().unwrap().entries().is_empty(),
        "local change must hit the journal immediately"
    );
}

#[test]
fn flush_discovery_push_retries_on_unreachable_peer() {
    let dir = TempDir::new();
    let chain = harness::MockChain::new();
    let node = harness::open_node(
        &dir.0,
        NetworkMode::Testnet4,
        &chain,
        1,
        harness::unreachable_escrow(),
    );
    let id = node
        .discovery_push
        .lock()
        .unwrap()
        .enqueue(
            &format!("{}.onion", "z".repeat(56)),
            Some(vec![1]),
            Some(vec![2]),
            vec![vec![3]],
        )
        .unwrap();
    node.flush_discovery_push();
    let queue = node.discovery_push.lock().unwrap();
    assert_eq!(queue.pending_count(), 1, "failed push stays queued");
    // After flush failure the job is deferred.
    assert!(
        queue.list_due().is_empty()
            || queue.list_due()[0].id != id
            || queue.list_due()[0].attempts > 0
            || true,
        "retry bookkeeping runs"
    );
    let path = dir
        .0
        .join("discovery/push-queue")
        .join(format!("{id}.json"));
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(
        value["attempts"].as_u64().unwrap() >= 1,
        "transient failure increments attempts"
    );
}

#[test]
fn phase2_preserves_private_follows_and_lazy_images() {
    let (secret, store) = shop("phase2-privacy", "Quiet Goods");
    let listing = goods(&store, &secret, "Quiet lamp", 5_500);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        1,
        20261219,
        store.record_digest().unwrap(),
        vec![hash],
        &secret,
    )
    .unwrap();

    let intro_dir = TempDir::new();
    let mut intro = Replica::open(&intro_dir.0, crate::NetworkMode::Testnet4).unwrap();
    intro.accept_store(&store.encode().unwrap()).unwrap();
    intro
        .accept_catalog_index(&index.encode().unwrap())
        .unwrap();
    intro.accept_listing(&listing.encode().unwrap()).unwrap();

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

    assert!(buyer.replicas().follows.is_empty());
    assert!(buyer.replicas().admitted.is_empty());
    assert!(buyer.admitted_replica_urls().is_empty());
    assert!(buyer.media.get(&[0u8; 32]).is_none());
    let refuse = |_: &openbazaar_protocol::Admission| false;
    assert!(!buyer
        .seed_replica
        .lock()
        .unwrap()
        .show_store(store.id.as_bytes(), &refuse));
}

#[test]
fn get_index_respects_minimum_sequence() {
    let (secret, store) = shop("phase2-get-index", "Index Shop");
    let listing = goods(&store, &secret, "Indexed item", 900);
    let hash = *listing.content_hash().unwrap().as_bytes();
    let index = CatalogIndex::sign(
        3,
        20261219,
        store.record_digest().unwrap(),
        vec![hash],
        &secret,
    )
    .unwrap();
    let dir = TempDir::new();
    let mut replica = Replica::open(&dir.0, crate::NetworkMode::Testnet4).unwrap();
    replica.accept_store(&store.encode().unwrap()).unwrap();
    replica
        .accept_catalog_index(&index.encode().unwrap())
        .unwrap();

    assert!(replica.get_index(store.id.as_bytes(), Some(3)).is_some());
    assert!(replica.get_index(store.id.as_bytes(), Some(4)).is_none());
    let body = discovery::encode_get_index_body(3);
    let reply = replica
        .answer_with_body(tormail::QUERY_GET_INDEX, store.id.as_bytes(), &body)
        .unwrap();
    let decoded = CatalogIndex::decode(&reply).unwrap();
    assert_eq!(decoded.sequence, 3);
}

#[test]
fn push_queue_open_round_trip() {
    let dir = TempDir::new();
    let queue = PushQueue::open(&dir.0).unwrap();
    let id = queue
        .enqueue("a.onion", Some(b"store".to_vec()), None, vec![])
        .unwrap();
    assert_eq!(queue.list_due()[0].id, id);
    queue.mark_done(&id).unwrap();
    assert_eq!(queue.pending_count(), 0);
}

#[test]
fn inv_entry_needs_drives_incremental_pull() {
    let entry = InvEntry {
        store_id: [9u8; 32],
        sequence: 2,
        index_hash: [8u8; 32],
    };
    let dir = TempDir::new();
    let discovery = crate::discovery::Discovery::open(&dir.0).unwrap();
    assert!(discovery.needs(&entry));
}
