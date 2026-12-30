//! Local-only private seller notes and order tags.
//!
//! Stored in `seller_notes.obv`, sealed with the node's vault key (mode 0600).
//! Private notes and tags are never written into `sales.obv`, never sent in
//! buyer replies or pull snapshots, and never exposed on peer or gateway routes.
//!
//! Routes (paired loopback callers only):
//! - `GET /sales/notes`
//! - `GET /sales/{id}/notes`
//! - `PUT /sales/{id}/notes`
//! - `DELETE /sales/{id}/notes`

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::http::{json_body, json_error, local_guard, Client};
use crate::vault::Vault;
use crate::{Error, Node};

const FILE: &str = "seller_notes.obv";
const MAX_NOTE_BYTES: usize = 4000;
const MAX_TAGS: usize = 12;
const MAX_TAG_BYTES: usize = 32;
const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NoteEntry {
    pub(crate) note: String,
    pub(crate) tags: Vec<String>,
    pub(crate) updated_at: u64,
}

impl NoteEntry {
    fn to_json(&self) -> Value {
        json!({
            "note": self.note,
            "tags": self.tags,
            "updatedAt": self.updated_at,
        })
    }
}

pub(crate) struct SellerNotes {
    path: PathBuf,
    vault: Vault,
    entries: BTreeMap<String, NoteEntry>,
}

impl SellerNotes {
    pub(crate) fn open(dir: &Path, vault: Vault) -> Result<Self, Error> {
        let path = dir.join(FILE);
        let entries = match vault.read_sealed(&path)? {
            Some(bytes) => parse_store(&bytes)
                .ok_or_else(|| Error::Detail(format!("{FILE} could not be read")))?,
            None => BTreeMap::new(),
        };
        Ok(Self { path, vault, entries })
    }

    fn save(&self) -> Result<(), String> {
        let map: serde_json::Map<String, Value> = self
            .entries
            .iter()
            .map(|(id, entry)| (id.clone(), entry.to_json()))
            .collect();
        let bytes = serde_json::to_vec(&json!({ "v": 1, "notes": map }))
            .map_err(|err| err.to_string())?;
        self.vault
            .write_sealed(&self.path, &bytes)
            .map_err(|err| err.to_string())
    }

    pub(crate) fn all(&self) -> Value {
        let map: serde_json::Map<String, Value> = self
            .entries
            .iter()
            .map(|(id, entry)| (id.clone(), entry.to_json()))
            .collect();
        json!({ "notes": map })
    }

    pub(crate) fn get(&self, id: &str) -> NoteEntry {
        self.entries.get(id).cloned().unwrap_or(NoteEntry {
            note: String::new(),
            tags: Vec::new(),
            updated_at: 0,
        })
    }

    pub(crate) fn set(&mut self, id: &str, note: String, tags: Vec<String>) -> Result<NoteEntry, String> {
        let prev = self.entries.get(id).cloned();
        let entry = if note.is_empty() && tags.is_empty() {
            self.entries.remove(id);
            NoteEntry { note: String::new(), tags: Vec::new(), updated_at: 0 }
        } else {
            let updated = NoteEntry {
                note,
                tags,
                updated_at: crate::escrow_outbox::now_secs(),
            };
            self.entries.insert(id.to_string(), updated.clone());
            updated
        };
        if let Err(err) = self.save() {
            match prev {
                Some(old) => {
                    self.entries.insert(id.to_string(), old);
                }
                None => {
                    self.entries.remove(id);
                }
            }
            return Err(err);
        }
        Ok(entry)
    }

    pub(crate) fn delete(&mut self, id: &str) -> Result<(), String> {
        let Some(prev) = self.entries.remove(id) else {
            return Ok(());
        };
        if let Err(err) = self.save() {
            self.entries.insert(id.to_string(), prev);
            return Err(err);
        }
        Ok(())
    }
}

fn parse_store(bytes: &[u8]) -> Option<BTreeMap<String, NoteEntry>> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let map = value.get("notes")?.as_object()?;
    let mut entries = BTreeMap::new();
    for (id, item) in map {
        if !valid_sale_id(id) {
            continue;
        }
        let note = item.get("note").and_then(Value::as_str).unwrap_or("").to_string();
        let tags: Vec<String> = item
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let updated_at = item.get("updatedAt").and_then(Value::as_u64).unwrap_or(0);
        if !note.is_empty() || !tags.is_empty() {
            entries.insert(id.clone(), NoteEntry { note, tags, updated_at });
        }
    }
    Some(entries)
}

fn valid_sale_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_update(body: &[u8]) -> Result<(String, Vec<String>), String> {
    if body.len() > MAX_BODY_BYTES {
        return Err("The note request is too large.".into());
    }
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| "The note could not be read.".to_string())?;
    let note = match value.get("note") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => {
            let trimmed = text.trim().to_string();
            if trimmed.len() > MAX_NOTE_BYTES || trimmed.contains('\0') {
                return Err(format!("The private note must be at most {MAX_NOTE_BYTES} bytes."));
            }
            trimmed
        }
        Some(_) => return Err("The private note must be text.".into()),
    };
    let mut tags = Vec::new();
    let mut seen = HashSet::new();
    match value.get("tags") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                let Some(raw) = item.as_str() else {
                    return Err("Each tag must be text.".into());
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.len() > MAX_TAG_BYTES || trimmed.contains('\0') || trimmed.contains('\n') || trimmed.contains('\r') {
                    return Err(format!("Each tag must be a single line of at most {MAX_TAG_BYTES} bytes."));
                }
                let key = trimmed.to_ascii_lowercase();
                if seen.insert(key) {
                    if tags.len() >= MAX_TAGS {
                        return Err(format!("Add at most {MAX_TAGS} tags per order."));
                    }
                    tags.push(trimmed.to_string());
                }
            }
        }
        Some(_) => return Err("Tags must be a list of strings.".into()),
    }
    Ok((note, tags))
}

impl Node {
    pub(crate) fn seller_notes(&self) -> std::sync::MutexGuard<'_, SellerNotes> {
        self.seller_notes.lock().unwrap_or_else(|err| err.into_inner())
    }
}

pub(crate) fn response(
    node: &Node,
    client: &Client,
    head: &str,
    method: &str,
    path: &str,
    body: &[u8],
    origin: Option<&str>,
) -> Option<Vec<u8>> {
    let all_notes = method == "GET" && path == "/sales/notes";
    let sale_note_id = path
        .strip_prefix("/sales/")
        .and_then(|rest| rest.strip_suffix("/notes"))
        .filter(|id| !id.is_empty() && !id.contains('/'));
    let known = all_notes || (sale_note_id.is_some() && matches!(method, "GET" | "PUT" | "DELETE"));
    if !known {
        return None;
    }
    if let Err(response) = local_guard(node, client, head, origin) {
        return Some(response);
    }
    if all_notes {
        return Some(json_body("200 OK", &node.seller_notes().all(), origin));
    }
    let id = sale_note_id?;
    if !valid_sale_id(id) || node.sales().get(id).is_none() {
        return Some(json_error("404 Not Found", "That sale is not on this node.", origin));
    }
    Some(match method {
        "GET" => {
            let entry = node.seller_notes().get(id);
            json_body(
                "200 OK",
                &json!({
                    "saleId": id,
                    "note": entry.note,
                    "tags": entry.tags,
                    "updatedAt": entry.updated_at,
                }),
                origin,
            )
        }
        "PUT" => match parse_update(body) {
            Ok((note, tags)) => match node.seller_notes().set(id, note, tags) {
                Ok(entry) => json_body(
                    "200 OK",
                    &json!({
                        "saleId": id,
                        "note": entry.note,
                        "tags": entry.tags,
                        "updatedAt": entry.updated_at,
                    }),
                    origin,
                ),
                Err(detail) => {
                    eprintln!("ob-node: seller notes {id}: {detail}");
                    json_error("500 Internal Server Error", "The private note could not be saved.", origin)
                }
            },
            Err(message) => json_error("400 Bad Request", &message, origin),
        },
        "DELETE" => match node.seller_notes().delete(id) {
            Ok(()) => json_body("200 OK", &json!({ "ok": true }), origin),
            Err(detail) => {
                eprintln!("ob-node: seller notes delete {id}: {detail}");
                json_error("500 Internal Server Error", "The private note could not be removed.", origin)
            }
        },
        _ => json_error("405 Method Not Allowed", "Method not allowed.", origin),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{json, Value};

    use crate::harness::{open_node, request, unlock, MockChain, TempDir};
    use crate::http::dispatch;
    use crate::network::NetworkMode;
    use crate::seller_store_tests::open_store;
    use crate::vault::Vault;
    use crate::vault_key::VaultMode;
    use crate::watch::{AWAITING_PAYMENT, PAID, SHIPPED};
    use crate::{EscrowConfig, Node};

    fn make_sale(id: &str, status: &str, title: &str) -> Value {
        json!({
            "id": id,
            "created": 1_760_000_000u64,
            "status": status,
            "lines": [{
                "listingHash": "11".repeat(32),
                "listingId": "listing-1",
                "title": title,
                "kind": "physical",
                "quantity": 1,
                "priceSats": 25_000,
            }],
            "itemsSats": 25_000,
            "shippingSats": 3_000,
            "totalSats": 28_000,
            "address": "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx",
            "shipTo": "Ada Lovelace\n123 Main St\nPortland, OR 97201",
            "deliveryNote": "Leave on porch",
            "receivedSats": if status == PAID || status == SHIPPED { 28_000 } else { 0 },
            "confirmations": if status == PAID || status == SHIPPED { 2 } else { 0 },
            "txids": [],
            "network": "testnet4",
            "replyUrl": "http://127.0.0.1:9",
            "replyKey": "22".repeat(32),
            "buyerSender": "33".repeat(32),
            "quote": {
                "currency": "USD",
                "items": 2500,
                "couponOff": 0,
                "shipping": 300,
                "total": 2800,
            },
        })
    }

    fn test_node_with_sales(sales: Vec<Value>) -> (TempDir, Node) {
        let dir = TempDir::new();
        fs::create_dir_all(&dir.0).expect("create temp dir");
        let vault = Vault::open(&dir.0, &VaultMode::File).expect("open vault");
        let bytes = serde_json::to_vec(&json!({ "v": 1, "sales": sales })).unwrap();
        vault.write_sealed(&dir.0.join("sales.obv"), &bytes).expect("seed sales.obv");
        let chain = MockChain::new();
        let node = open_node(&dir.0, NetworkMode::Testnet4, &chain, 1, EscrowConfig::default());
        unlock(&node);
        open_store(&node);
        (dir, node)
    }

    #[test]
    fn seller_notes_round_trip_and_encrypted_at_rest() {
        let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let (dir, node) = test_node_with_sales(vec![make_sale(id, PAID, "PSA 10 Charizard")]);

        let (status, saved) = request(
            &node,
            "PUT",
            &format!("/sales/{id}/notes"),
            r#"{"note":"Double-box with top loader","tags":["VIP","fragile","vip","  graded "]}"#,
        );
        assert!(status.contains("200"), "{status} {saved}");
        assert_eq!(saved["saleId"], id);
        assert_eq!(saved["note"], "Double-box with top loader");
        assert_eq!(saved["tags"], json!(["VIP", "fragile", "graded"]));
        assert!(saved["updatedAt"].as_u64().unwrap_or(0) > 0);

        // Vault file must exist and must NOT contain plaintext note or tags.
        let raw = fs::read(dir.0.join(super::FILE)).expect("seller_notes.obv written");
        let raw_lossy = String::from_utf8_lossy(&raw);
        assert!(!raw_lossy.contains("Double-box"), "note must be encrypted at rest");
        assert!(!raw_lossy.contains("fragile"), "tags must be encrypted at rest");

        // GET /sales/notes and GET /sales/{id}/notes return the saved entry.
        let (status, all) = request(&node, "GET", "/sales/notes", "");
        assert!(status.contains("200"), "{status} {all}");
        assert_eq!(all["notes"][id]["note"], "Double-box with top loader");
        assert_eq!(all["notes"][id]["tags"], json!(["VIP", "fragile", "graded"]));

        let (status, one) = request(&node, "GET", &format!("/sales/{id}/notes"), "");
        assert!(status.contains("200"), "{status} {one}");
        assert_eq!(one["note"], "Double-box with top loader");

        // Re-opening SellerNotes from disk restores the exact data.
        let vault = Vault::open(&dir.0, &VaultMode::File).expect("reopen vault");
        let reopened = super::SellerNotes::open(&dir.0, vault).expect("reopen seller notes");
        let entry = reopened.get(id);
        assert_eq!(entry.note, "Double-box with top loader");
        assert_eq!(entry.tags, vec!["VIP", "fragile", "graded"]);
    }

    #[test]
    fn seller_notes_never_leak_to_sales_api_or_unpaired_callers() {
        let id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let (_dir, node) = test_node_with_sales(vec![make_sale(id, PAID, "Signed Vinyl")]);

        let secret_note = "SECRET_PRIVATE_SELLER_NOTE_991";
        let secret_tag = "SECRET_TAG_882";
        let body = json!({ "note": secret_note, "tags": [secret_tag] }).to_string();
        let (status, _) = request(&node, "PUT", &format!("/sales/{id}/notes"), &body);
        assert!(status.contains("200"), "{status}");

        // GET /sales and GET /sales/{id} never include private notes or tags.
        let (status, list) = request(&node, "GET", "/sales", "");
        assert!(status.contains("200"), "{status}");
        let list_str = list.to_string();
        assert!(!list_str.contains(secret_note));
        assert!(!list_str.contains(secret_tag));

        let (status, detail) = request(&node, "GET", &format!("/sales/{id}"), "");
        assert!(status.contains("200"), "{status}");
        let detail_str = detail.to_string();
        assert!(!detail_str.contains(secret_note));
        assert!(!detail_str.contains(secret_tag));

        // Fulfilling the sale never includes private notes or tags in the returned sale or reply.
        let (status, fulfilled) = request(
            &node,
            "POST",
            &format!("/sales/{id}/fulfill"),
            r#"{"carrier":"USPS","tracking":"9400111899223344556677","note":"Thanks!"}"#,
        );
        assert!(status.contains("200"), "{status} {fulfilled}");
        let fulfilled_str = fulfilled.to_string();
        assert!(!fulfilled_str.contains(secret_note));
        assert!(!fulfilled_str.contains(secret_tag));

        // Unpaired request to /sales/notes is refused.
        let raw = b"GET /sales/notes HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        let resp = String::from_utf8_lossy(&dispatch(&node, raw)).to_string();
        assert!(resp.starts_with("HTTP/1.1 401") || resp.starts_with("HTTP/1.1 403"), "{resp}");
        assert!(!resp.contains(secret_note));
    }

    #[test]
    fn seller_notes_validation_delete_and_unknown_sale() {
        let id = "cccccccccccccccccccccccccccccccc";
        let (_dir, node) = test_node_with_sales(vec![make_sale(id, PAID, "Sneakers")]);

        let (status, _) = request(&node, "GET", "/sales/deadbeef/notes", "");
        assert!(status.contains("404"), "{status}");

        let too_many_tags = json!({
            "note": "ok",
            "tags": (0..13).map(|i| format!("tag-{i}")).collect::<Vec<_>>()
        });
        let (status, _) = request(&node, "PUT", &format!("/sales/{id}/notes"), &too_many_tags.to_string());
        assert!(status.contains("400"), "{status}");

        let (status, _) = request(&node, "PUT", &format!("/sales/{id}/notes"), r#"{"note":"Keep","tags":["priority"]}"#);
        assert!(status.contains("200"), "{status}");

        let (status, _) = request(&node, "DELETE", &format!("/sales/{id}/notes"), "");
        assert!(status.contains("200"), "{status}");

        let (status, one) = request(&node, "GET", &format!("/sales/{id}/notes"), "");
        assert!(status.contains("200"), "{status}");
        assert_eq!(one["note"], "");
        assert_eq!(one["tags"], json!([]));
    }

    #[test]
    fn bulk_fulfill_five_paid_orders_rejects_unpaid_and_retry_is_idempotent() {
        let paid_ids = [
            "10000000000000000000000000000001",
            "10000000000000000000000000000002",
            "10000000000000000000000000000003",
            "10000000000000000000000000000004",
            "10000000000000000000000000000005",
        ];
        let unpaid_id = "10000000000000000000000000000006";
        let mut seeded: Vec<Value> = paid_ids
            .iter()
            .enumerate()
            .map(|(i, id)| make_sale(id, PAID, &format!("Collector Box #{i}")))
            .collect();
        seeded.push(make_sale(unpaid_id, AWAITING_PAYMENT, "Unpaid Box"));
        let (_dir, node) = test_node_with_sales(seeded);

        // Fulfill all 5 paid orders with individual tracking numbers.
        for (i, id) in paid_ids.iter().enumerate() {
            let tracking = format!("940010000000000000000{i}");
            let body = json!({
                "carrier": "USPS",
                "tracking": tracking,
                "note": "Packed with care"
            });
            let (status, res) = request(&node, "POST", &format!("/sales/{id}/fulfill"), &body.to_string());
            assert!(status.contains("200"), "{status} {res}");
            assert_eq!(res["status"], SHIPPED);
            assert_eq!(res["fulfillment"]["carrier"], "USPS");
            assert_eq!(res["fulfillment"]["tracking"], tracking);
        }

        // Unpaid order must be rejected.
        let (status, err) = request(
            &node,
            "POST",
            &format!("/sales/{unpaid_id}/fulfill"),
            r#"{"carrier":"UPS","tracking":"1Z999AA10123456784"}"#,
        );
        assert!(status.contains("400"), "{status} {err}");
        let (_, unpaid_sale) = request(&node, "GET", &format!("/sales/{unpaid_id}"), "");
        assert_eq!(unpaid_sale["status"], AWAITING_PAYMENT);

        // Retrying fulfillment on an already-shipped order is idempotent.
        let retry_id = paid_ids[0];
        let (status, retry_res) = request(
            &node,
            "POST",
            &format!("/sales/{retry_id}/fulfill"),
            r#"{"carrier":"UPS","tracking":"DIFFERENT-TRACKING"}"#,
        );
        assert!(status.contains("200"), "{status} {retry_res}");
        assert_eq!(retry_res["status"], SHIPPED);
        assert_eq!(retry_res["fulfillment"]["carrier"], "USPS");
        assert_eq!(retry_res["fulfillment"]["tracking"], "9400100000000000000000");
    }
}
