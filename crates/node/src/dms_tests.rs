//! Direct messages outside an order: sealed mail, storage, and conversation list.

use serde_json::json;
use tormail::{seal_message, DropId, ReplyKeypair, SenderKey};

use crate::escrow_mail::hex;
use crate::harness::{request, MockChain};
use crate::http::dispatch;
use crate::multinode_seller_tests::Pair;
use crate::seller_store_tests::open_store;

fn post_mail(node: &crate::Node, bytes: &[u8]) -> String {
    let mut raw = format!(
        "POST /mail HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        bytes.len()
    )
    .into_bytes();
    raw.extend_from_slice(bytes);
    let response = String::from_utf8(dispatch(node, &raw)).unwrap();
    response.lines().next().unwrap().to_string()
}

fn mail_key(node: &crate::Node) -> tormail::StoreKey {
    let catalog = node.catalog();
    let store = catalog.stores.iter().find(|store| store.id == node.own_store).unwrap();
    crate::stores::mailbox_key(store).unwrap()
}

#[test]
fn dm_mail_opens_a_thread_on_the_store() {
    let pair = Pair::new();
    let seller = &pair.seller.node;
    let peer = pair.buyer.node.own_store.to_hex();
    let sender = SenderKey::generate();
    let reply = ReplyKeypair::generate();
    let drop = DropId::generate();
    let message_id = "b".repeat(32);
    let body = json!({
        "v": 1,
        "kind": "dm",
        "id": message_id,
        "text": "Do you ship to Oregon?",
        "store": peer,
        "name": "Test Buyer",
        "replyUrl": "http://127.0.0.1:9",
        "replyKey": hex(reply.public_key().as_bytes()),
        "drop": hex(&drop.0),
    });
    let letter = seal_message(&serde_json::to_vec(&body).unwrap(), &mail_key(seller), &sender)
        .unwrap()
        .to_bytes();
    let status = post_mail(seller, &letter);
    assert!(status.contains("200"), "{status}");

    let (status, threads) = request(seller, "GET", "/dms", "");
    assert!(status.contains("200"), "{status} {threads}");
    let list = threads["threads"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["peer"], peer);
    assert_eq!(list[0]["asRecipient"], true);
    assert_eq!(list[0]["messages"][0]["text"], "Do you ship to Oregon?");
    assert_eq!(list[0]["messages"][0]["from"], "them");
    let thread_id = list[0]["id"].as_str().unwrap().to_string();

    let (status, replied) = request(seller, "POST", &format!("/dms/{thread_id}/message"), r#"{"text":"Yes, we do."}"#);
    assert!(status.contains("200"), "{status} {replied}");
    assert_eq!(replied["messages"].as_array().unwrap().len(), 2);
    assert_eq!(replied["messages"][1]["from"], "me");
    assert_eq!(replied["messages"][1]["text"], "Yes, we do.");

    // Redelivery of the same letter is one message.
    let again = post_mail(seller, &letter);
    assert!(again.contains("200"), "{again}");
    assert_eq!(
        request(seller, "GET", &format!("/dms/{thread_id}"), "").1["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let (status, _) = request(seller, "POST", &format!("/dms/{thread_id}/message"), r#"{"text":"  "}"#);
    assert!(status.contains("400"), "{status}");
}

#[test]
fn buyer_and_seller_message_each_other_outside_an_order() {
    let pair = Pair::new();
    let seller_key = pair.seller.node.own_store.to_hex();
    let (status, started) = request(
        &pair.buyer.node,
        "POST",
        "/dms",
        &json!({ "peer": seller_key, "text": "Hi — still making mugs?" }).to_string(),
    );
    assert!(status.contains("200"), "{status} {started}");
    assert_eq!(started["messages"][0]["from"], "me");
    assert_eq!(started["messages"][0]["text"], "Hi — still making mugs?");
    let buyer_thread = started["id"].as_str().unwrap().to_string();

    pair.deliver();

    let (status, seller_threads) = request(&pair.seller.node, "GET", "/dms", "");
    assert!(status.contains("200"), "{status} {seller_threads}");
    let list = seller_threads["threads"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{seller_threads}");
    assert_eq!(list[0]["asRecipient"], true);
    assert_eq!(list[0]["messages"][0]["text"], "Hi — still making mugs?");
    assert_eq!(list[0]["messages"][0]["from"], "them");
    let seller_thread = list[0]["id"].as_str().unwrap().to_string();
    assert_eq!(seller_thread, buyer_thread);

    let (status, replied) = request(
        &pair.seller.node,
        "POST",
        &format!("/dms/{seller_thread}/message"),
        &json!({ "text": "Yes — fresh kiln run this week." }).to_string(),
    );
    assert!(status.contains("200"), "{status} {replied}");
    pair.deliver();

    let (status, buyer_view) = request(&pair.buyer.node, "GET", &format!("/dms/{buyer_thread}"), "");
    assert!(status.contains("200"), "{status} {buyer_view}");
    let messages = buyer_view["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "{buyer_view}");
    assert_eq!(messages[1]["from"], "them");
    assert_eq!(messages[1]["text"], "Yes — fresh kiln run this week.");

    let (status, conversations) = request(&pair.buyer.node, "GET", "/conversations", "");
    assert!(status.contains("200"), "{status} {conversations}");
    let items = conversations["conversations"].as_array().unwrap();
    assert!(
        items.iter().any(|row| row["kind"] == "dm" && row["threadId"] == buyer_thread),
        "{conversations}"
    );
}

#[test]
fn conversations_include_order_chat_threads() {
    let pair = Pair::new();
    let placed = pair.checkout(1);
    let id = placed["orderId"].as_str().unwrap().to_string();
    pair.deliver();
    let sale_id = pair.sales()[0]["id"].as_str().unwrap().to_string();

    let (status, _) = request(
        &pair.buyer.node,
        "POST",
        &format!("/orders/{id}/message"),
        &json!({ "text": "Leave it by the door." }).to_string(),
    );
    assert!(status.contains("200"), "{status}");
    pair.deliver();

    let (status, buyer_list) = request(&pair.buyer.node, "GET", "/conversations", "");
    assert!(status.contains("200"), "{status} {buyer_list}");
    let buyer_items = buyer_list["conversations"].as_array().unwrap();
    assert!(
        buyer_items.iter().any(|row| row["kind"] == "order" && row["orderId"] == id && row["lastMessage"] == "Leave it by the door."),
        "{buyer_list}"
    );

    let (status, seller_list) = request(&pair.seller.node, "GET", "/conversations", "");
    assert!(status.contains("200"), "{status} {seller_list}");
    let seller_items = seller_list["conversations"].as_array().unwrap();
    assert!(
        seller_items.iter().any(|row| row["kind"] == "sale" && row["saleId"] == sale_id),
        "{seller_list}"
    );
}

#[test]
fn starting_a_dm_with_an_unknown_store_is_refused() {
    let chain = MockChain::new();
    let seller = crate::harness::Peer::spawn_with(&chain, 1, |url| crate::EscrowConfig {
        mailbox_url: Some(url),
        ..crate::EscrowConfig::default()
    });
    let _ = open_store(&seller.node);
    let fake = "11".repeat(32);
    let (status, body) = request(&seller.node, "POST", "/dms", &json!({ "peer": fake, "text": "hello" }).to_string());
    assert!(status.contains("400"), "{status} {body}");
}
