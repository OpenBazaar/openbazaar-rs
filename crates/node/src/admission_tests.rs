//! The store's own fee address: paid from outside the wallet, renewed after
//! the epoch, and never paid twice while a fee is still confirming.

use bitcoin::absolute::LockTime;
use bitcoin::transaction::Version;
use bitcoin::{Address, Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};
use openbazaar_protocol::{
    secret_from_label, xonly, Admission, DirectoryTerms, SeedDocument, TermsEntry, TermsSchedule, EPOCH_BLOCKS, FEE_SATS, NOTICE_BLOCKS,
};

use crate::admission::{fee_confirmed, store_fee_address};
use crate::chain::ChainSource;
use crate::harness::{self, MockChain, TempDir};
use crate::network::NetworkMode;
use crate::store_profile::Role;
use crate::Node;

fn seller(dir: &TempDir, chain: &MockChain) -> (Node, SeedDocument) {
    let node = harness::open_node(&dir.0, NetworkMode::Testnet4, chain, 1, harness::unreachable_escrow());
    let secret = secret_from_label("store-fee-address-head");
    let head = SeedDocument::sign(5, vec![format!("{}.onion", "a".repeat(56))], DirectoryTerms::standard(xonly(&secret)), None, &secret).unwrap();
    node.seed_replica.lock().unwrap().accept_document(&head.encode().unwrap(), &xonly(&secret)).unwrap();
    node.set_role(Role::Seller).unwrap();
    (node, head)
}

fn fee_address(node: &Node, head: &SeedDocument) -> Address {
    store_fee_address(&head.schedule.at(0).unwrap().terms.fee_key, node.own_store.as_bytes(), NetworkMode::Testnet4.bitcoin()).unwrap()
}

/// Someone outside the node, an exchange or a swap, pays `script`.
fn pay_from_outside(chain: &MockChain, script: ScriptBuf, sats: u64) -> Transaction {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(7);
    let tx = Transaction {
        version: Version::TWO,
        lock_time: LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint { txid: bitcoin::Txid::from_raw_hash(bitcoin::hashes::Hash::all_zeros()), vout: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) },
            script_sig: ScriptBuf::new(),
            sequence: Sequence::ENABLE_RBF_NO_LOCKTIME,
            witness: Witness::default(),
        }],
        output: vec![TxOut { value: Amount::from_sat(sats), script_pubkey: script }],
    };
    chain.broadcast(&tx).unwrap();
    tx
}

fn queued_admission(node: &Node) -> Option<Admission> {
    node.seed_replica.lock().unwrap().read_outbox("admission").map(|bytes| Admission::decode(&bytes).unwrap())
}

fn fee_route(node: &Node) -> serde_json::Value {
    let (status, value) = harness::request(node, "GET", "/directory/fee", "");
    assert!(status.contains("200"), "{status} {value}");
    value
}

#[test]
fn a_payment_from_outside_the_wallet_admits_the_store() {
    let dir = TempDir::new();
    let chain = MockChain::new();
    let (node, head) = seller(&dir, &chain);
    let address = fee_address(&node, &head);
    assert_eq!(fee_route(&node)["state"], "checking");

    node.publish_admission().unwrap();
    let route = fee_route(&node);
    assert_eq!(route["available"], true);
    assert_eq!(route["address"], address.to_string());
    assert_eq!(route["sats"], FEE_SATS);
    assert_eq!(route["state"], "unpaid");
    assert_eq!(chain.broadcasts().len(), 0, "the node does not pay the fee");

    pay_from_outside(&chain, address.script_pubkey(), FEE_SATS - 1);
    chain.mine();
    node.publish_admission().unwrap();
    assert_eq!(fee_route(&node)["state"], "unpaid", "a short payment does not count");
    assert_eq!(chain.broadcasts().len(), 1, "the node still does not pay");
    pay_from_outside(&chain, address.script_pubkey(), FEE_SATS);
    node.publish_admission().unwrap();
    assert_eq!(fee_route(&node)["state"], "confirming");
    assert!(queued_admission(&node).is_none());

    chain.mine();
    let height = chain.tip();
    node.publish_admission().unwrap();
    let admission = queued_admission(&node).expect("the outside payment admits the store");
    assert_eq!((admission.version, admission.store_id, admission.height), (2, *node.own_store.as_bytes(), height));
    assert!(fee_confirmed(&chain, NetworkMode::Testnet4, &head, &admission));
    let route = fee_route(&node);
    assert_eq!(route["state"], "listed");
    assert_eq!(route["listedUntilHeight"], height + EPOCH_BLOCKS);
    assert_eq!(chain.broadcasts().len(), 2, "the node broadcast nothing of its own");
}

#[test]
fn an_outside_payment_lists_the_store_again_after_the_epoch() {
    let dir = TempDir::new();
    let chain = MockChain::new();
    let (node, head) = seller(&dir, &chain);
    harness::fund_node_wallet(&node, &chain, 200_000);
    let script = fee_address(&node, &head).script_pubkey();

    node.publish_admission().unwrap();
    assert_eq!(chain.broadcasts().len(), 0, "a funded wallet does not pay the fee");
    pay_from_outside(&chain, script.clone(), FEE_SATS);
    node.publish_admission().unwrap();
    assert_eq!(fee_route(&node)["state"], "confirming");
    chain.mine();
    node.publish_admission().unwrap();
    let first_height = queued_admission(&node).expect("listed").height;

    *chain.0.tip.lock().unwrap() = first_height + EPOCH_BLOCKS + 1;
    node.publish_admission().unwrap();
    assert_eq!(chain.broadcasts().len(), 1, "the node does not renew the fee from the wallet");
    assert_eq!(fee_route(&node)["state"], "unpaid");
    pay_from_outside(&chain, script, FEE_SATS);
    node.publish_admission().unwrap();
    assert_eq!(fee_route(&node)["state"], "confirming");
    chain.mine();
    node.publish_admission().unwrap();
    let renewed = queued_admission(&node).unwrap();
    assert_eq!(renewed.height, chain.tip());
    assert!(fee_confirmed(&chain, NetworkMode::Testnet4, &head, &renewed));
}

#[test]
fn a_funded_wallet_does_not_pay_the_directory_fee() {
    let dir = TempDir::new();
    let chain = MockChain::new();
    let (node, _head) = seller(&dir, &chain);

    let address = node.buyer_wallet().fresh_address().unwrap();
    chain.send_to_wallet(&address, 200_000, false);
    node.watch_once().unwrap();
    let balance = node.buyer_wallet().wallet.balance();
    assert_eq!(balance.untrusted_pending.to_sat(), 200_000);

    node.publish_admission().unwrap();
    assert_eq!(chain.broadcasts().len(), 0, "the node does not spend the wallet on the directory fee");
    assert_eq!(fee_route(&node)["state"], "unpaid");
}

#[test]
fn the_fee_route_is_unavailable_on_mainnet() {
    let dir = TempDir::new();
    let chain = MockChain::new();
    let node = harness::open_node(&dir.0, NetworkMode::Mainnet, &chain, 1, harness::unreachable_escrow());
    let route = fee_route(&node);
    assert_eq!(route["available"], false);
    assert_eq!(route["reason"], "This store is discoverable for free.");
}

#[test]
fn the_fee_route_names_the_next_terms_and_a_refused_head() {
    let dir = TempDir::new();
    let chain = MockChain::new();
    let node = harness::open_node(&dir.0, NetworkMode::Testnet4, &chain, 1, harness::unreachable_escrow());
    node.set_role(Role::Seller).unwrap();
    let secret = secret_from_label("store-fee-address-head");
    let standard = DirectoryTerms::standard(xonly(&secret));
    let start = chain.tip() + NOTICE_BLOCKS;
    let raised = TermsEntry { start_height: start, announced_height: chain.tip(), terms: DirectoryTerms { fee_sats: 30_000, ..standard } };
    let schedule = TermsSchedule::new(vec![TermsEntry::genesis(standard), raised]).unwrap();
    let head = SeedDocument::sign(5, vec![], schedule, None, &secret).unwrap();
    node.seed_replica.lock().unwrap().accept_document(&head.encode().unwrap(), &xonly(&secret)).unwrap();

    node.publish_admission().unwrap();
    assert_eq!(fee_route(&node)["state"], "unpaid");
    let route = fee_route(&node);
    assert_eq!((route["sats"].as_u64(), route["tipHeight"].as_u64()), (Some(FEE_SATS), Some(u64::from(chain.tip()))));
    let upcoming = route["upcoming"].as_array().unwrap();
    assert_eq!(upcoming.len(), 1);
    assert_eq!(upcoming[0]["startHeight"], start);
    assert_eq!(upcoming[0]["announcedHeight"], chain.tip());
    assert_eq!(upcoming[0]["sats"], 30_000);
    assert_eq!(upcoming[0]["epochBlocks"], EPOCH_BLOCKS);
    assert_eq!((upcoming[0]["address"].clone(), upcoming[0]["addressChanges"].clone()), (route["address"].clone(), false.into()));
    assert!(route["headRefused"].is_null());

    let edited = TermsSchedule::new(vec![TermsEntry::genesis(DirectoryTerms { fee_sats: 40_000, ..standard }), raised]).unwrap();
    let rewrite = SeedDocument::sign(6, vec![], edited, None, &secret).unwrap();
    assert!(node.seed_replica.lock().unwrap().accept_document(&rewrite.encode().unwrap(), &xonly(&secret)).is_err());
    let route = fee_route(&node);
    assert_eq!(route["headRefused"]["sequence"], 6);
    assert!(route["headRefused"]["reason"].as_str().is_some_and(|reason| !reason.is_empty()));
    assert_eq!(route["sats"], FEE_SATS, "the held head still sets the fee");

    *chain.0.tip.lock().unwrap() = start;
    node.publish_admission().unwrap();
    let route = fee_route(&node);
    assert_eq!(route["sats"], 30_000);
    assert!(route["upcoming"].as_array().unwrap().is_empty());
}
