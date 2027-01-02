//! Owner actions from the machine that runs the node, through files.
//!
//! On a headless install such as StartOS nobody uses the node's own machine,
//! and a paired device may not send coins to an address or invoice it names
//! ([`crate::remote::policy`]). The server's admin can still reach the node's
//! data directory, for example from a StartOS action, which runs a command in
//! the node's container. That admin is the owner.
//!
//! When `OB_OWNER_ACTIONS=1` is set, the node watches
//! `<data dir>/owner-actions/` for `request-<id>.json`:
//!
//! ```text
//! {"action": "status"}
//! {"action": "preview", "kind": "ln-send", "invoice": "lnbc..."}
//! {"action": "preview", "kind": "ln-withdraw", "address": "...", "amountSats": 1000}
//! {"action": "preview", "kind": "ln-withdraw", "address": "...", "max": true}
//! {"action": "preview", "kind": "xmr-send", "address": "...", "amountPiconero": "1000"}
//! {"action": "send", "kind": "...", ..., "passphrase": "...", "confirm": true}
//! ```
//!
//! It answers in `result-<id>.json` and deletes the request at once, because a
//! send request carries the wallet passphrase. The work goes through the same
//! local HTTP routes the node's own machine uses, over loopback with the
//! pairing token, so lock, passphrase, quote, and confirmation checks are the
//! ones those routes already make. Nothing here is reachable by a paired
//! device: the directory lives on the node's disk, and the routes are called
//! as the node's own machine.
//!
//! `status` also lists pending send requests from paired devices (see
//! [`device_requests`]). `approve` sends one of them after the owner enters the
//! passphrase, and `reject` discards it.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::Node;

pub(crate) mod device_requests;

const DIR: &str = "owner-actions";
const MAX_REQUEST: u64 = 16 * 1024;
const POLL: Duration = Duration::from_millis(500);

pub(crate) fn enabled() -> bool {
    std::env::var("OB_OWNER_ACTIONS").is_ok_and(|value| value == "1")
}

pub(crate) fn dir(node: &Node) -> PathBuf {
    node.data_dir.join(DIR)
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

pub(crate) fn run(node: &Node, port: u16, stop: &AtomicBool) {
    let dir = dir(node);
    if let Err(err) = fs::create_dir_all(&dir) {
        eprintln!(
            "ob-node: owner actions: cannot create {}: {err}",
            dir.display()
        );
        return;
    }
    let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    // A request left from before a restart may hold a passphrase. Drop it.
    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("request-") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    device_requests::load(node);
    eprintln!("ob-node: owner actions are on ({})", dir.display());
    while !stop.load(Ordering::Relaxed) {
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut names: Vec<String> = entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            for name in names {
                let Some(id) = name
                    .strip_prefix("request-")
                    .and_then(|rest| rest.strip_suffix(".json"))
                else {
                    continue;
                };
                if !valid_id(id) {
                    let _ = fs::remove_file(dir.join(&name));
                    continue;
                }
                let path = dir.join(&name);
                let request = read_request(&path);
                let _ = fs::remove_file(&path);
                let result = match request {
                    Ok(request) => handle(node, port, &request),
                    Err(message) => json!({ "ok": false, "error": message }),
                };
                if let Err(err) = write_result(&dir, id, &result) {
                    eprintln!("ob-node: owner actions: cannot write the result: {err}");
                }
            }
        }
        device_requests::expire(node);
        std::thread::sleep(POLL);
    }
}

fn read_request(path: &Path) -> Result<Value, String> {
    let file =
        fs::File::open(path).map_err(|err| format!("The request could not be read: {err}"))?;
    let mut text = Vec::new();
    file.take(MAX_REQUEST)
        .read_to_end(&mut text)
        .map_err(|err| format!("The request could not be read: {err}"))?;
    serde_json::from_slice(&text).map_err(|_| "The request is not JSON.".to_string())
}

fn write_result(dir: &Path, id: &str, result: &Value) -> std::io::Result<()> {
    let tmp = dir.join(format!("result-{id}.tmp"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&serde_json::to_vec_pretty(result)?)?;
    file.sync_all()?;
    fs::rename(&tmp, dir.join(format!("result-{id}.json")))
}

fn fail(message: impl Into<String>) -> Value {
    json!({ "ok": false, "error": message.into() })
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// The quote route and body, and the send route, for one kind of send.
fn routes(request: &Value) -> Result<(&'static str, &'static str, Map<String, Value>), String> {
    let mut body = Map::new();
    match text(request, "kind") {
        "ln-send" => {
            let invoice = text(request, "invoice");
            if invoice.is_empty() {
                return Err("Paste the Lightning invoice to pay.".into());
            }
            body.insert("invoice".into(), json!(invoice));
            Ok(("/ln/send/quote", "/ln/send", body))
        }
        "ln-withdraw" => {
            let address = text(request, "address");
            if address.is_empty() {
                return Err("Enter the Bitcoin address to withdraw to.".into());
            }
            body.insert("address".into(), json!(address));
            if request.get("max") == Some(&Value::Bool(true)) {
                body.insert("max".into(), json!(true));
            } else {
                let amount = request
                    .get("amountSats")
                    .and_then(Value::as_u64)
                    .filter(|amount| *amount > 0)
                    .ok_or("Enter the amount in sats, or choose to withdraw all.")?;
                body.insert("amountSats".into(), json!(amount));
            }
            Ok(("/ln/withdraw/quote", "/ln/withdraw", body))
        }
        "xmr-send" => {
            let address = text(request, "address");
            let amount = text(request, "amountPiconero");
            if address.is_empty() {
                return Err("Enter the Monero address to send to.".into());
            }
            if amount.is_empty() || !amount.chars().all(|ch| ch.is_ascii_digit()) {
                return Err("Enter the amount in piconero as a whole number.".into());
            }
            body.insert("address".into(), json!(address));
            body.insert("amountPiconero".into(), json!(amount));
            Ok(("/xmr/wallet/send/quote", "/xmr/wallet/send", body))
        }
        _ => Err("kind must be ln-send, ln-withdraw, or xmr-send.".into()),
    }
}

struct Local {
    port: u16,
    token: String,
}

impl Local {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        let request = ureq::request(method, &url)
            .set("X-Ob-Pair", &self.token)
            .timeout(Duration::from_secs(180));
        let answer = match body {
            Some(body) => request
                .set("Content-Type", "application/json")
                .send_string(&body.to_string()),
            None => request.call(),
        };
        let read = |response: ureq::Response| {
            response
                .into_string()
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or(Value::Null)
        };
        match answer {
            Ok(response) => (response.status(), read(response)),
            Err(ureq::Error::Status(status, response)) => (status, read(response)),
            Err(err) => (
                0,
                json!({ "error": format!("The node did not answer: {err}") }),
            ),
        }
    }
}

fn error_of(status: u16, value: &Value) -> String {
    value
        .get("error")
        .and_then(Value::as_str)
        .map(String::from)
        .unwrap_or_else(|| format!("The node answered HTTP {status}."))
}

/// Unlock with the passphrase if the wallet is locked, then quote, then send.
pub(crate) fn quote_or_send(
    local_port: u16,
    token: &str,
    request: &Value,
    send: bool,
) -> Result<Value, String> {
    let (quote_route, send_route, body) = routes(request)?;
    let local = Local {
        port: local_port,
        token: token.to_string(),
    };
    let passphrase = request
        .get("passphrase")
        .and_then(Value::as_str)
        .unwrap_or("");
    if send {
        if passphrase.is_empty() {
            return Err("Enter the wallet passphrase.".into());
        }
        if request.get("confirm") != Some(&Value::Bool(true)) {
            return Err("Review the preview, then confirm the send.".into());
        }
    }
    if !passphrase.is_empty() {
        let (status, value) = local.call(
            "POST",
            "/unlock",
            Some(&json!({ "passphrase": passphrase })),
        );
        // An unlocked wallet stays unlocked; a wrong passphrase is refused here.
        if status != 200 && status != 409 {
            return Err(error_of(status, &value));
        }
    }
    let (status, quote) = local.call("POST", quote_route, Some(&Value::Object(body)));
    if status != 200 {
        return Err(error_of(status, &quote));
    }
    if !send {
        let mut preview = quote.clone();
        preview["ok"] = json!(true);
        preview["sent"] = json!(false);
        return Ok(preview);
    }
    let quote_id = quote.get("quote").and_then(Value::as_str).unwrap_or("");
    let (status, sent) = local.call(
        "POST",
        send_route,
        Some(&json!({ "quote": quote_id, "passphrase": passphrase, "confirm": true })),
    );
    if status != 200 && status != 202 {
        return Err(error_of(status, &sent));
    }
    let mut result = sent.clone();
    result["ok"] = json!(true);
    result["sent"] = json!(true);
    Ok(result)
}

fn status(node: &Node, local: &Local) -> Value {
    let (_, lock) = local.call("GET", "/lock", None);
    let (_, ln) = local.call("GET", "/ln/status", None);
    let (_, xmr) = local.call("GET", "/xmr/wallet", None);
    json!({
        "ok": true,
        "lock": lock,
        "lightning": ln,
        "monero": xmr,
        "deviceRequests": device_requests::list(node),
    })
}

fn handle(node: &Node, port: u16, request: &Value) -> Value {
    let token = node.pairing_token().to_string();
    let local = Local {
        port,
        token: token.clone(),
    };
    match text(request, "action") {
        "status" => status(node, &local),
        "preview" => quote_or_send(port, &token, request, false).unwrap_or_else(fail),
        "send" => quote_or_send(port, &token, request, true).unwrap_or_else(fail),
        "approve" => device_requests::approve(node, port, &token, request).unwrap_or_else(fail),
        "reject" => device_requests::reject(node, request).unwrap_or_else(fail),
        _ => fail("action must be status, preview, send, approve, or reject."),
    }
}
