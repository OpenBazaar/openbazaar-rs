//! Loopback routes for opt-in Nostr NIP-99 publishing.
//!
//! - `GET /store/nostr`: current settings, npub, last sync status
//! - `PUT /store/nostr`: enable/disable, relays, gateway origin
//! - `POST /store/nostr/sync`: sign and publish current listings

use serde_json::Value;

use crate::http::{json_body, local_guard, Client};
use crate::own_listings::StoreError;
use crate::store_http;
use crate::Node;

const MAX_JSON: usize = 16 * 1024;

pub(crate) fn response(
    node: &Node,
    client: &Client,
    head: &str,
    method: &str,
    path: &str,
    body: &[u8],
    origin: Option<&str>,
) -> Option<Vec<u8>> {
    let known = matches!(
        (method, path),
        ("GET" | "PUT", "/store/nostr") | ("POST", "/store/nostr/sync")
    );
    if !known {
        return None;
    }
    if let Err(response) = local_guard(node, client, head, origin) {
        return Some(response);
    }
    Some(match (method, path) {
        ("GET", "/store/nostr") => result(node.nostr_status_value(), origin),
        ("PUT", "/store/nostr") => match read_json(body) {
            Ok(value) => result(node.update_nostr_settings(&value), origin),
            Err(err) => store_http::error_response(err, origin),
        },
        ("POST", "/store/nostr/sync") => result(node.sync_nostr_listings(), origin),
        _ => return None,
    })
}

fn result(result: Result<Value, StoreError>, origin: Option<&str>) -> Vec<u8> {
    match result {
        Ok(value) => json_body("200 OK", &value, origin),
        Err(err) => store_http::error_response(err, origin),
    }
}

fn read_json(body: &[u8]) -> Result<Value, StoreError> {
    if body.len() > MAX_JSON {
        return Err(StoreError::Invalid("That request is too large.".into()));
    }
    serde_json::from_slice(body).map_err(|_| StoreError::Invalid("That request could not be read.".into()))
}
