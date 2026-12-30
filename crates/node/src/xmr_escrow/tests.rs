//! Three-node integration tests for Monero 2-of-3 FROSTLASS escrow.

use std::sync::Arc;

use openbazaar_xmr::mock::MockChain;
use openbazaar_xmr::{MoneroAddress, XmrChain, XmrNetwork};
use serde_json::{json, Value};

use crate::harness::{hash_of, open_node, order, request, ship_to, Market, TempDir};
use crate::instructions::ESCROW_MAINNET_REFUSAL;
use crate::network::NetworkMode;
use crate::xmr_escrow::fast_test_policy;
use crate::{EscrowConfig, Node, AWAITING_FUNDING, FUNDED, SETTLED};

const SELLER: &str = "Marlow Goods";
const TITLE: &str = "Paperback novel";

fn setup_xmr_market() -> (Market, Arc<MockChain>) {
    let market = Market::new();
    let xmr = Arc::new(MockChain::new(XmrNetwork::Stagenet));
    // Mine initial blocks so decoy ring selection has enough outputs.
    xmr.mine(30);
    let policy = fast_test_policy();
    for node in [&market.buyer.node, &market.vendor.node, &market.moderator.node] {
        node.set_xmr_escrow_policy(policy);
        node.set_xmr_chain(xmr.clone()).unwrap();
        let _ = node.set_fixed_rates(90_000, 40, Some(270));
        node.xmr_sync_once().unwrap();
    }
    // Enable Monero on Marlow Goods on both buyer and vendor nodes.
    for node in [&market.buyer.node, &market.vendor.node] {
        let (s, v) = request(node, "PUT", "/xmr/stores", &json!({"seller": SELLER, "accept": true}).to_string());
        assert!(s.contains("200"), "{s} {v}");
    }
    (market, xmr)
}

fn drain(market: &Market) {
    for _ in 0..8 {
        let mut moved = 0;
        for node in [&market.buyer.node, &market.vendor.node, &market.moderator.node] {
            moved += node.flush_escrow_outbox(true);
            moved += node.process_escrow_mail();
        }
        if moved == 0 {
            break;
        }
    }
}

fn place_xmr_escrow(node: &Node, moderator: Option<&str>) -> (String, Value) {
    let mut pkg = json!({
        "settlement": "escrow",
        "rail": "xmr",
        "lines": [{ "listingHash": hash_of(node, TITLE, SELLER), "quantity": 1 }],
    });
    if let Some(m) = moderator {
        pkg["moderator"] = json!(m);
    }
    request(node, "POST", "/checkout", &json!({ "shipTo": ship_to(), "packages": [pkg] }).to_string())
}

fn publish_mod(market: &Market) -> String {
    let body = json!({ "name": "Stagenet Mod", "description": "Tests XMR escrow", "feeSats": 1500, "languages": ["en"] });
    let (s, v) = request(&market.moderator.node, "PUT", "/moderator/profile", &body.to_string());
    assert!(s.contains("200"), "{s} {v}");
    assert_eq!(v["xmrEscrow"]["supported"], true, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    for node in [&market.vendor.node, &market.buyer.node] {
        let (s, v) = request(node, "POST", "/moderators", &json!({ "address": market.moderator.url }).to_string());
        assert!(s.contains("200"), "{s} {v}");
    }
    id
}

fn fund_escrow(xmr: &MockChain, order_val: &Value) {
    let addr_str = order_val["escrow"]["address"].as_str().expect("escrow address");
    let addr = MoneroAddress::from_str(XmrNetwork::Stagenet.address_network(), addr_str).unwrap();
    let amount: u64 = order_val["escrow"]["fundingPiconero"].as_str().unwrap().parse().unwrap();
    xmr.mine_to(&addr, amount);
    xmr.mine(10);
}

#[test]
fn mainnet_refuses_monero_escrow() {
    let dir = TempDir::new();
    let btc = Arc::new(crate::harness::MockChain::new());
    let node = open_node(&dir.0, NetworkMode::Mainnet, &btc, 1, EscrowConfig::default());
    let xmr = Arc::new(MockChain::new(XmrNetwork::Mainnet));
    node.set_xmr_chain(xmr).unwrap();
    let _ = node.set_fixed_rates(90_000, 40, Some(270));
    let (s, v) = place_xmr_escrow(&node, None);
    assert!(s.contains("400"), "{s} {v}");
    assert_eq!(v["error"], ESCROW_MAINNET_REFUSAL);
}

#[test]
fn three_node_monero_escrow_cooperative_release_without_moderator() {
    let (market, xmr) = setup_xmr_market();
    let (s, checkout) = place_xmr_escrow(&market.buyer.node, None);
    assert!(s.contains("200"), "{s} {checkout}");
    let order_id = checkout["orders"][0]["orderId"].as_str().unwrap().to_string();

    drain(&market);

    let o = order(&market.buyer.node, &order_id);
    assert_eq!(o["status"], AWAITING_FUNDING, "{o}");
    assert_eq!(o["escrow"]["rail"], "xmr");
    let escrow_addr = o["escrow"]["address"].as_str().unwrap().to_string();
    let escrow_id = o["escrow"]["id"].as_str().unwrap().to_string();

    // Vendor derived the exact same shared Monero escrow address.
    let (_, sales) = request(&market.vendor.node, "GET", "/escrow/sales", "");
    let sale = sales["sales"].as_array().unwrap().iter().find(|s| s["id"] == escrow_id).unwrap();
    assert_eq!(sale["address"], escrow_addr);
    assert_eq!(sale["status"], AWAITING_FUNDING);

    // Fund on MockChain + 10 confirmations.
    fund_escrow(&xmr, &o);
    market.buyer.node.poll_xmr_escrows();
    market.vendor.node.poll_xmr_escrows();

    let o = order(&market.buyer.node, &order_id);
    assert_eq!(o["status"], FUNDED, "{o}");

    // Buyer cooperatively releases funds to seller via 2-round FROSTLASS.
    let (s, rel) = request(&market.buyer.node, "POST", &format!("/orders/{order_id}/release"), "{}");
    assert!(s.contains("200"), "{s} {rel}");
    drain(&market);

    let o = order(&market.buyer.node, &order_id);
    assert_eq!(o["status"], SETTLED, "{o}");
    assert_eq!(o["escrow"]["stage"], "released");
    assert!(o["escrow"]["releaseTxid"].as_str().unwrap().len() == 64);

    let (_, sales) = request(&market.vendor.node, "GET", "/escrow/sales", "");
    let sale = sales["sales"].as_array().unwrap().iter().find(|s| s["id"] == escrow_id).unwrap();
    assert_eq!(sale["status"], SETTLED, "{sale}");
    assert_eq!(sale["releaseTxid"], o["escrow"]["releaseTxid"]);

    // Moderator was never contacted.
    let (_, disputes) = request(&market.moderator.node, "GET", "/moderator/disputes", "");
    assert!(disputes["disputes"].as_array().unwrap().is_empty());
}

#[test]
fn three_node_monero_escrow_buyer_wins_dispute_across_moderator_restart() {
    let (mut market, xmr) = setup_xmr_market();
    let mod_id = publish_mod(&market);

    let (s, checkout) = place_xmr_escrow(&market.buyer.node, Some(&mod_id));
    assert!(s.contains("200"), "{s} {checkout}");
    let order_id = checkout["orders"][0]["orderId"].as_str().unwrap().to_string();
    drain(&market);

    let o = order(&market.buyer.node, &order_id);
    assert_eq!(o["status"], AWAITING_FUNDING, "{o}");
    let escrow_id = o["escrow"]["id"].as_str().unwrap().to_string();
    let funding_deadline = o["escrow"]["fundingDeadlineHeight"].as_u64().unwrap();

    fund_escrow(&xmr, &o);
    // Advance past funding_deadline_height so moderator accepts the dispute.
    let tip = xmr.tip().unwrap();
    if tip <= funding_deadline {
        xmr.mine(funding_deadline - tip + 2);
    }
    market.buyer.node.poll_xmr_escrows();

    let (s, disp) = request(&market.buyer.node, "POST", &format!("/orders/{order_id}/dispute"), &json!({"reason": "Item never arrived"}).to_string());
    assert!(s.contains("200"), "{s} {disp}");
    drain(&market);

    // Moderator verifies letter and shows XMR case on desk.
    let (_, disputes) = request(&market.moderator.node, "GET", "/moderator/disputes", "");
    let case = disputes["disputes"].as_array().unwrap().iter().find(|d| d["id"] == escrow_id).expect("xmr dispute on desk");
    assert_eq!(case["rail"], "xmr");
    assert_eq!(case["reason"], "Item never arrived");
    assert_eq!(case["ruled"], false);

    // Restart moderator node to prove durable snapshot persistence.
    let btc_chain = market.chain.clone();
    market.moderator.restart(&btc_chain, true);
    market.moderator.node.set_xmr_escrow_policy(fast_test_policy());
    market.moderator.node.set_xmr_chain(xmr.clone()).unwrap();

    // Moderator rules for buyer.
    let (s, ruled) = request(&market.moderator.node, "POST", &format!("/moderator/disputes/{escrow_id}/rule"), &json!({"favor": "buyer"}).to_string());
    assert!(s.contains("200"), "{s} {ruled}");
    assert_eq!(ruled["winner"], "buyer");

    // Second conflicting ruling is refused.
    let (s2, _) = request(&market.moderator.node, "POST", &format!("/moderator/disputes/{escrow_id}/rule"), &json!({"favor": "vendor"}).to_string());
    assert!(s2.contains("409"), "expected 409 conflict on double ruling, got {s2}");

    // Ruling + 2-round FROSTLASS co-signing with moderator completes buyer refund!
    drain(&market);
    let o = order(&market.buyer.node, &order_id);
    assert_eq!(o["status"], SETTLED, "{o}");
    assert_eq!(o["escrow"]["stage"], "refunded");
    assert_eq!(o["escrow"]["winner"], "buyer");
    assert!(o["escrow"]["settlementTxid"].as_str().unwrap().len() == 64);
}

#[test]
fn three_node_monero_escrow_vendor_wins_dispute() {
    let (market, xmr) = setup_xmr_market();
    let mod_id = publish_mod(&market);

    let (s, checkout) = place_xmr_escrow(&market.buyer.node, Some(&mod_id));
    assert!(s.contains("200"), "{s} {checkout}");
    let order_id = checkout["orders"][0]["orderId"].as_str().unwrap().to_string();
    drain(&market);

    let o = order(&market.buyer.node, &order_id);
    let escrow_id = o["escrow"]["id"].as_str().unwrap().to_string();
    let funding_deadline = o["escrow"]["fundingDeadlineHeight"].as_u64().unwrap();

    fund_escrow(&xmr, &o);
    let tip = xmr.tip().unwrap();
    if tip <= funding_deadline {
        xmr.mine(funding_deadline - tip + 2);
    }
    market.vendor.node.poll_xmr_escrows();

    let (s, disp) = request(&market.vendor.node, "POST", &format!("/escrow/sales/{escrow_id}/dispute"), &json!({"reason": "Delivered with tracking, buyer unresponsive"}).to_string());
    assert!(s.contains("200"), "{s} {disp}");
    drain(&market);

    let (s, ruled) = request(&market.moderator.node, "POST", &format!("/moderator/disputes/{escrow_id}/rule"), &json!({"favor": "vendor"}).to_string());
    assert!(s.contains("200"), "{s} {ruled}");
    drain(&market);

    let (_, sales) = request(&market.vendor.node, "GET", "/escrow/sales", "");
    let sale = sales["sales"].as_array().unwrap().iter().find(|s| s["id"] == escrow_id).unwrap();
    assert_eq!(sale["status"], SETTLED, "{sale}");
    assert_eq!(sale["winner"], "vendor");
    assert!(sale["settlementTxid"].as_str().unwrap().len() == 64);
}