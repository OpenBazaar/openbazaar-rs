//! Delta sync, batches, and the LAN channel.

use serde_json::{json, Map, Value};
use x25519_dalek::StaticSecret;

use super::super::auth::ReplayGuard;
use super::super::lan;
use super::super::protocol::{lan_open_response, lan_response_nonce, lan_seal_request};
use super::super::sync::{diff, etag};
use super::*;
use crate::harness::{hash_of, TempDir};

/// A device's replica: what it applies from each sync answer.
#[derive(Default)]
struct Replica {
    collections: Map<String, Value>,
    items: Map<String, Value>,
}

impl Replica {
    fn have(&self) -> Value {
        let mut have = Map::new();
        for (name, collection) in &self.collections {
            let items: Map<String, Value> = self
                .items
                .get(name)
                .and_then(Value::as_object)
                .map(|items| {
                    items
                        .iter()
                        .map(|(id, item)| (id.clone(), item["etag"].clone()))
                        .collect()
                })
                .unwrap_or_default();
            have.insert(
                name.clone(),
                json!({ "doc": collection["etag"], "items": items }),
            );
        }
        json!({ "have": have })
    }

    fn apply(&mut self, answer: &Value) {
        for (name, change) in answer["collections"].as_object().unwrap() {
            if change.get("error").is_some() {
                continue;
            }
            let items = self
                .items
                .entry(name.clone())
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .unwrap();
            for id in change["remove"].as_array().into_iter().flatten() {
                items.remove(id.as_str().unwrap());
            }
            for item in change["upsert"].as_array().into_iter().flatten() {
                items.insert(item["id"].as_str().unwrap().to_string(), item.clone());
            }
            if !change["doc"].is_null() {
                self.collections.insert(name.clone(), change["doc"].clone());
            }
        }
    }

    fn listing_hashes(&self) -> Vec<String> {
        let mut hashes: Vec<String> = self.items["catalog"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        hashes.sort();
        hashes
    }
}

fn changes(answer: &Value, name: &str) -> (usize, usize, bool) {
    let change = &answer["collections"][name];
    (
        change["upsert"].as_array().map_or(0, Vec::len),
        change["remove"].as_array().map_or(0, Vec::len),
        !change["doc"].is_null(),
    )
}

#[test]
fn diff_sends_only_what_changed() {
    let value =
        json!({ "total": 2, "listings": [{ "hash": "a", "n": 1 }, { "hash": "b", "n": 2 }] });
    let full = diff(value.clone(), Some(("listings", "hash")), &Value::Null);
    assert_eq!(full["upsert"].as_array().unwrap().len(), 2);
    assert_eq!(
        full["doc"]["value"],
        json!({ "total": 2 }),
        "the document travels without its items"
    );
    let have = json!({ "doc": full["doc"]["etag"], "items": { "a": etag(&json!({ "hash": "a", "n": 1 })), "b": "stale", "gone": "x" } });
    let delta = diff(value, Some(("listings", "hash")), &have);
    assert!(delta["doc"].is_null());
    assert_eq!(
        delta["upsert"],
        json!([{ "id": "b", "etag": etag(&json!({ "hash": "b", "n": 2 })), "value": { "hash": "b", "n": 2 } }])
    );
    assert_eq!(delta["remove"], json!(["gone"]));
    let doc = diff(
        json!({ "locked": true }),
        None,
        &json!({ "doc": etag(&json!({ "locked": true })) }),
    );
    assert_eq!(doc, json!({ "doc": null }));
}

#[test]
fn a_replica_follows_the_node_with_small_deltas() {
    let (_dir, node) = home();
    let phone = first_device(&node);
    let mut replica = Replica::default();
    let (status_line, first) =
        phone.call(&node, "POST", "/remote/sync", &replica.have().to_string());
    assert!(status_line.contains("200"), "{status_line} {first}");
    assert!(changes(&first, "catalog").0 > 1, "the first sync is whole");
    assert_eq!(first["node"]["nodeId"], node.remote.node_id());
    assert!(first["node"]["version"].is_object());
    replica.apply(&first);

    let (_, quiet) = phone.call(&node, "POST", "/remote/sync", &replica.have().to_string());
    for name in ["catalog", "orders", "stores", "lock", "network"] {
        assert_eq!(
            changes(&quiet, name),
            (0, 0, false),
            "{name} did not change: {}",
            quiet["collections"][name]
        );
    }

    let hash = hash_of(&node, "Paperback novel", "Marlow Goods");
    let label = json!({ "target": hash, "rating": "sensitive", "tags": [] }).to_string();
    let (status_line, labeled) = phone.call(&node, "POST", "/content-labels", &label);
    assert!(status_line.contains("200"), "{status_line} {labeled}");
    let (_, delta) = phone.call(&node, "POST", "/remote/sync", &replica.have().to_string());
    let catalog = &delta["collections"]["catalog"];
    assert_eq!(catalog["remove"], json!([hash]), "the old listing goes");
    assert_eq!(
        catalog["upsert"].as_array().unwrap().len(),
        1,
        "one new listing comes: {catalog}"
    );
    assert_eq!(catalog["upsert"][0]["id"], labeled["hash"]);
    replica.apply(&delta);

    let (_, truth) = phone.call(
        &node,
        "POST",
        "/remote/sync",
        &json!({ "have": {} }).to_string(),
    );
    let mut fresh = Replica::default();
    fresh.apply(&truth);
    assert_eq!(
        replica.listing_hashes(),
        fresh.listing_hashes(),
        "the patched replica equals a fresh one"
    );
    assert_eq!(replica.collections, fresh.collections);
}

#[test]
fn a_batch_runs_in_order_once() {
    let (_dir, node) = home();
    let phone = first_device(&node);
    let hash = hash_of(&node, "Paperback novel", "Marlow Goods");
    let id = encode_hex(&random_bytes::<16>());
    let batch = json!({ "id": id, "requests": [
        { "method": "POST", "path": "/content-labels", "body": { "target": hash, "rating": "sensitive", "tags": [] } },
        { "method": "GET", "path": "/version" },
        { "method": "POST", "path": "/remote/batch", "body": {} },
    ] });
    let (status_line, first) = phone.call(&node, "POST", "/remote/batch", &batch.to_string());
    assert!(status_line.contains("200"), "{status_line} {first}");
    assert_eq!(first["results"][0]["status"], 200, "{first}");
    assert_eq!(first["results"][1]["status"], 200);
    assert_eq!(first["results"][2]["status"], 400, "no batches in batches");
    let relabeled = hash_of(&node, "Paperback novel", "Marlow Goods");
    assert_ne!(relabeled, hash);

    let (_, again) = phone.call(&node, "POST", "/remote/batch", &batch.to_string());
    assert_eq!(again, first, "a resent batch gets the stored answer");
    assert_eq!(
        hash_of(&node, "Paperback novel", "Marlow Goods"),
        relabeled,
        "and does not run twice"
    );

    let too_many = json!({ "id": encode_hex(&random_bytes::<16>()), "requests": vec![json!({ "method": "GET", "path": "/version" }); 17] });
    assert!(phone
        .call(&node, "POST", "/remote/batch", &too_many.to_string())
        .0
        .contains("400"));
    assert!(phone
        .call(
            &node,
            "POST",
            "/remote/batch",
            r#"{"id":"short","requests":[]}"#
        )
        .0
        .contains("400"));
}

fn lan_post(node: &Node, body: &[u8]) -> Vec<u8> {
    let mut raw = format!("POST /lan HTTP/1.1\r\nHost: 192.168.1.20:8790\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    raw.extend_from_slice(body);
    lan::respond(node, &raw, MAIN_PORT)
}

fn body_of(response: &[u8]) -> &[u8] {
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap();
    &response[split + 4..]
}

#[test]
fn the_lan_channel_carries_signed_requests_sealed_to_the_node_key() {
    let (_dir, node) = home();
    let phone = first_device(&node);
    let node_key = node.remote.devices().node_public;
    let inner = phone.raw("GET", "/remote/devices", "", now_secs());
    let (body, response_key) = lan_seal_request(
        &node_key,
        &StaticSecret::from(random_bytes::<32>()),
        inner.as_bytes(),
    );
    let outer = lan_post(&node, &body);
    assert!(outer.starts_with(b"HTTP/1.1 200"));
    let answer = lan_open_response(&response_key, body_of(&outer)).expect("sealed by the node key");
    let (status_line, list) = split(answer);
    assert!(status_line.contains("200"), "{status_line}");
    assert_eq!(list["devices"][0]["lastVia"], "lan");

    assert!(
        lan_post(&node, &body).starts_with(b"HTTP/1.1 200"),
        "a replayed envelope opens…"
    );
    let replayed = lan_open_response(&response_key, body_of(&lan_post(&node, &body))).unwrap();
    assert_eq!(
        split(replayed).1["code"],
        "replay",
        "…but the signed request inside is refused"
    );

    let (wrong, _) = lan_seal_request(
        &[0x42; 32],
        &StaticSecret::from(random_bytes::<32>()),
        inner.as_bytes(),
    );
    assert!(
        lan_post(&node, &wrong).starts_with(b"HTTP/1.1 400"),
        "sealed to another key"
    );
    let mut tampered = body.clone();
    tampered[40] ^= 1;
    assert!(lan_post(&node, &tampered).starts_with(b"HTTP/1.1 400"));

    let unsigned_inner = unsigned("GET", "/catalog", "", "");
    let (body, key) = lan_seal_request(
        &node_key,
        &StaticSecret::from(random_bytes::<32>()),
        unsigned_inner.as_bytes(),
    );
    let answer = lan_open_response(&key, body_of(&lan_post(&node, &body))).unwrap();
    assert!(
        split(answer).0.contains("401"),
        "the LAN adds speed, not trust"
    );
}

/// XOR a captured answer with a later answer and a known plaintext, the way a
/// reused zero nonce would reveal the first response.
fn recovered_prefix(captured: &[u8], later: &[u8], known: &[u8]) -> Vec<u8> {
    captured
        .iter()
        .zip(later)
        .zip(known)
        .map(|((&first, &second), &plain)| first ^ second ^ plain)
        .collect()
}

fn seal_to(node: &Node, phone: &Device, path: &str) -> (Vec<u8>, [u8; 32]) {
    let inner = phone.raw("GET", path, "", now_secs());
    let (body, key) = lan_seal_request(
        &node.remote.devices().node_public,
        &StaticSecret::from(random_bytes::<32>()),
        inner.as_bytes(),
    );
    (body, key)
}

#[test]
fn a_captured_lan_envelope_cannot_reveal_an_earlier_answer() {
    let (dir, mut node) = home();
    let phone = first_device(&node);
    let (body, key) = seal_to(&node, &phone, "/remote/devices");
    let first = body_of(&lan_post(&node, &body)).to_vec();
    let success = lan_open_response(&key, &first).unwrap();
    assert!(
        success.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&success)
    );
    let device_id = phone.id();
    assert!(String::from_utf8_lossy(&success).contains(&device_id));

    let replay = body_of(&lan_post(&node, &body)).to_vec();
    let rejected = lan_open_response(&key, &replay).unwrap();
    let rejected_text = String::from_utf8_lossy(&rejected);
    assert!(rejected_text.contains("replay"), "{rejected_text}");
    let first_nonce = lan_response_nonce(&first).unwrap();
    let replay_nonce = lan_response_nonce(&replay).unwrap();
    assert_ne!(first_nonce, replay_nonce);
    assert_ne!(
        first_nonce[16..],
        replay_nonce[16..],
        "the stored counter must move"
    );
    let stolen = recovered_prefix(&first, &replay, &rejected);
    assert_ne!(&success[..stolen.len()], stolen.as_slice());
    assert!(!String::from_utf8_lossy(&stolen).contains(&device_id));

    node.remote.replay = ReplayGuard::new(now_secs() + 1200);
    let aged = body_of(&lan_post(&node, &body)).to_vec();
    let clock = String::from_utf8(lan_open_response(&key, &aged).unwrap()).unwrap();
    assert!(clock.contains("clock"), "{clock}");
    let clock_nonce = lan_response_nonce(&aged).unwrap();
    assert_ne!(clock_nonce, first_nonce);
    assert_ne!(clock_nonce, replay_nonce);
    let stolen = recovered_prefix(&first, &aged, clock.as_bytes());
    assert!(!String::from_utf8_lossy(&stolen).contains(&device_id));

    node.remote.replay = ReplayGuard::new(0);
    node.remote.revoke(&device_id).unwrap();
    let (revoked_body, revoked_key) = seal_to(&node, &phone, "/remote/devices");
    let revoked = body_of(&lan_post(&node, &revoked_body)).to_vec();
    let removed = String::from_utf8(lan_open_response(&revoked_key, &revoked).unwrap()).unwrap();
    assert!(removed.contains("unknown_device"), "{removed}");
    assert_ne!(lan_response_nonce(&revoked).unwrap(), clock_nonce);

    let counter = dir.0.join("lan-response-counter");
    let before = u64::from_le_bytes(std::fs::read(&counter).unwrap().try_into().unwrap());
    assert!(
        before >= 4,
        "success, replay, clock, and revoke each took a nonce"
    );
    drop(node);
    let node = open_home(&dir);
    let phone = first_device(&node);
    let (again_body, again_key) = seal_to(&node, &phone, "/remote/devices");
    let restarted = body_of(&lan_post(&node, &again_body)).to_vec();
    assert!(lan_open_response(&again_key, &restarted)
        .unwrap()
        .starts_with(b"HTTP/1.1 200"));
    let after = u64::from_le_bytes(std::fs::read(&counter).unwrap().try_into().unwrap());
    assert!(after > before);
    let restarted_nonce = lan_response_nonce(&restarted).unwrap();
    assert_eq!(
        u64::from_le_bytes(restarted_nonce[16..].try_into().unwrap()),
        after
    );
    assert_ne!(restarted_nonce, first_nonce);

    assert!(lan_open_response(&key, &[]).is_none());
    assert!(lan_open_response(&key, &[2]).is_none());
    assert!(lan_open_response(&key, &[1; 40]).is_none());
    let mut zeros = vec![2];
    zeros.extend_from_slice(&[0; 24]);
    zeros.extend_from_slice(&first[25..]);
    assert!(
        lan_open_response(&key, &zeros).is_none(),
        "an all-zero nonce is not a version-2 envelope"
    );
    assert!(
        lan_open_response(&key, &first[25..]).is_none(),
        "the previous raw ciphertext is not decrypted"
    );
}

fn lan_get(node: &Node) -> String {
    String::from_utf8(lan::respond(
        node,
        b"GET / HTTP/1.1\r\nHost: openbazaar.local:8790\r\n\r\n",
        MAIN_PORT,
    ))
    .unwrap()
}

fn response_head(response: &str) -> &str {
    response
        .split_once("\r\n\r\n")
        .map(|(head, _)| head)
        .unwrap_or(response)
}

fn csp_headers(response: &str) -> Vec<&str> {
    response_head(response)
        .lines()
        .filter(|line| {
            line.to_ascii_lowercase()
                .starts_with("content-security-policy:")
        })
        .collect()
}

#[test]
fn the_setup_page_sends_one_csp_that_allows_its_styles() {
    let (_dir, node) = home();
    let page = lan_get(&node);
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    let policies = csp_headers(&page);
    assert_eq!(
        policies.len(),
        1,
        "duplicate CSP headers make browsers enforce the stricter one: {policies:?}"
    );
    let policy = policies[0].to_ascii_lowercase();
    assert!(
        policy.contains("default-src 'none'"),
        "scripts stay blocked: {policy}"
    );
    assert!(
        policy.contains("style-src")
            && (policy.contains("'unsafe-inline'") || policy.contains("'sha256-")),
        "inline setup styles must be allowed by the only CSP: {policy}"
    );
    assert!(page.contains("<style"), "{page}");
    assert!(
        page.contains("background: #f8fafc") || page.contains("background:#f8fafc"),
        "{page}"
    );
}

#[test]
fn a_paired_node_serves_a_status_page_on_the_lan_port_after_restart() {
    let dir = TempDir::new();
    let node = open_home(&dir);
    let _phone = first_device(&node);
    let token = node.pairing_token().to_string();
    let page_before = lan_get(&node);
    assert!(page_before.starts_with("HTTP/1.1 200"), "{page_before}");
    assert!(
        page_before.contains("Your home node is running")
            || page_before.contains("Phone was approved"),
        "{page_before}"
    );
    drop(node);

    let node = open_home(&dir);
    let page = lan_get(&node);
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert!(page.contains("Your home node is running"), "{page}");
    assert!(
        page.contains("Open the OpenBazaar app") || page.contains("desktop or mobile app"),
        "{page}"
    );
    assert!(page.contains("<style"), "{page}");
    let policies = csp_headers(&page);
    assert_eq!(policies.len(), 1, "{policies:?}");
    assert!(
        policies[0].to_ascii_lowercase().contains("style-src"),
        "{}",
        policies[0]
    );
    assert!(!page.contains(&token), "pairing token leaked");
    assert!(!page.contains("pairing.token"), "{page}");
    assert!(
        !page.contains("class=words"),
        "pairing words shown after pairing"
    );
    assert!(!page.contains("action=/setup/decide"), "{page}");
    assert!(!page.contains("vault"), "{page}");
    assert!(!page.contains("passphrase"), "{page}");
}

#[test]
fn the_setup_page_shows_a_code_on_first_run_only() {
    let (_dir, node) = home();
    let page = lan_get(&node);
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");
    assert_eq!(csp_headers(&page).len(), 1, "{}", page);
    assert!(page.contains("Content-Security-Policy: default-src 'none'"));
    assert!(page.contains("<svg"));
    let again = String::from_utf8(lan::respond(
        &node,
        b"GET / HTTP/1.1\r\nHost: openbazaar.local:8790\r\n\r\n",
        MAIN_PORT,
    ))
    .unwrap();
    let code_words = |page: &str| {
        page.split("<p class=words>")
            .nth(1)
            .unwrap()
            .split("</p>")
            .next()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        code_words(&page),
        code_words(&again),
        "a refresh keeps the code"
    );
    let secret = parse_words(&code_words(&page)).unwrap();
    let (_, asked) = Ask::phone("Phone").send(&node, &secret);
    let shown = String::from_utf8(lan::respond(
        &node,
        b"GET / HTTP/1.1\r\nHost: openbazaar.local:8790\r\n\r\n",
        MAIN_PORT,
    ))
    .unwrap();
    for emoji in asked["sas"].as_array().unwrap() {
        assert!(
            shown.contains(emoji.as_str().unwrap()),
            "the page shows the request's emoji"
        );
    }
    // Extract the CSRF nonce from the hidden field in the page.
    let csrf = shown
        .split("name=csrf value=")
        .nth(1)
        .unwrap()
        .split('>')
        .next()
        .unwrap()
        .to_string();
    let form = format!(
        "id={}&approve=1&csrf={csrf}",
        asked["requestId"].as_str().unwrap()
    );
    let get_decide = String::from_utf8(lan::respond(
        &node,
        b"GET /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\n\r\n",
        MAIN_PORT,
    ))
    .unwrap();
    assert!(
        get_decide.starts_with("HTTP/1.1 303"),
        "opening the decide path returns to the setup page, {get_decide}"
    );
    assert!(
        get_decide.contains("Return to the setup page"),
        "{get_decide}"
    );
    // Wrong origin is refused even with valid CSRF.
    let decide = format!("POST /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\nOrigin: http://evil.example\r\nContent-Length: {}\r\n\r\n{form}", form.len());
    assert!(lan::respond(&node, decide.as_bytes(), MAIN_PORT).starts_with(b"HTTP/1.1 403"));
    assert!(node.remote.devices().list().is_empty());
    // Origin: null is the browser form post under no-referrer. Without
    // Sec-Fetch-Site: same-origin it is treated as cross-site.
    let decide = format!("POST /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\nOrigin: null\r\nContent-Length: {}\r\n\r\n{form}", form.len());
    assert!(lan::respond(&node, decide.as_bytes(), MAIN_PORT).starts_with(b"HTTP/1.1 403"));
    let decide = format!("POST /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\nOrigin: null\r\nSec-Fetch-Site: cross-site\r\nContent-Length: {}\r\n\r\n{form}", form.len());
    assert!(lan::respond(&node, decide.as_bytes(), MAIN_PORT).starts_with(b"HTTP/1.1 403"));
    assert!(node.remote.devices().list().is_empty());
    // Missing CSRF nonce is refused.
    let no_csrf_form = format!("id={}&approve=1", asked["requestId"].as_str().unwrap());
    let no_csrf = format!("POST /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\nContent-Length: {}\r\n\r\n{no_csrf_form}", no_csrf_form.len());
    assert!(
        lan::respond(&node, no_csrf.as_bytes(), MAIN_PORT).starts_with(b"HTTP/1.1 403"),
        "missing CSRF nonce should be rejected"
    );
    assert!(node.remote.devices().list().is_empty());
    // Same-origin browser Approve: Origin null plus Sec-Fetch-Site.
    let decide = format!("POST /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\nOrigin: null\r\nSec-Fetch-Site: same-origin\r\nContent-Length: {}\r\n\r\n{form}", form.len());
    let posted = String::from_utf8(lan::respond(&node, decide.as_bytes(), MAIN_PORT)).unwrap();
    assert!(posted.starts_with("HTTP/1.1 303"), "{posted}");
    assert!(posted.contains("Phone was approved"), "{posted}");
    assert!(posted.contains("Location: /"), "{posted}");
    assert_eq!(node.remote.devices().list().len(), 1);
    let closed = lan_get(&node);
    assert!(closed.starts_with("HTTP/1.1 200"), "{closed}");
    assert!(closed.contains("Phone was approved"), "{closed}");
    assert!(closed.contains("Your home node is running"), "{closed}");
    assert_eq!(csp_headers(&closed).len(), 1, "{closed}");
    assert!(
        !closed.contains("action=/setup/decide") && !closed.contains("class=words"),
        "a paired node does not offer another code or an approve form"
    );
    let again = String::from_utf8(lan::respond(
        &node,
        b"GET /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\n\r\n",
        MAIN_PORT,
    ))
    .unwrap();
    assert!(again.starts_with("HTTP/1.1 303"), "{again}");
    assert!(again.contains("Phone was approved"), "{again}");
}

#[test]
fn setup_decide_accepts_https_origin() {
    let (_dir, node) = home();
    let page = lan_get(&node);
    let code_words = page
        .split("<p class=words>")
        .nth(1)
        .unwrap()
        .split("</p>")
        .next()
        .unwrap();
    let secret = parse_words(code_words).unwrap();
    let (_, asked) = Ask::phone("Phone").send(&node, &secret);
    let shown = lan_get(&node);
    let csrf = shown
        .split("name=csrf value=")
        .nth(1)
        .unwrap()
        .split('>')
        .next()
        .unwrap();
    let form = format!(
        "id={}&approve=1&csrf={csrf}",
        asked["requestId"].as_str().unwrap()
    );
    let decide = format!("POST /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\nOrigin: https://openbazaar.local:8790\r\nContent-Length: {}\r\n\r\n{form}", form.len());
    let posted = String::from_utf8(lan::respond(&node, decide.as_bytes(), MAIN_PORT)).unwrap();
    assert!(posted.starts_with("HTTP/1.1 303"), "{posted}");
    assert!(posted.contains("Phone was approved"), "{posted}");
    assert_eq!(node.remote.devices().list().len(), 1);
}

#[test]
fn setup_decide_still_accepts_a_request_with_no_origin() {
    let (_dir, node) = home();
    let page = lan_get(&node);
    let code_words = page
        .split("<p class=words>")
        .nth(1)
        .unwrap()
        .split("</p>")
        .next()
        .unwrap();
    let secret = parse_words(code_words).unwrap();
    let (_, asked) = Ask::phone("Phone").send(&node, &secret);
    let shown = lan_get(&node);
    let csrf = shown
        .split("name=csrf value=")
        .nth(1)
        .unwrap()
        .split('>')
        .next()
        .unwrap();
    let form = format!(
        "id={}&approve=1&csrf={csrf}",
        asked["requestId"].as_str().unwrap()
    );
    // Valid CSRF nonce and no evil origin succeeds.
    let decide = format!("POST /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\nContent-Length: {}\r\n\r\n{form}", form.len());
    let posted = String::from_utf8(lan::respond(&node, decide.as_bytes(), MAIN_PORT)).unwrap();
    assert!(posted.starts_with("HTTP/1.1 303"), "{posted}");
    assert!(posted.contains("Phone was approved"), "{posted}");
    assert!(posted.contains("Location: /"), "{posted}");
    assert_eq!(node.remote.devices().list().len(), 1);
    let closed = lan_get(&node);
    assert!(closed.starts_with("HTTP/1.1 200"), "{closed}");
    assert!(closed.contains("Phone was approved"), "{closed}");
    assert!(closed.contains("Your home node is running"), "{closed}");
    assert_eq!(csp_headers(&closed).len(), 1, "{closed}");
    assert!(
        !closed.contains("action=/setup/decide") && !closed.contains("class=words"),
        "a paired node does not offer another code or an approve form"
    );
    let again = String::from_utf8(lan::respond(
        &node,
        b"GET /setup/decide HTTP/1.1\r\nHost: openbazaar.local:8790\r\n\r\n",
        MAIN_PORT,
    ))
    .unwrap();
    assert!(again.starts_with("HTTP/1.1 303"), "{again}");
    assert!(again.contains("Phone was approved"), "{again}");
}
