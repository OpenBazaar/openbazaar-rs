//! Local HTTP routes for direct messages and the unified conversation list.
//!
//! - `GET /dms`: DM threads.
//! - `GET /dms/{id}`: one thread.
//! - `POST /dms`: open or continue a DM with `{ peer, text }`.
//! - `POST /dms/{id}/message`: reply in a thread.
//! - `GET /conversations`: DM + order + sale conversation summaries for the chat rail.

use serde_json::Value;

use crate::http::{json_body, json_error, local_guard, Client};
use crate::own_listings::StoreError;
use crate::store_http::error_response;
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
    if path == "/conversations" {
        if method != "GET" {
            return None;
        }
        if let Err(response) = local_guard(node, client, head, origin) {
            return Some(response);
        }
        return Some(json_body("200 OK", &node.conversations_value(), origin));
    }

    let message = path
        .strip_prefix("/dms/")
        .and_then(|rest| rest.strip_suffix("/message"))
        .filter(|id| !id.is_empty() && !id.contains('/'));
    let one = path
        .strip_prefix("/dms/")
        .filter(|rest| !rest.is_empty() && !rest.contains('/') && message.is_none());
    let list = path == "/dms";
    let known = matches!(
        (method, list, one.is_some(), message.is_some()),
        ("GET", true, _, _) | ("GET", _, true, _) | ("POST", true, _, _) | ("POST", _, _, true)
    );
    if !known {
        return None;
    }
    if let Err(response) = local_guard(node, client, head, origin) {
        return Some(response);
    }
    if method == "GET" && list {
        return Some(json_body("200 OK", &node.dm_threads_value(), origin));
    }
    if method == "GET" && one.is_some() {
        return Some(match node.dm_thread_value(one.unwrap()) {
            Some(value) => json_body("200 OK", &value, origin),
            None => json_error("404 Not Found", "That chat is not on this node.", origin),
        });
    }
    let parsed = if body.len() > MAX_JSON {
        None
    } else {
        serde_json::from_slice::<Value>(body).ok()
    };
    if method == "POST" && list {
        return Some(match parsed.map(|value| node.start_dm(&value)) {
            Some(Ok(value)) => json_body("200 OK", &value, origin),
            Some(Err(err)) => error_response(err, origin),
            None => json_error("400 Bad Request", "The message could not be read.", origin),
        });
    }
    Some(match parsed.map(|value| node.dm_reply(message.unwrap(), &value)) {
        Some(Ok(value)) => json_body("200 OK", &value, origin),
        Some(Err(StoreError::NotFound)) => json_error("404 Not Found", "That chat is not on this node.", origin),
        Some(Err(err)) => error_response(err, origin),
        None => json_error("400 Bad Request", "The message could not be read.", origin),
    })
}
