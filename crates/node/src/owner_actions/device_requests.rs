//! Send requests from paired devices, waiting for the owner.
//!
//! A paired device may not send coins to an address or invoice it names. When
//! owner actions are on ([`super`]), it may instead ask the owner to send:
//! `POST /remote/send-requests` records the kind and destination, and the
//! owner approves or rejects it from the machine that runs the node, such as
//! a StartOS action. Approval needs the wallet passphrase, which the owner
//! enters there, so a device never gains spend authority by itself, and a
//! stolen device plus a phished passphrase still cannot send without the
//! owner's separate approval.
//!
//! | route | who | answer |
//! |---|---|---|
//! | `POST /remote/send-requests` | a paired device | the recorded request |
//! | `GET /remote/send-requests` | a paired device: its own requests; the node's machine: all | `{requests, ownerActions}` |
//! | `DELETE /remote/send-requests/{id}` | the device that made it, or the node's machine | the request, cancelled |
//!
//! Requests are kept in `owner-actions/device-requests.json`, without any
//! passphrase. A pending request expires after 24 hours.

use std::fs;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::http::{json_body, json_error};
use crate::vault_key::random_bytes;
use crate::Node;

const FILE: &str = "device-requests.json";
const LIFETIME_SECS: u64 = 24 * 60 * 60;
const MAX_PENDING: usize = 20;

static REQUESTS: Mutex<Option<Vec<Value>>> = Mutex::new(None);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn path(node: &Node) -> PathBuf {
    super::dir(node).join(FILE)
}

fn with_requests<T>(node: &Node, f: impl FnOnce(&mut Vec<Value>) -> T) -> T {
    let mut guard = REQUESTS.lock().unwrap_or_else(|err| err.into_inner());
    if guard.is_none() {
        let loaded = fs::read(path(node))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<Value>>(&bytes).ok())
            .unwrap_or_default();
        *guard = Some(loaded);
    }
    let list = guard.as_mut().expect("loaded");
    let before = serde_json::to_string(list).unwrap_or_default();
    let out = f(list);
    if serde_json::to_string(list).unwrap_or_default() != before {
        let tmp = path(node).with_extension("tmp");
        if let Ok(mut file) = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
        {
            use std::io::Write;
            let _ = file.write_all(&serde_json::to_vec_pretty(list).unwrap_or_default());
            let _ = fs::rename(&tmp, path(node));
        }
    }
    out
}

pub(crate) fn load(node: &Node) {
    with_requests(node, |_| ());
}

fn is_pending(request: &Value) -> bool {
    request["status"] == "pending"
}

fn expire_in(list: &mut [Value], now: u64) {
    for request in list.iter_mut() {
        if is_pending(request)
            && now.saturating_sub(request["createdAt"].as_u64().unwrap_or(0)) > LIFETIME_SECS
        {
            request["status"] = json!("expired");
        }
    }
}

pub(crate) fn expire(node: &Node) {
    if !super::enabled() {
        return;
    }
    let now = now();
    with_requests(node, |list| expire_in(list, now));
}

pub(crate) fn list(node: &Node) -> Vec<Value> {
    with_requests(node, |list| list.clone())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Record a request from `device`. The destination is checked by quoting it
/// later, at approval; here only the shape is checked.
pub(crate) fn create(node: &Node, device: &str, body: &Value) -> Result<Value, String> {
    let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
    let mut request = json!({
        "id": hex(&random_bytes::<8>()),
        "device": device,
        "kind": kind,
        "createdAt": now(),
        "status": "pending",
    });
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };
    match kind {
        "ln-send" => {
            let invoice = text("invoice");
            if invoice.is_empty() || invoice.len() > 4000 {
                return Err("Paste the Lightning invoice to pay.".into());
            }
            request["invoice"] = json!(invoice);
        }
        "ln-withdraw" => {
            let address = text("address");
            if address.is_empty() {
                return Err("Enter the Bitcoin address to withdraw to.".into());
            }
            request["address"] = json!(address);
            if body.get("max") == Some(&Value::Bool(true)) {
                request["max"] = json!(true);
            } else {
                let amount = body
                    .get("amountSats")
                    .and_then(Value::as_u64)
                    .filter(|amount| *amount > 0)
                    .ok_or("Enter the amount in sats, or choose to withdraw all.")?;
                request["amountSats"] = json!(amount);
            }
        }
        "xmr-send" => {
            let address = text("address");
            let amount = body
                .get("amountPiconero")
                .map(|v| match v {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                })
                .unwrap_or_default();
            if address.is_empty() {
                return Err("Enter the Monero address to send to.".into());
            }
            if amount.is_empty() || !amount.chars().all(|ch| ch.is_ascii_digit()) {
                return Err("Enter the amount in piconero as a whole number.".into());
            }
            request["address"] = json!(address);
            request["amountPiconero"] = json!(amount);
        }
        _ => return Err("kind must be ln-send, ln-withdraw, or xmr-send.".into()),
    }
    if body.get("passphrase").is_some() {
        return Err(
            "Do not send the wallet passphrase with a request. The owner enters it when approving."
                .into(),
        );
    }
    with_requests(node, |list| {
        let pending = list.iter().filter(|r| is_pending(r)).count();
        if pending >= MAX_PENDING {
            return Err("Too many send requests are waiting for the owner.".to_string());
        }
        list.push(request.clone());
        // Keep the history short.
        if list.len() > 100 {
            let drop = list.len() - 100;
            list.drain(..drop);
        }
        Ok(request.clone())
    })
}

fn find_pending<'a>(list: &'a mut [Value], id: &str) -> Result<&'a mut Value, String> {
    let now = now();
    expire_in(list, now);
    let request = list
        .iter_mut()
        .find(|r| r["id"] == id)
        .ok_or("There is no such send request.")?;
    if !is_pending(request) {
        return Err(format!(
            "That send request is {}.",
            request["status"].as_str().unwrap_or("closed")
        ));
    }
    Ok(request)
}

/// Owner approves: send exactly what the device asked for.
pub(crate) fn approve(node: &Node, port: u16, token: &str, body: &Value) -> Result<Value, String> {
    let id = body.get("id").and_then(Value::as_str).unwrap_or("");
    let request = with_requests(node, |list| find_pending(list, id).cloned())?;
    let mut send = request.clone();
    send["passphrase"] = body.get("passphrase").cloned().unwrap_or(Value::Null);
    send["confirm"] = body.get("confirm").cloned().unwrap_or(Value::Null);
    // Mark it before sending so a crash cannot send it twice. If the device
    // cancelled it, or another approval took it, in between, do not send.
    let marked = with_requests(node, |list| {
        if let Ok(r) = find_pending(list, id) {
            r["status"] = json!("approving");
            true
        } else {
            false
        }
    });
    if !marked {
        return Err("That send request is no longer waiting for approval.".into());
    }
    match super::quote_or_send(port, token, &send, true) {
        Ok(result) => {
            with_requests(node, |list| {
                if let Some(r) = list.iter_mut().find(|r| r["id"] == id) {
                    r["status"] = json!("sent");
                    r["result"] = result.clone();
                }
            });
            let mut out = result;
            out["requestId"] = json!(id);
            Ok(out)
        }
        Err(message) => {
            // Wrong passphrase or a temporary failure: leave it pending so the owner can retry.
            with_requests(node, |list| {
                if let Some(r) = list.iter_mut().find(|r| r["id"] == id) {
                    if r["status"] == "approving" {
                        r["status"] = json!("pending");
                    }
                }
            });
            Err(message)
        }
    }
}

pub(crate) fn reject(node: &Node, body: &Value) -> Result<Value, String> {
    let id = body.get("id").and_then(Value::as_str).unwrap_or("");
    with_requests(node, |list| {
        let request = find_pending(list, id)?;
        request["status"] = json!("rejected");
        Ok(json!({ "ok": true, "request": request.clone() }))
    })
}

/// HTTP routes under `/remote/send-requests`. `device` is the paired device
/// the gateway names, or none on the node's own machine.
pub(crate) fn response(
    node: &Node,
    device: Option<&str>,
    method: &str,
    path: &str,
    body: &[u8],
    origin: Option<&str>,
) -> Vec<u8> {
    if !super::enabled() {
        return json_error(
            "404 Not Found",
            "Owner-approved sends are not turned on for this node.",
            origin,
        );
    }
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    match (method, path) {
        ("POST", "/remote/send-requests") => {
            let Some(device) = device else {
                return json_error(
                    "400 Bad Request",
                    "A send request comes from a paired device. On the node's machine, send directly.",
                    origin,
                );
            };
            match create(node, device, &value) {
                Ok(request) => json_body(
                    "200 OK",
                    &json!({
                        "request": request,
                        "message": "Waiting for the owner to approve this send.",
                    }),
                    origin,
                ),
                Err(message) => json_error("400 Bad Request", &message, origin),
            }
        }
        ("GET", "/remote/send-requests") => {
            let requests: Vec<Value> = list(node)
                .into_iter()
                .filter(|r| device.is_none_or(|d| r["device"] == d))
                .collect();
            json_body(
                "200 OK",
                &json!({ "requests": requests, "ownerActions": true }),
                origin,
            )
        }
        ("DELETE", path) if path.starts_with("/remote/send-requests/") => {
            let id = &path["/remote/send-requests/".len()..];
            let outcome = with_requests(node, |list| {
                let request = find_pending(list, id)?;
                if device.is_some_and(|d| request["device"] != d) {
                    return Err("That send request came from another device.".to_string());
                }
                request["status"] = json!("cancelled");
                Ok(request.clone())
            });
            match outcome {
                Ok(request) => json_body("200 OK", &json!({ "request": request }), origin),
                Err(message) => json_error("409 Conflict", &message, origin),
            }
        }
        _ => json_error("404 Not Found", "not found", origin),
    }
}
