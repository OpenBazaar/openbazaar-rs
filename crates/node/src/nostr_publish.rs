//! Persist Nostr publishing settings and sync signed listings to relays.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openbazaar_protocol::Listing;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use serde_json::{json, Value};

use crate::nostr::{
    default_gateway_origin, default_relays, deletion_event, hex, listing_event, npub_encode, Event,
    KIND_LISTING,
};
use crate::own_listings::StoreError;
use crate::Node;

const SETTINGS_FILE: &str = "nostr-publish.json";
const MAX_RELAYS: usize = 16;

#[derive(Clone, Debug)]
pub struct NostrSettings {
    pub enabled: bool,
    pub relays: Vec<String>,
    pub gateway_origin: String,
    pub last_published_at: Option<u64>,
    pub last_error: Option<String>,
    pub last_count: u32,
    pub published: Vec<PublishedEntry>,
}

#[derive(Clone, Debug)]
pub struct PublishedEntry {
    pub d: String,
    pub event_id: String,
}

impl Default for NostrSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            relays: default_relays(),
            gateway_origin: default_gateway_origin().into(),
            last_published_at: None,
            last_error: None,
            last_count: 0,
            published: Vec::new(),
        }
    }
}

impl NostrSettings {
    fn to_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "relays": self.relays,
            "gatewayOrigin": self.gateway_origin,
            "lastPublishedAt": self.last_published_at,
            "lastError": self.last_error,
            "lastCount": self.last_count,
            "published": self.published.iter().map(|p| json!({ "d": p.d, "eventId": p.event_id })).collect::<Vec<_>>(),
        })
    }

    fn from_json(value: &Value) -> Self {
        let mut settings = Self::default();
        if let Some(enabled) = value.get("enabled").and_then(|v| v.as_bool()) {
            settings.enabled = enabled;
        }
        if let Some(relays) = value.get("relays").and_then(|v| v.as_array()) {
            let parsed: Vec<String> = relays
                .iter()
                .filter_map(|v| v.as_str())
                .map(str::to_owned)
                .filter(|r| r.starts_with("wss://") || r.starts_with("ws://"))
                .take(MAX_RELAYS)
                .collect();
            if !parsed.is_empty() {
                settings.relays = parsed;
            }
        }
        if let Some(origin) = value.get("gatewayOrigin").and_then(|v| v.as_str()) {
            if origin.starts_with("https://") || origin.starts_with("http://") {
                settings.gateway_origin = origin.trim_end_matches('/').to_string();
            }
        }
        settings.last_published_at = value.get("lastPublishedAt").and_then(|v| v.as_u64());
        settings.last_error = value.get("lastError").and_then(|v| v.as_str()).map(str::to_owned);
        settings.last_count = value.get("lastCount").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if let Some(published) = value.get("published").and_then(|v| v.as_array()) {
            settings.published = published
                .iter()
                .filter_map(|v| {
                    Some(PublishedEntry {
                        d: v.get("d")?.as_str()?.to_string(),
                        event_id: v.get("eventId")?.as_str()?.to_string(),
                    })
                })
                .collect();
        }
        settings
    }
}

impl Node {
    pub(crate) fn nostr_settings(&self) -> NostrSettings {
        read_settings(&self.data_dir)
    }

    pub(crate) fn nostr_status_value(&self) -> Result<Value, StoreError> {
        let settings = self.nostr_settings();
        Ok(json!({
            "enabled": settings.enabled,
            "relays": settings.relays,
            "gatewayOrigin": settings.gateway_origin,
            "npub": npub_encode(self.own_store.as_bytes()),
            "storeKey": hex(self.own_store.as_bytes()),
            "lastPublishedAt": settings.last_published_at,
            "lastError": settings.last_error,
            "lastCount": settings.last_count,
            "publishedCount": settings.published.len(),
        }))
    }

    pub(crate) fn update_nostr_settings(&self, body: &Value) -> Result<Value, StoreError> {
        let mut settings = self.nostr_settings();
        if let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) {
            settings.enabled = enabled;
        }
        if let Some(relays) = body.get("relays").and_then(|v| v.as_array()) {
            let parsed: Vec<String> = relays
                .iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|r| r.starts_with("wss://") || r.starts_with("ws://"))
                .take(MAX_RELAYS)
                .collect();
            if parsed.is_empty() {
                return Err(StoreError::Invalid("Add at least one ws:// or wss:// relay.".into()));
            }
            settings.relays = parsed;
        }
        if let Some(origin) = body.get("gatewayOrigin").and_then(|v| v.as_str()) {
            let origin = origin.trim().trim_end_matches('/');
            if !(origin.starts_with("https://") || origin.starts_with("http://")) {
                return Err(StoreError::Invalid("Gateway origin must be http(s).".into()));
            }
            settings.gateway_origin = origin.into();
        }
        write_settings(&self.data_dir, &settings)?;
        self.nostr_status_value()
    }

    pub(crate) fn sync_nostr_listings(&self) -> Result<Value, StoreError> {
        let mut settings = self.nostr_settings();
        if !settings.enabled {
            return Err(StoreError::Invalid("Enable Nostr publishing first.".into()));
        }
        let secret = self
            .store_secret(&self.own_store)
            .ok_or(StoreError::Locked(self.lock.state().as_str()))?;
        let listings: Vec<Listing> = self.own_listings().entries.iter().map(|e| e.listing.clone()).collect();
        let mut published = Vec::new();
        let mut errors = Vec::new();
        let mut events = Vec::new();
        for listing in &listings {
            match listing_event(listing, &secret, &settings.gateway_origin, None) {
                Ok(event) => {
                    let d = event
                        .tags
                        .iter()
                        .find(|t| t.first().map(String::as_str) == Some("d"))
                        .and_then(|t| t.get(1))
                        .cloned()
                        .unwrap_or_default();
                    events.push((d, event));
                }
                Err(err) => errors.push(err),
            }
        }

        let current_d: HashSet<_> = events.iter().map(|(d, _)| d.clone()).collect();
        for old in &settings.published {
            if current_d.contains(&old.d) {
                continue;
            }
            if let Ok(id) = parse_event_id(&old.event_id) {
                if let Ok(del) = deletion_event(&secret, &id, &old.d, "listing removed") {
                    let _ = publish_to_relays(&settings.relays, &del);
                }
            }
        }

        for (d, event) in events {
            match publish_to_relays(&settings.relays, &event) {
                Ok(ok_count) if ok_count > 0 => {
                    published.push(PublishedEntry { d, event_id: hex(&event.id) });
                }
                Ok(_) => errors.push(format!("no relay accepted listing {d}")),
                Err(err) => errors.push(err),
            }
        }

        settings.published = published;
        settings.last_count = settings.published.len() as u32;
        settings.last_published_at = Some(now());
        settings.last_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
        write_settings(&self.data_dir, &settings)?;
        let mut status = self.nostr_status_value()?;
        status["synced"] = json!(settings.last_count);
        status["errors"] = json!(errors);
        Ok(status)
    }
}

fn read_settings(dir: &Path) -> NostrSettings {
    let path = dir.join(SETTINGS_FILE);
    let Ok(bytes) = fs::read(&path) else {
        return NostrSettings::default();
    };
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return NostrSettings::default();
    };
    NostrSettings::from_json(&value)
}

fn write_settings(dir: &Path, settings: &NostrSettings) -> Result<(), StoreError> {
    let path = dir.join(SETTINGS_FILE);
    let body = serde_json::to_vec_pretty(&settings.to_json()).map_err(|e| StoreError::Failed(e.to_string()))?;
    fs::write(&path, body).map_err(|e| StoreError::Failed(e.to_string()))
}

fn parse_event_id(text: &str) -> Result<[u8; 32], ()> {
    if text.len() != 64 {
        return Err(());
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(text.as_bytes()[i * 2])?;
        let lo = hex_nibble(text.as_bytes()[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, ()> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(()),
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Publish one event to every relay. Returns how many relays acknowledged OK.
pub fn publish_to_relays(relays: &[String], event: &Event) -> Result<usize, String> {
    let mut ok = 0usize;
    let mut last_err = None;
    for relay in relays {
        match publish_one(relay, event) {
            Ok(()) => ok += 1,
            Err(err) => last_err = Some(format!("{relay}: {err}")),
        }
    }
    if ok == 0 {
        return Err(last_err.unwrap_or_else(|| "no relays configured".into()));
    }
    Ok(ok)
}

fn publish_one(relay: &str, event: &Event) -> Result<(), String> {
    let (tls, host, port, path) = parse_ws_url(relay.trim())?;
    if tls {
        publish_wss(host, port, &path, event)
    } else {
        let stream = TcpStream::connect((host.as_str(), port)).map_err(|e| e.to_string())?;
        stream.set_read_timeout(Some(Duration::from_secs(12))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(12))).ok();
        publish_ws_stream(stream, &host, &path, event)
    }
}

fn publish_wss(host: String, port: u16, path: &str, event: &Event) -> Result<(), String> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let config = ClientConfig::builder().with_root_certificates(roots).with_no_client_auth();
    let server_name = ServerName::try_from(host.clone()).map_err(|_| "bad host")?;
    let conn = ClientConnection::new(Arc::new(config), server_name).map_err(|e| e.to_string())?;
    let tcp = TcpStream::connect((host.as_str(), port)).map_err(|e| e.to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(12))).ok();
    tcp.set_write_timeout(Some(Duration::from_secs(12))).ok();
    let tls = StreamOwned::new(conn, tcp);
    publish_ws_stream(tls, &host, path, event)
}

fn publish_ws_stream<S: Read + Write>(mut stream: S, host: &str, path: &str, event: &Event) -> Result<(), String> {
    let key = base64_key();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
    let head = String::from_utf8_lossy(&buf[..n]);
    if !head.starts_with("HTTP/1.1 101") && !head.starts_with("HTTP/1.0 101") {
        return Err(format!("websocket upgrade failed: {}", head.lines().next().unwrap_or("")));
    }
    // Consume any leftover bytes after the HTTP headers in this first read by
    // only treating subsequent framed reads as relay messages.
    let payload = serde_json::to_vec(&json!(["EVENT", event.to_json()])).map_err(|e| e.to_string())?;
    write_ws_frame(&mut stream, &payload)?;
    for _ in 0..8 {
        let frame = read_ws_frame(&mut stream)?;
        if frame.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&frame) {
            if value.as_array().and_then(|a| a.first()).and_then(|v| v.as_str()) == Some("OK") {
                let accepted = value.as_array().and_then(|a| a.get(2)).and_then(|v| v.as_bool()).unwrap_or(false);
                if accepted {
                    return Ok(());
                }
                let msg = value.as_array().and_then(|a| a.get(3)).and_then(|v| v.as_str()).unwrap_or("rejected");
                return Err(msg.into());
            }
        }
    }
    Err("relay did not acknowledge EVENT".into())
}

fn parse_ws_url(url: &str) -> Result<(bool, String, u16, String), String> {
    if let Some(rest) = url.strip_prefix("wss://") {
        let (hostport, path) = split_host_path(rest);
        let (host, port) = split_host_port(hostport, 443)?;
        Ok((true, host, port, path))
    } else if let Some(rest) = url.strip_prefix("ws://") {
        let (hostport, path) = split_host_path(rest);
        let (host, port) = split_host_port(hostport, 80)?;
        Ok((false, host, port, path))
    } else {
        Err("relay must be ws:// or wss://".into())
    }
}

fn split_host_path(rest: &str) -> (&str, String) {
    if let Some((host, path)) = rest.split_once('/') {
        (host, format!("/{path}"))
    } else {
        (rest, "/".into())
    }
}

fn split_host_port(hostport: &str, default: u16) -> Result<(String, u16), String> {
    if let Some((host, port)) = hostport.rsplit_once(':') {
        if !port.chars().all(|c| c.is_ascii_digit()) {
            return Ok((hostport.to_string(), default));
        }
        let port: u16 = port.parse().map_err(|_| "bad relay port")?;
        Ok((host.to_string(), port))
    } else {
        Ok((hostport.to_string(), default))
    }
}

fn base64_key() -> String {
    let mut raw = [0u8; 16];
    getrandom_fill(&mut raw);
    base64_encode(&raw)
}

fn getrandom_fill(buf: &mut [u8]) {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    SystemTime::now().hash(&mut hasher);
    std::thread::current().id().hash(&mut hasher);
    let mut state = hasher.finish();
    for byte in buf.iter_mut() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        *byte = (state >> 33) as u8;
    }
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let mut n = (chunk[0] as u32) << 16;
        if chunk.len() > 1 {
            n |= (chunk[1] as u32) << 8;
        }
        if chunk.len() > 2 {
            n |= chunk[2] as u32;
        }
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn write_ws_frame<W: Write>(stream: &mut W, payload: &[u8]) -> Result<(), String> {
    let mut header = Vec::new();
    header.push(0x81);
    let mask = [1u8, 2, 3, 4];
    if payload.len() < 126 {
        header.push(0x80 | payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        header.push(0x80 | 126);
        header.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        return Err("event too large for relay frame".into());
    }
    header.extend_from_slice(&mask);
    let mut masked = payload.to_vec();
    for (i, b) in masked.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    stream.write_all(&header).map_err(|e| e.to_string())?;
    stream.write_all(&masked).map_err(|e| e.to_string())?;
    Ok(())
}

fn read_ws_frame<R: Read>(stream: &mut R) -> Result<Vec<u8>, String> {
    let mut hdr = [0u8; 2];
    stream.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    let masked = hdr[1] & 0x80 != 0;
    let mut len = (hdr[1] & 0x7f) as usize;
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext).map_err(|e| e.to_string())?;
        len = u16::from_be_bytes(ext) as usize;
    } else if len == 127 {
        return Err("oversized relay frame".into());
    }
    let mask = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).map_err(|e| e.to_string())?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut payload).map_err(|e| e.to_string())?;
    }
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::{fixture_catalog, fixture_store_keys};

    #[test]
    fn settings_json_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = NostrSettings::default();
        settings.enabled = true;
        settings.relays = vec!["ws://127.0.0.1:7777".into()];
        write_settings(dir.path(), &settings).unwrap();
        let loaded = read_settings(dir.path());
        assert!(loaded.enabled);
        assert_eq!(loaded.relays, settings.relays);
    }

    #[test]
    fn listing_event_json_round_trip() {
        let catalog = fixture_catalog();
        let listing = &catalog.listings[0];
        let secret = fixture_store_keys(&listing.seller).unwrap().store;
        let event = listing_event(listing, &secret, default_gateway_origin(), Some(1_700_000_000)).unwrap();
        let json = event.to_json();
        let parsed = Event::from_json(&json).unwrap();
        parsed.verify().unwrap();
        assert_eq!(parsed.kind, KIND_LISTING);
    }
}
