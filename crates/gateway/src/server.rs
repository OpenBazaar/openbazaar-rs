//! Minimal HTTP/1.1 server for the clearnet storefront gateway.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use crate::browse::HomeQuery;
use crate::catalog::CatalogCache;
use crate::deep_link::{deep_link_listing, deep_link_store};
use crate::html::{render_home, render_listing, render_not_found, render_store};
use crate::slug::listing_slug;
use crate::verify::to_hex;

const MAX_HEAD: usize = 16 * 1024;
const SECURITY: &str = "X-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline' https://fonts.googleapis.com; font-src https://fonts.gstatic.com; base-uri 'none'; form-action 'self'; frame-ancestors 'none'\r\n";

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
    let _ = cache.refresh();
    loop {
        if stop.as_ref().is_some_and(|s| s.load(Ordering::Relaxed)) {
            break;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let cache = cache.clone();
                std::thread::spawn(move || {
                    let _ = handle_client(stream, &cache);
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
    handle_client(stream, cache)
}

fn handle_client(mut stream: TcpStream, cache: &CatalogCache) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let mut buf = vec![0u8; MAX_HEAD];
    let n = stream.read(&mut buf)?;
    if n == 0 {
        return Ok(());
    }
    let head = String::from_utf8_lossy(&buf[..n]);
    let request_line = head.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let (path, query) = split_target(target);
    let response = route(method, path, query, cache);
    stream.write_all(&response)?;
    Ok(())
}

fn split_target(target: &str) -> (&str, &str) {
    match target.split_once('?') {
        Some((path, query)) => (path, query),
        None => (target, ""),
    }
}

fn route(method: &str, path: &str, query: &str, cache: &CatalogCache) -> Vec<u8> {
    if method == "OPTIONS" {
        return response("204 No Content", "text/plain", b"", true);
    }
    if method != "GET" && method != "HEAD" {
        return json_error("405 Method Not Allowed", "Only GET is supported.");
    }
    let origin = cache.config().public_origin.clone();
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
        "/health" | "/api/health" => json_ok(&json!({ "ok": true, "stores": cache.stores().len() })),
        "/brand/ob-mark.svg" => bytes_response(
            "200 OK",
            "image/svg+xml; charset=utf-8",
            include_bytes!("../assets/ob-mark.svg"),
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
        path if path.starts_with("/api/store/") => api_store(path, cache, &origin),
        path if path.starts_with("/store/") => html_store(path, cache, &origin),
        _ => html_response(&render_not_found(&origin, "That page is not on this gateway.")),
    }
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
            json_ok(&listing_json(&store, entry, origin))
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
                Some(entry) => html_response(&render_listing(origin, &store, entry)),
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

fn listing_json(store: &crate::catalog::VerifiedStore, entry: &crate::catalog::VerifiedListing, origin: &str) -> Value {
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
        "url": format!("{}/store/{id}/listing/{slug}", origin.trim_end_matches('/')),
        "deepLink": deep_link_listing(&id, &slug),
    })
}

fn html_response(body: &str) -> Vec<u8> {
    response("200 OK", "text/html; charset=utf-8", body.as_bytes(), false)
}

fn json_ok(value: &Value) -> Vec<u8> {
    let body = serde_json::to_vec_pretty(value).unwrap_or_else(|_| b"{}".to_vec());
    response("200 OK", "application/json", &body, true)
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

    #[test]
    fn serves_verified_store_html_and_api() {
        let catalog = fixture_catalog();
        let store = catalog.stores[0].clone();
        let listings: Vec<VerifiedListing> = catalog
            .listings
            .iter()
            .filter(|l| l.store_id == store.id)
            .map(|l| VerifiedListing {
                listing: l.clone(),
                hash: *l.content_hash().unwrap().as_bytes(),
            })
            .collect();
        let verified = VerifiedStore { store: store.clone(), listings };
        let id = verified.store_id_hex();
        let cache = CatalogCache::new(GatewayConfig {
            node_url: "http://127.0.0.1:9".into(),
            public_origin: "https://shop.openbazaar.org".into(),
            refresh: Duration::from_secs(3600),
            listen: "127.0.0.1:0".into(),
            network: "mainnet".into(),
        });
        cache.replace(vec![verified]);

        let html = String::from_utf8(route("GET", &format!("/store/{id}"), "", &cache)).unwrap();
        assert!(html.contains("200 OK"));
        assert!(html.contains(&store.name));
        assert!(html.contains("og:title"));
        assert!(html.contains("openbazaar://store/"));

        let api = String::from_utf8(route("GET", &format!("/api/store/{id}"), "", &cache)).unwrap();
        assert!(api.contains("200 OK"));
        assert!(api.contains(&id));
        assert!(api.contains("deepLink"));
    }

    #[test]
    fn home_supports_search_category_stores_and_empty() {
        let catalog = fixture_catalog();
        let stores: Vec<VerifiedStore> = catalog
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
            .collect();
        let cache = CatalogCache::new(GatewayConfig {
            node_url: "http://127.0.0.1:9".into(),
            public_origin: "https://shop.openbazaar.org".into(),
            refresh: Duration::from_secs(3600),
            listen: "127.0.0.1:0".into(),
            network: "mainnet".into(),
        });
        cache.replace(stores);

        let home = String::from_utf8(route("GET", "/", "", &cache)).unwrap();
        assert!(home.contains("200 OK"));
        assert!(home.contains("Search marketplace"));
        assert!(home.contains("Mainnet"));
        assert!(home.contains("/brand/ob-mark.svg"));
        assert!(home.contains("Read-only web preview"));

        let search = String::from_utf8(route("GET", "/", "q=socks&category=Clothing", &cache)).unwrap();
        assert!(search.to_lowercase().contains("socks"));
        assert!(search.contains("Clothing"));

        let stores_view = String::from_utf8(route("GET", "/", "view=stores", &cache)).unwrap();
        assert!(stores_view.contains("Stores"));
        assert!(stores_view.contains(&catalog.stores[0].name));

        let xss = String::from_utf8(route(
            "GET",
            "/",
            "q=%3Cscript%3Ealert(1)%3C%2Fscript%3E",
            &cache,
        ))
        .unwrap();
        assert!(xss.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!xss.contains("<script>alert(1)</script>"));

        cache.replace(vec![]);
        let empty = String::from_utf8(route("GET", "/", "", &cache)).unwrap();
        assert!(empty.contains("No products yet"));
    }
}
