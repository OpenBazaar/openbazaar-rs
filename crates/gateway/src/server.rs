//! Minimal HTTP/1.1 server for the clearnet storefront gateway.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::browse::HomeQuery;
use crate::catalog::CatalogCache;
use crate::checkout::{
    create_guest_order, default_payment_rail, guest_order_status, listing_checkout_json_for,
    payment_qr_svg, store_payment_rails_for, validate_checkout_selection, validate_payment_rail_for,
};
use crate::deep_link::{deep_link_listing, deep_link_store};
use crate::html::{
    render_checkout, render_checkout_with_fiat, render_home, render_listing_for, render_listing_with_coins,
    render_mock_fiat_checkout, render_not_found, render_store,
};
use crate::slug::listing_slug;
use crate::verify::to_hex;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const SECURITY: &str = "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; font-src 'self'; script-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'\r\n";

/// Serve until `stop` is set (or forever when `stop` is never set).
pub fn serve(cache: CatalogCache, stop: Option<Arc<AtomicBool>>) -> std::io::Result<()> {
    let listener = TcpListener::bind(&cache.config().listen)?;
    listener.set_nonblocking(false)?;
    eprintln!(
        "ob-gateway listening on http://{} (node {}, origin {})",
        cache.config().listen,
        cache.config().node_url,
        cache.config().public_origin
    );
    cache.start_background();
    loop {
        if stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        match listener.accept() {
            Ok((stream, addr)) => {
                let cache = cache.clone();
                let peer_ip = addr.ip().to_string();
                std::thread::spawn(move || {
                    let _ = handle_client(stream, &cache, &peer_ip);
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

/// Handle a single accepted connection (for tests).
pub fn serve_once(stream: TcpStream, cache: &CatalogCache) -> std::io::Result<()> {
    handle_client(stream, cache, "127.0.0.1")
}

fn handle_client(mut stream: TcpStream, cache: &CatalogCache, peer_ip: &str) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let mut buf = Vec::with_capacity(MAX_HEAD);
    let mut chunk = [0u8; 4096];
    let mut head_end = None;
    while buf.len() < MAX_HEAD {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            head_end = Some(pos);
            break;
        }
    }
    let Some(head_end) = head_end else {
        let response = json_error("400 Bad Request", "Incomplete request.");
        stream.write_all(&response)?;
        return Ok(());
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let content_length = header_value(&head, "Content-Length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    if content_length > MAX_BODY {
        let response = json_error("413 Content Too Large", "Request body is too large.");
        stream.write_all(&response)?;
        return Ok(());
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < content_length {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_BODY {
            let response = json_error("413 Content Too Large", "Request body is too large.");
            stream.write_all(&response)?;
            return Ok(());
        }
    }
    if body.len() > content_length {
        body.truncate(content_length);
    }
    let request_line = head.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let (path, query) = split_target(target);
    let client_ip = header_value(&head, "X-Forwarded-For")
        .map(|v| v.split(',').next().unwrap_or(v).trim())
        .filter(|v| !v.is_empty())
        .unwrap_or(peer_ip);
    let sig = header_value(&head, "X-OB-Fiat-Signature");
    let accept = header_value(&head, "Accept").unwrap_or("");
    let response = route_with_headers(method, path, query, &body, cache, client_ip, sig, accept);
    stream.write_all(&response)?;
    Ok(())
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case(name) {
                return Some(v.trim());
            }
        }
    }
    None
}

fn split_target(target: &str) -> (&str, &str) {
    match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    }
}

#[allow(dead_code)]
fn route(method: &str, path: &str, query: &str, body: &[u8], cache: &CatalogCache, client_ip: &str) -> Vec<u8> {
    route_with_headers(method, path, query, body, cache, client_ip, None, "")
}

fn route_with_headers(
    method: &str,
    path: &str,
    query: &str,
    body: &[u8],
    cache: &CatalogCache,
    client_ip: &str,
    fiat_signature: Option<&str>,
    accept: &str,
) -> Vec<u8> {
    if method == "OPTIONS" {
        return response("204 No Content", "text/plain", b"", true);
    }
    let origin = cache.config().public_origin.clone();
    if method == "POST" {
        return route_post_with_headers(path, body, cache, &origin, client_ip, fiat_signature, accept);
    }
    if method != "GET" && method != "HEAD" {
        return json_error("405 Method Not Allowed", "Method not supported.");
    }
    match path {
        "/" | "/index.html" => {
            let stores = cache.stores();
            let home = HomeQuery::parse(query);
            html_response(&render_home(
                &origin,
                &stores,
                &home,
                &cache.config().network,
            ))
        }
        "/robots.txt" => response("200 OK", "text/plain; charset=utf-8", crate::seo::robots(&origin).as_bytes(), false),
        "/sitemap.xml" => sitemap_response(&origin, cache, None),
        path if path.starts_with("/sitemap-") && path.ends_with(".xml") => {
            let number = &path["/sitemap-".len()..path.len() - ".xml".len()];
            match number.parse::<usize>() {
                Ok(n) => sitemap_response(&origin, cache, Some(n)),
                Err(_) => html_not_found(&origin),
            }
        }
        "/assets/fonts/instrument-sans-latin-v4.woff2" => bytes_response(
            "200 OK",
            "font/woff2",
            include_bytes!("../assets/fonts/instrument-sans-latin.woff2"),
            true,
        ),
        "/assets/fonts/instrument-sans-latin-ext-v4.woff2" => bytes_response(
            "200 OK",
            "font/woff2",
            include_bytes!("../assets/fonts/instrument-sans-latin-ext.woff2"),
            true,
        ),
        "/health" | "/api/health" => json_ok(&json!({ "ok": true, "stores": cache.stores().len() })),
        "/brand/ob-mark.svg" => bytes_response(
            "200 OK",
            "image/svg+xml; charset=utf-8",
            include_bytes!("../assets/ob-mark.svg"),
            true,
        ),
        "/assets/checkout.js" => bytes_response(
            "200 OK",
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/checkout.js"),
            true,
        ),
        "/assets/deeplink.js" => bytes_response(
            "200 OK",
            "application/javascript; charset=utf-8",
            include_bytes!("../assets/deeplink.js"),
            true,
        ),
        "/api/stores" => {
            let stores: Vec<Value> = cache
                .stores()
                .iter()
                .map(|s| {
                    json!({
                        "storeId": s.store_id_hex(),
                        "name": s.store.name,
                        "region": s.store.region,
                        "listingCount": s.listings.len(),
                        "url": format!("{}/store/{}", origin.trim_end_matches('/'), s.store_id_hex()),
                        "deepLink": deep_link_store(&s.store_id_hex()),
                    })
                })
                .collect();
            json_ok(&json!({ "stores": stores }))
        }
        path if path.starts_with("/media/") => {
            let hash = &path["/media/".len()..];
            match cache.media(hash) {
                Some((bytes, content_type)) => bytes_response("200 OK", &content_type, &bytes, true),
                None => json_error("404 Not Found", "Media not found."),
            }
        }
        "/api/fiat-checkout/config" => {
            let mgr = cache.fiat_checkout();
            json_ok(&json!({
                "enabled": mgr.is_enabled(),
                "provider": mgr.config().provider,
                "isMock": mgr.is_enabled() && mgr.config().provider.eq_ignore_ascii_case("mock"),
            }))
        }
        path if path.starts_with("/api/fiat-checkout/session/") => {
            let mgr = cache.fiat_checkout();
            if !mgr.is_enabled() {
                return json_error("404 Not Found", "Hosted fiat checkout is not enabled.");
            }
            let sid = &path["/api/fiat-checkout/session/".len()..];
            match mgr.get_session(sid) {
                Some(session) => {
                    let (st, node_val) = guest_order_status(cache, &session.order_token, false);
                    let synced = if st == 200 {
                        mgr.sync_with_node_status(&session.order_token, &node_val)
                            .unwrap_or(session)
                    } else {
                        session
                    };
                    json_ok(&synced.to_public_json())
                }
                None => json_error("404 Not Found", "Fiat checkout session not found."),
            }
        }
        path if path.starts_with("/fiat-checkout/mock/") => {
            let mgr = cache.fiat_checkout();
            if !mgr.is_enabled() || !mgr.config().provider.eq_ignore_ascii_case("mock") {
                return html_response(&render_not_found(&origin, "Hosted fiat checkout is not enabled."));
            }
            let sid = &path["/fiat-checkout/mock/".len()..];
            match mgr.get_session(sid) {
                Some(session) => html_response(&render_mock_fiat_checkout(&origin, &session)),
                None => html_response(&render_not_found(&origin, "Mock checkout session not found.")),
            }
        }
        path if path.starts_with("/api/checkout/") => {
            let token = &path["/api/checkout/".len()..];
            // Polls may request a short seller refresh; HTML never blocks on Tor.
            let refresh = query.split('&').any(|p| matches!(p, "refresh=1" | "refresh=true"));
            let (status, mut value) = guest_order_status(cache, token, refresh);
            if status == 200 && cache.fiat_checkout().is_enabled() {
                if let Some(session) = cache.fiat_checkout().sync_with_node_status(token, &value) {
                    if let Some(obj) = value.as_object_mut() {
                        obj.insert("fiatCheckout".into(), session.to_public_json());
                    }
                }
            }
            json_status(status, &value)
        }
        path if path.starts_with("/checkout/") => {
            let token = &path["/checkout/".len()..];
            // Cache-only: payment address/amount already saved at order creation.
            let (status, value) = guest_order_status(cache, token, false);
            if status == 200 {
                let uri = value["uri"]
                    .as_str()
                    .filter(|u| !u.is_empty())
                    .or_else(|| value["bip21"].as_str())
                    .unwrap_or("");
                let qr = payment_qr_svg(uri);
                let prefer_fiat = query.split('&').any(|p| matches!(p, "pay=fiat" | "pay=card"));
                if cache.fiat_checkout().is_enabled() {
                    let session = cache.fiat_checkout().sync_with_node_status(token, &value);
                    let preview = if session.is_none() {
                        cache.fiat_checkout().preview_quote(&value, None).ok()
                    } else {
                        None
                    };
                    html_response(&render_checkout_with_fiat(
                        &origin,
                        &value,
                        &qr,
                        prefer_fiat,
                        preview.as_ref(),
                        session.as_ref(),
                    ))
                } else {
                    html_response(&render_checkout(&origin, &value, &qr, prefer_fiat))
                }
            } else {
                let msg = value["error"].as_str().unwrap_or("Checkout not found.");
                html_response(&render_not_found(&origin, msg))
            }
        }
        path if path.starts_with("/api/store/") => api_store(path, cache, &origin),
        path if path.starts_with("/store/") => html_store(path, cache, &origin),
        _ => html_response(&render_not_found(&origin, "That page is not on this gateway.")),
    }
}

fn route_post_with_headers(
    path: &str,
    body: &[u8],
    cache: &CatalogCache,
    origin: &str,
    client_ip: &str,
    fiat_signature: Option<&str>,
    accept: &str,
) -> Vec<u8> {
    if path.starts_with("/api/fiat-checkout/") || path.starts_with("/fiat-checkout/mock/") {
        return route_fiat_post(path, body, cache, origin, client_ip, fiat_signature, accept);
    }
    route_post(path, body, cache, origin, client_ip)
}

fn wants_json(body: &[u8], accept: &str) -> bool {
    accept.contains("application/json")
        || body
            .iter()
            .find(|b| !b.is_ascii_whitespace())
            .is_some_and(|&b| b == b'{')
}

fn route_fiat_post(
    path: &str,
    body: &[u8],
    cache: &CatalogCache,
    origin: &str,
    client_ip: &str,
    fiat_signature: Option<&str>,
    accept: &str,
) -> Vec<u8> {
    let mgr = cache.fiat_checkout();
    if !mgr.is_enabled() {
        return json_error("404 Not Found", "Hosted fiat checkout is not enabled.");
    }
    if path == "/api/fiat-checkout/webhook" {
        return match mgr.handle_webhook(body, fiat_signature) {
            Ok((session, duplicate)) => json_ok(&json!({
                "ok": true,
                "duplicate": duplicate,
                "session": session.to_public_json(),
            })),
            Err(err) => json_status(err.http_status(), &json!({ "error": err.message() })),
        };
    }
    if path == "/api/fiat-checkout/quote" {
        let form = parse_form_or_json(body);
        let Some(token) = form_str(&form, "orderToken") else {
            return json_error("400 Bad Request", "orderToken is required.");
        };
        let (st, order) = guest_order_status(cache, token, false);
        if st != 200 {
            return json_status(st, &order);
        }
        return match mgr.preview_quote(&order, form_str(&form, "currency")) {
            Ok(quote) => json_ok(&serde_json::to_value(&quote).unwrap_or_else(|_| json!({}))),
            Err(err) => json_status(err.http_status(), &json!({ "error": err.message() })),
        };
    }
    if path == "/api/fiat-checkout/session" {
        let form = parse_form_or_json(body);
        let Some(token) = form_str(&form, "orderToken") else {
            return json_error("400 Bad Request", "orderToken is required.");
        };
        let (st, order) = guest_order_status(cache, token, false);
        if st != 200 {
            return json_status(st, &order);
        }
        return match mgr.create_session(&order, origin, client_ip, form_str(&form, "currency")) {
            Ok(session) => {
                if wants_json(body, accept) {
                    json_ok(&session.to_public_json())
                } else {
                    redirect(&session.hosted_url)
                }
            }
            Err(err) => json_status(err.http_status(), &json!({ "error": err.message() })),
        };
    }
    if let Some(rest) = path.strip_prefix("/api/fiat-checkout/session/") {
        if let Some(sid) = rest.strip_suffix("/refund") {
            let form = parse_form_or_json(body);
            let reason = form_str(&form, "reason").unwrap_or("Order refund");
            return match mgr.request_refund(sid, reason) {
                Ok(session) => {
                    if wants_json(body, accept) {
                        json_ok(&session.to_public_json())
                    } else {
                        redirect(&session.return_url)
                    }
                }
                Err(err) => json_status(err.http_status(), &json!({ "error": err.message() })),
            };
        }
    }
    if let Some(sid) = path.strip_prefix("/fiat-checkout/mock/") {
        let form = parse_form_or_json(body);
        let action = form_str(&form, "action").unwrap_or("");
        return match mgr.execute_mock_action(sid, action) {
            Ok(session) => {
                if wants_json(body, accept) {
                    json_ok(&session.to_public_json())
                } else if action == "cancel" {
                    redirect(&session.cancel_url)
                } else {
                    redirect(&session.return_url)
                }
            }
            Err(err) => json_status(err.http_status(), &json!({ "error": err.message() })),
        };
    }
    json_error("404 Not Found", "Unknown fiat checkout endpoint.")
}

fn route_post(path: &str, body: &[u8], cache: &CatalogCache, origin: &str, client_ip: &str) -> Vec<u8> {
    // /store/<id>/listing/<needle>/checkout
    let Some(rest) = path.strip_prefix("/store/") else {
        return json_error("405 Method Not Allowed", "POST is only supported for checkout.");
    };
    let mut parts = rest.split('/');
    let Some(store_id) = parts.next() else {
        return json_error("404 Not Found", "Store not found.");
    };
    if parts.next() != Some("listing") {
        return json_error("404 Not Found", "Listing not found.");
    }
    let Some(needle) = parts.next() else {
        return json_error("404 Not Found", "Listing not found.");
    };
    if parts.next() != Some("checkout") || parts.next().is_some() {
        return json_error("404 Not Found", "Unknown path.");
    }
    let Some(store) = cache.store(store_id) else {
        return html_response(&render_not_found(origin, "Store not found or failed verification."));
    };
    let Some(entry) = store.find_listing(needle) else {
        return html_response(&render_not_found(origin, "Listing not found."));
    };

    let form = parse_form_or_json(body);
    let mut payload = json!({
        "storeId": store.store_id_hex(),
        "listingHash": to_hex(&entry.hash),
        "quantity": form_u64(&form, "quantity").unwrap_or(1),
    });
    if let Some(v) = form_str(&form, "variant") {
        payload["variant"] = json!(v);
    }
    if let Some(v) = form_str(&form, "service") {
        if v == "pickup" {
            payload["service"] = json!("pickup");
        } else if let Ok(n) = v.parse::<u64>() {
            payload["service"] = json!(n);
        } else {
            payload["service"] = json!(v);
        }
    }
    if let Some(v) = form_str(&form, "email") {
        payload["email"] = json!(v);
    }
    if let Some(v) = form_str(&form, "note") {
        payload["note"] = json!(v);
    }
    let coins = cache.coins();
    let form_rail = form_str(&form, "rail")
        .filter(|rail| !rail.is_empty())
        .or_else(|| default_payment_rail(&store.store, coins))
        .unwrap_or("btc");
    let prefer_fiat = form_rail.eq_ignore_ascii_case("fiat") || form_rail.eq_ignore_ascii_case("card");
    // Card / Apple Pay is a Bitcoin order; the checkout page opens fiat on-ramps.
    let rail = if prefer_fiat { "btc" } else { form_rail };
    payload["rail"] = json!(rail);
    payload["shipTo"] = json!({
        "name": form_str(&form, "name").unwrap_or(""),
        "street": form_str(&form, "street").unwrap_or(""),
        "street2": form_str(&form, "street2").unwrap_or(""),
        "city": form_str(&form, "city").unwrap_or(""),
        "region": form_str(&form, "region").unwrap_or(""),
        "postalCode": form_str(&form, "postalCode").unwrap_or(""),
        "country": form_str(&form, "country").unwrap_or(""),
    });

    if let Err(msg) = validate_payment_rail_for(&store.store, form_rail, coins) {
        return html_response(&render_listing_with_coins(origin, &store, entry, Some(&msg), coins));
    }
    if let Err(msg) = validate_checkout_selection(&entry.listing, &payload) {
        return html_response(&render_listing_with_coins(origin, &store, entry, Some(&msg), coins));
    }

    let (status, value) = create_guest_order(cache, &payload, client_ip);
    if status == 200 {
        if let Some(token) = value["token"].as_str() {
            let loc = if prefer_fiat {
                format!("/checkout/{token}?pay=fiat")
            } else {
                format!("/checkout/{token}")
            };
            return redirect(&loc);
        }
    }
    let msg = value["error"]
        .as_str()
        .unwrap_or("Checkout failed. Please try again.");
    html_response(&render_listing_with_coins(origin, &store, entry, Some(msg), coins))
}

fn parse_form_or_json(body: &[u8]) -> Value {
    if body.is_empty() {
        return json!({});
    }
    if let Ok(v) = serde_json::from_slice::<Value>(body) {
        return v;
    }
    let text = String::from_utf8_lossy(body);
    let mut map = serde_json::Map::new();
    for pair in text.split('&') {
        let mut it = pair.splitn(2, '=');
        let key = percent_decode(it.next().unwrap_or(""));
        let val = percent_decode(it.next().unwrap_or(""));
        if !key.is_empty() {
            map.insert(key, json!(val));
        }
    }
    Value::Object(map)
}

fn percent_decode(input: &str) -> String {
    let input = input.replace('+', " ");
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(a), Some(b)) = (from_hex_nibble(bytes[i + 1]), from_hex_nibble(bytes[i + 2])) {
                out.push((a << 4) | b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn from_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn form_str<'a>(form: &'a Value, key: &str) -> Option<&'a str> {
    form.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

fn form_u64(form: &Value, key: &str) -> Option<u64> {
    form
        .get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
}

fn api_store(path: &str, cache: &CatalogCache, origin: &str) -> Vec<u8> {
    let rest = &path["/api/store/".len()..];
    let mut parts = rest.split('/');
    let Some(store_id) = parts.next() else {
        return json_error("404 Not Found", "Store not found.");
    };
    let Some(store) = cache.store(store_id) else {
        return json_error("404 Not Found", "Store not found or failed verification.");
    };
    match parts.next() {
        None | Some("") => json_ok(&store_json(&store, origin)),
        Some("listing") => {
            let Some(needle) = parts.next() else {
                return json_error("404 Not Found", "Listing not found.");
            };
            let Some(entry) = store.find_listing(needle) else {
                return json_error("404 Not Found", "Listing not found.");
            };
            json_ok(&listing_json(&store, entry, origin, cache.coins()))
        }
        _ => json_error("404 Not Found", "Unknown API path."),
    }
}

fn html_store(path: &str, cache: &CatalogCache, origin: &str) -> Vec<u8> {
    let rest = &path["/store/".len()..];
    let mut parts = rest.split('/');
    let Some(store_id) = parts.next() else {
        return html_response(&render_not_found(origin, "Store not found."));
    };
    let Some(store) = cache.store(store_id) else {
        return html_response(&render_not_found(origin, "Store not found or failed verification."));
    };
    match parts.next() {
        None | Some("") => html_response(&render_store(origin, &store)),
        Some("listing") => {
            let Some(needle) = parts.next() else {
                return html_response(&render_not_found(origin, "Listing not found."));
            };
            match store.find_listing(needle) {
                Some(entry) => html_response(&render_listing_for(origin, &store, entry, cache.coins())),
                None => html_response(&render_not_found(origin, "Listing not found.")),
            }
        }
        _ => html_response(&render_not_found(origin, "Page not found.")),
    }
}

fn store_json(store: &crate::catalog::VerifiedStore, origin: &str) -> Value {
    let id = store.store_id_hex();
    let listings: Vec<Value> = store
        .listings
        .iter()
        .map(|entry| {
            let slug = listing_slug(&entry.listing, &entry.hash);
            json!({
                "hash": to_hex(&entry.hash),
                "id": entry.listing.id().map(|id| id.to_hex()),
                "slug": slug,
                "title": entry.listing.title,
                "priceSats": entry.listing.price_sats,
                "url": format!("{}/store/{}/listing/{}", origin.trim_end_matches('/'), id, listing_slug(&entry.listing, &entry.hash)),
                "deepLink": deep_link_listing(&id, &listing_slug(&entry.listing, &entry.hash)),
            })
        })
        .collect();
    json!({
        "storeId": id,
        "name": store.store.name,
        "region": store.store.region,
        "tagline": store.store.details.as_ref().map(|d| d.profile.tagline.clone()).unwrap_or_default(),
        "about": store.store.details.as_ref().map(|d| d.profile.about.clone()).unwrap_or_default(),
        "url": format!("{}/store/{id}", origin.trim_end_matches('/')),
        "deepLink": deep_link_store(&id),
        "listings": listings,
    })
}

fn listing_json(store: &crate::catalog::VerifiedStore, entry: &crate::catalog::VerifiedListing, origin: &str, coins: crate::checkout::NodeCoins) -> Value {
    let id = store.store_id_hex();
    let slug = listing_slug(&entry.listing, &entry.hash);
    json!({
        "storeId": id,
        "storeName": store.store.name,
        "hash": to_hex(&entry.hash),
        "id": entry.listing.id().map(|id| id.to_hex()),
        "slug": slug,
        "title": entry.listing.title,
        "description": entry.listing.description,
        "priceSats": entry.listing.price_sats,
        "category": entry.listing.category,
        "images": entry.listing.details.as_ref().map(|d| d.images.iter().map(|h| to_hex(h)).collect::<Vec<_>>()).unwrap_or_default(),
        "commerce": listing_checkout_json_for(&store.store, &entry.listing, coins),
        "paymentRails": store_payment_rails_for(&store.store, coins),
        "url": format!("{}/store/{id}/listing/{slug}", origin.trim_end_matches('/')),
        "deepLink": deep_link_listing(&id, &slug),
    })
}

fn sitemap_response(origin: &str, cache: &CatalogCache, page: Option<usize>) -> Vec<u8> {
    match crate::seo::sitemap(origin, &cache.stores(), page) {
        Some(xml) => response("200 OK", "application/xml; charset=utf-8", xml.as_bytes(), false),
        None => html_not_found(origin),
    }
}

fn html_not_found(origin: &str) -> Vec<u8> {
    response(
        "404 Not Found",
        "text/html; charset=utf-8",
        render_not_found(origin, "That page is not on this gateway.").as_bytes(),
        false,
    )
}

fn html_response(body: &str) -> Vec<u8> {
    response("200 OK", "text/html; charset=utf-8", body.as_bytes(), false)
}

fn redirect(location: &str) -> Vec<u8> {
    let header = format!(
        "HTTP/1.1 303 See Other\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\nCache-Control: no-store\r\n{SECURITY}\r\n"
    );
    header.into_bytes()
}

fn json_ok(value: &Value) -> Vec<u8> {
    let body = serde_json::to_vec_pretty(value).unwrap_or_else(|_| b"{}".to_vec());
    response("200 OK", "application/json", &body, true)
}

fn json_status(status: u16, value: &Value) -> Vec<u8> {
    let line = match status {
        200 => "200 OK",
        401 => "401 Unauthorized",
        404 => "404 Not Found",
        410 => "410 Gone",
        429 => "429 Too Many Requests",
        503 => "503 Service Unavailable",
        _ if (400..500).contains(&status) => "400 Bad Request",
        _ => "502 Bad Gateway",
    };
    let body = serde_json::to_vec_pretty(value).unwrap_or_default();
    response(line, "application/json", &body, true)
}

fn json_error(status: &str, message: &str) -> Vec<u8> {
    let body = serde_json::to_vec_pretty(&json!({ "error": message })).unwrap_or_default();
    response(status, "application/json", &body, true)
}

fn bytes_response(status: &str, content_type: &str, body: &[u8], cache_forever: bool) -> Vec<u8> {
    let cache = if cache_forever {
        "Cache-Control: public, max-age=31536000, immutable\r\n"
    } else {
        "Cache-Control: no-store\r\n"
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{cache}{SECURITY}Access-Control-Allow-Origin: *\r\n\r\n",
        body.len()
    );
    let mut out = header.into_bytes();
    out.extend_from_slice(body);
    out
}

fn response(status: &str, content_type: &str, body: &[u8], cors: bool) -> Vec<u8> {
    let cors_h = if cors { "Access-Control-Allow-Origin: *\r\n" } else { "" };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n{SECURITY}{cors_h}\r\n",
        body.len()
    );
    let mut out = header.into_bytes();
    out.extend_from_slice(body);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{GatewayConfig, VerifiedListing, VerifiedStore};
    use openbazaar_protocol::fixture_catalog;

    fn test_cache(stores: Vec<VerifiedStore>) -> CatalogCache {
        let cache = CatalogCache::new(GatewayConfig {
            node_url: "http://127.0.0.1:9".into(),
            public_origin: "https://shop.openbazaar.org".into(),
            refresh: Duration::from_secs(3600),
            listen: "127.0.0.1:0".into(),
            network: "mainnet".into(),
            media_dir: None,
            fiat_checkout: crate::fiat_checkout::FiatCheckoutConfig::default(),
        });
        cache.replace(stores);
        cache
    }

    fn fixture_stores() -> Vec<VerifiedStore> {
        let catalog = fixture_catalog();
        catalog
            .stores
            .iter()
            .map(|store| {
                let listings = catalog
                    .listings
                    .iter()
                    .filter(|l| l.store_id == store.id)
                    .map(|l| VerifiedListing {
                        listing: l.clone(),
                        hash: *l.content_hash().unwrap().as_bytes(),
                    })
                    .collect();
                VerifiedStore {
                    store: store.clone(),
                    listings,
                }
            })
            .collect()
    }

    #[test]
    fn serves_verified_store_html_and_api() {
        let stores = fixture_stores();
        let id = stores[0].store_id_hex();
        let name = stores[0].store.name.clone();
        let cache = test_cache(stores);

        let html = String::from_utf8(route("GET", &format!("/store/{id}"), "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(html.contains("200 OK"));
        assert!(html.contains(&name));
        assert!(html.contains("og:title"));
        assert!(html.contains("openbazaar://store/"));

        let api = String::from_utf8(route("GET", &format!("/api/store/{id}"), "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(api.contains("200 OK"));
        assert!(api.contains(&id));
        assert!(api.contains("deepLink"));
    }

    #[test]
    fn listing_page_includes_buy_with_bitcoin() {
        let stores = fixture_stores();
        let store = &stores[0];
        let id = store.store_id_hex();
        let entry = &store.listings[0];
        let slug = listing_slug(&entry.listing, &entry.hash);
        let cache = test_cache(stores.clone());
        let html = String::from_utf8(route(
            "GET",
            &format!("/store/{id}/listing/{slug}"),
            "",
            b"",
            &cache,
            "127.0.0.1",
        ))
        .unwrap();
        assert!(html.contains("Buy with Bitcoin"));
        assert!(html.contains("ob-checkout"));
        assert!(html.contains("/assets/checkout.js"));
        assert!(html.contains("Open in OpenBazaar"));
        assert!(html.contains("position: static") || html.contains("@media (max-width: 720px)"));
    }

    #[test]
    fn listing_api_includes_commerce() {
        let stores = fixture_stores();
        let store = &stores[0];
        let id = store.store_id_hex();
        let entry = &store.listings[0];
        let slug = listing_slug(&entry.listing, &entry.hash);
        let cache = test_cache(stores);
        let api = String::from_utf8(route(
            "GET",
            &format!("/api/store/{id}/listing/{slug}"),
            "",
            b"",
            &cache,
            "127.0.0.1",
        ))
        .unwrap();
        assert!(api.contains("commerce"));
        assert!(api.contains("priceSats"));
    }

    #[test]
    fn checkout_js_served() {
        let cache = test_cache(vec![]);
        let js = String::from_utf8(route("GET", "/assets/checkout.js", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(js.contains("200 OK"));
        assert!(js.contains("Buy with Bitcoin") || js.contains("ob-checkout") || js.contains("formatSats"));
        assert!(js.contains("Placing order over Tor"));
        assert!(js.contains("Generating payment address"));
        assert!(js.contains("refresh=1"));
        assert!(js.contains("Copied!"));
        let deep = String::from_utf8(route("GET", "/assets/deeplink.js", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(deep.contains("200 OK"));
        assert!(deep.contains("visibilityState"));
        assert!(deep.contains("pagehide"));
        assert!(!deep.contains("hasFocus"));
    }

    #[test]
    fn checkout_html_requests_cache_only_status() {
        // Document the contract: HTML path uses refresh=false (instant cache).
        // (Cannot hit a live node here; assert the helper signature via unit call shape.)
        let cache = test_cache(vec![]);
        let started = std::time::Instant::now();
        let resp = String::from_utf8(route(
            "GET",
            &format!("/checkout/{}", "ab".repeat(32)),
            "",
            b"",
            &cache,
            "127.0.0.1",
        ))
        .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "unreachable-node checkout HTML must fail fast, not hang 45s"
        );
        assert!(resp.contains("404") || resp.contains("Not found") || resp.contains("503") || resp.contains("unreachable"));
    }

    #[test]
    fn checkout_validation_rejects_incomplete_address() {
        let stores = fixture_stores();
        let store = &stores[0];
        let id = store.store_id_hex();
        let entry = store
            .listings
            .iter()
            .find(|l| l.listing.kind == openbazaar_protocol::ListingKind::Physical)
            .unwrap();
        let hash = to_hex(&entry.hash);
        let cache = test_cache(stores);
        let body = "quantity=1&name=Ada&street=&city=Portland&region=OR&postalCode=97202";
        let resp = String::from_utf8(route(
            "POST",
            &format!("/store/{id}/listing/{hash}/checkout"),
            "",
            body.as_bytes(),
            &cache,
            "203.0.113.50",
        ))
        .unwrap();
        assert!(resp.contains("200 OK"));
        assert!(resp.contains("Enter the full name") || resp.contains("role=\"alert\""));
    }

    #[test]
    fn status_api_rejects_bad_token() {
        let cache = test_cache(vec![]);
        let resp = String::from_utf8(route("GET", "/api/checkout/not-hex", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(resp.contains("404"));
    }

    #[test]
    fn home_supports_search_category_stores_and_empty() {
        let catalog = fixture_catalog();
        let stores = fixture_stores();
        let cache = test_cache(stores);

        let home = String::from_utf8(route("GET", "/", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(home.contains("200 OK"));
        assert!(home.contains("Search marketplace"));
        assert!(home.contains("Mainnet"));
        assert!(home.contains("/brand/ob-mark.svg"));

        let search = String::from_utf8(route("GET", "/", "q=socks&category=Clothing", b"", &cache, "127.0.0.1")).unwrap();
        assert!(search.to_lowercase().contains("socks"));
        assert!(search.contains("Clothing"));

        let stores_view = String::from_utf8(route("GET", "/", "view=stores", b"", &cache, "127.0.0.1")).unwrap();
        assert!(stores_view.contains("Stores"));
        assert!(stores_view.contains(&catalog.stores[0].name));

        let xss = String::from_utf8(route(
            "GET",
            "/",
            "q=%3Cscript%3Ealert(1)%3C%2Fscript%3E",
            b"",
            &cache,
            "127.0.0.1",
        ))
        .unwrap();
        assert!(xss.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!xss.contains("<script>alert(1)</script>"));

        cache.replace(vec![]);
        let empty = String::from_utf8(route("GET", "/", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(empty.contains("No products yet"));
    }

    #[test]
    fn serves_robots_sitemap_and_self_hosted_fonts() {
        let mut stores = fixture_stores();
        let empty_id = stores[2].store_id_hex();
        stores[2].listings.clear();
        let cache = test_cache(stores.clone());

        let robots = String::from_utf8(route("GET", "/robots.txt", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(robots.starts_with("HTTP/1.1 200 OK"));
        assert!(robots.contains("Disallow: /checkout/"));
        assert!(robots.contains("Sitemap: https://shop.openbazaar.org/sitemap.xml"));

        let sitemap = String::from_utf8(route("GET", "/sitemap.xml", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(sitemap.starts_with("HTTP/1.1 200 OK"));
        assert!(sitemap.contains("Content-Type: application/xml"));
        assert!(sitemap.contains("<loc>https://shop.openbazaar.org/</loc>"));
        for store in &stores[..2] {
            let id = store.store_id_hex();
            assert!(sitemap.contains(&format!("<loc>https://shop.openbazaar.org/store/{id}</loc>")));
            for entry in &store.listings {
                let slug = listing_slug(&entry.listing, &entry.hash);
                assert!(sitemap.contains(&format!("<loc>https://shop.openbazaar.org/store/{id}/listing/{slug}</loc>")));
            }
        }
        assert!(!sitemap.contains(&empty_id));
        assert!(!sitemap.contains("/checkout/"));
        let missing = String::from_utf8(route("GET", "/sitemap-9.xml", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(missing.starts_with("HTTP/1.1 404"));

        for name in ["instrument-sans-latin-v4.woff2", "instrument-sans-latin-ext-v4.woff2"] {
            let font = route("GET", &format!("/assets/fonts/{name}"), "", b"", &cache, "127.0.0.1");
            let split = font.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let head = String::from_utf8_lossy(&font[..split]);
            assert!(head.starts_with("HTTP/1.1 200 OK"));
            assert!(head.contains("Content-Type: font/woff2"));
            assert_eq!(&font[split + 4..split + 8], b"wOF2");
        }

        let home = String::from_utf8(route("GET", "/", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(home.contains("font-src 'self'"));
        assert!(!home.contains("googleapis"));
        assert!(!home.contains("gstatic"));
    }

    #[test]
    fn simple_fiat_orders_recover_the_signed_listing_currency() {
        for (currency, total) in [("USD", 3400), ("EUR", 3400), ("GBP", 3400), ("JPY", 3400)] {
            let mut stores = fixture_stores();
            let store = &mut stores[0];
            let index = store.listings.iter().position(|e| e.listing.kind == openbazaar_protocol::ListingKind::Physical).unwrap();
            let entry = &mut store.listings[index];
            entry.listing.commerce = None;
            entry.listing.details = Some(openbazaar_protocol::ListingDetails {
                id: openbazaar_protocol::ListingId([3; 16]),
                images: vec![],
                price: Some(openbazaar_protocol::FiatPrice { currency: currency.into(), amount: 1500, shipping: 400 }),
            });
            let order = json!({
                "storeId": store.store_id_hex(),
                "listingHash": to_hex(&store.listings[index].hash),
                "quantity": 2,
                "shippingSats": 100,
                "quote": null
            });
            let cache = test_cache(stores);
            let mut recovered = order.clone();
            crate::checkout::fill_missing_fiat_quote(&cache, &mut recovered);
            assert_eq!(recovered["quote"], json!({"currency":currency,"items":3000,"shipping":400,"total":total}));

            let mut changed = order.clone();
            changed["listingHash"] = json!("00".repeat(32));
            crate::checkout::fill_missing_fiat_quote(&cache, &mut changed);
            assert!(changed["quote"].is_null());

            let mut existing = order.clone();
            existing["quote"] = json!({"currency":"GBP","total":99});
            crate::checkout::fill_missing_fiat_quote(&cache, &mut existing);
            assert_eq!(existing["quote"], json!({"currency":"GBP","total":99}));
        }
    }

    #[test]
    fn fiat_checkout_disabled_by_default_returns_404_and_config_false() {
        let cache = CatalogCache::new(GatewayConfig::default());
        let cfg = String::from_utf8(route("GET", "/api/fiat-checkout/config", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(cfg.starts_with("HTTP/1.1 200 OK"));
        let cfg_json: Value = serde_json::from_str(cfg.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(cfg_json["enabled"], json!(false));

        let quote = String::from_utf8(route("POST", "/api/fiat-checkout/quote", "", b"{}", &cache, "127.0.0.1")).unwrap();
        assert!(quote.starts_with("HTTP/1.1 404 Not Found"));

        let webhook = String::from_utf8(route("POST", "/api/fiat-checkout/webhook", "", b"{}", &cache, "127.0.0.1")).unwrap();
        assert!(webhook.starts_with("HTTP/1.1 404 Not Found"));

        let mock_page = String::from_utf8(route("GET", "/fiat-checkout/mock/msess_123", "", b"", &cache, "127.0.0.1")).unwrap();
        assert!(mock_page.contains("Not found"));
    }

    #[test]
    fn fiat_checkout_mock_webhook_rejects_forged_and_accepts_signed() {
        let mut config = GatewayConfig {
            public_origin: "http://127.0.0.1:8080".into(),
            ..GatewayConfig::default()
        };
        config.fiat_checkout = crate::fiat_checkout::FiatCheckoutConfig::mock_for_tests("whsec_srv_test");
        let cache = CatalogCache::new(config);

        let cfg = String::from_utf8(route("GET", "/api/fiat-checkout/config", "", b"", &cache, "127.0.0.1")).unwrap();
        let cfg_json: Value = serde_json::from_str(cfg.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(cfg_json["enabled"], json!(true));
        assert_eq!(cfg_json["isMock"], json!(true));

        let order = json!({
            "token": "tok_srv_1",
            "orderId": "ord_srv_1",
            "title": "Test Sneaker",
            "storeName": "Drop Shop",
            "rail": "btc",
            "address": "tb1qexample00000000000000000000000000000000",
            "paymentTarget": "tb1qexample00000000000000000000000000000000",
            "amountSats": 50_000,
            "status": "Awaiting payment",
            "quote": { "currency": "USD", "total": 5000, "rate": 100_000.0 }
        });
        let session = cache
            .fiat_checkout()
            .create_session(&order, "http://127.0.0.1:8080", "127.0.0.1", None)
            .unwrap();

        let mock_html = String::from_utf8(route(
            "GET",
            &format!("/fiat-checkout/mock/{}", session.session_id),
            "",
            b"",
            &cache,
            "127.0.0.1",
        ))
        .unwrap();
        assert!(mock_html.starts_with("HTTP/1.1 200 OK"));
        assert!(mock_html.contains("Mock Card / Apple Pay Checkout — Test Mode"));
        assert!(mock_html.contains("50000 sats"));

        let body = serde_json::to_vec(&json!({
            "eventId": "evt_srv_1",
            "sessionId": session.session_id,
            "kind": "paid",
            "receivedSats": 50_000,
            "txid": "tx_srv_paid"
        }))
        .unwrap();

        let forged = String::from_utf8(route_with_headers(
            "POST",
            "/api/fiat-checkout/webhook",
            "",
            &body,
            &cache,
            "127.0.0.1",
            Some("sha256=deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
            "application/json",
        ))
        .unwrap();
        assert!(forged.starts_with("HTTP/1.1 401 Unauthorized"));

        let sig = crate::fiat_checkout::sign_webhook_body("whsec_srv_test", &body);
        let ok = String::from_utf8(route_with_headers(
            "POST",
            "/api/fiat-checkout/webhook",
            "",
            &body,
            &cache,
            "127.0.0.1",
            Some(&sig),
            "application/json",
        ))
        .unwrap();
        assert!(ok.starts_with("HTTP/1.1 200 OK"));
        let ok_json: Value = serde_json::from_str(ok.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(ok_json["session"]["state"], json!("paid"));
    }
}
