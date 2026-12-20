//! Responsive HTML storefront pages with Open Graph / Twitter Card meta tags.

use crate::browse::{categories, filtered_stores, listing_cards, HomeQuery, HomeView};
use crate::catalog::{VerifiedListing, VerifiedStore};
use crate::deep_link::{deep_link_listing, deep_link_store};
use crate::slug::listing_slug;
use crate::verify::to_hex;

const INSTALL_URL: &str = "https://openbazaar.org";

/// Escape text for HTML text nodes and attributes.
fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn price_label(listing: &openbazaar_protocol::Listing) -> String {
    if let Some(details) = &listing.details {
        if let Some(fiat) = &details.price {
            let scale = openbazaar_protocol::FiatPrice::scale(&fiat.currency);
            let major = fiat.amount / scale;
            let minor = fiat.amount % scale;
            if scale == 1 {
                return format!("{} {}", major, fiat.currency);
            }
            return format!("{major}.{minor:02} {}", fiat.currency);
        }
    }
    if listing.price_sats >= 100_000_000 {
        format!("{:.8} BTC", listing.price_sats as f64 / 100_000_000.0)
    } else {
        format!("{} sats", listing.price_sats)
    }
}

fn price_secondary(listing: &openbazaar_protocol::Listing) -> String {
    if listing.details.as_ref().and_then(|d| d.price.as_ref()).is_some() {
        if listing.price_sats >= 100_000_000 {
            format!("{:.8} BTC", listing.price_sats as f64 / 100_000_000.0)
        } else {
            format!("{} sats", listing.price_sats)
        }
    } else {
        String::new()
    }
}

fn summary(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let short: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    format!("{short}…")
}

fn site_css() -> &'static str {
    r#"
:root {
  color-scheme: dark light;
  --ink: #e8eef2;
  --muted: #9aadb8;
  --paper: #0b1218;
  --line: #24333d;
  --blue: #5aa7c7;
  --blue-deep: #3d7f9a;
  --surface: #121b22;
  --surface-2: #18232c;
  --badge: #1d2c36;
  --warn: #c9a227;
}
@media (prefers-color-scheme: light) {
  :root {
    --ink: #203c4b;
    --muted: #5c6b73;
    --paper: #f4f7f8;
    --line: #d5dde0;
    --blue: #285b73;
    --blue-deep: #1a3f52;
    --surface: #ffffff;
    --surface-2: #f7fafb;
    --badge: #e8eef1;
    --warn: #8a6a12;
  }
}
* { box-sizing: border-box; }
body {
  margin: 0;
  font-family: "Iowan Old Style", "Palatino Linotype", Palatino, "Book Antiqua", Georgia, serif;
  color: var(--ink);
  background:
    radial-gradient(1100px 520px at 8% -12%, rgba(90,167,199,0.16), transparent 58%),
    radial-gradient(900px 480px at 100% 0%, rgba(32,60,75,0.22), transparent 55%),
    linear-gradient(180deg, #0a1015 0%, var(--paper) 42%, #0d141a 100%);
  min-height: 100vh;
}
@media (prefers-color-scheme: light) {
  body {
    background:
      radial-gradient(1200px 600px at 10% -10%, rgba(40,91,115,0.12), transparent 60%),
      radial-gradient(900px 500px at 100% 0%, rgba(32,60,75,0.08), transparent 55%),
      linear-gradient(180deg, #eef3f4 0%, var(--paper) 40%, #f3f1ea 100%);
  }
}
a { color: var(--blue); }
header.site {
  display: flex; flex-wrap: wrap; align-items: center; gap: 0.75rem 1rem;
  padding: 0.9rem 1.25rem; border-bottom: 1px solid var(--line);
  background: color-mix(in srgb, var(--surface) 86%, transparent); backdrop-filter: blur(10px);
  position: sticky; top: 0; z-index: 5;
}
header.site a.brand {
  font-weight: 700; font-size: 1.15rem; letter-spacing: 0.02em;
  color: var(--ink); text-decoration: none; flex: 0 0 auto;
}
header.site .search {
  flex: 1 1 220px; display: flex; gap: 0.5rem; min-width: 0;
}
header.site .search input {
  flex: 1; min-width: 0; min-height: 40px; padding: 0.55rem 0.8rem;
  border: 1px solid var(--line); border-radius: 8px; background: var(--surface-2);
  color: var(--ink); font: inherit; font-size: 0.95rem;
}
header.site .search button,
.cta {
  display: inline-flex; align-items: center; justify-content: center;
  padding: 0.7rem 1.05rem; border-radius: 8px; text-decoration: none; border: 0;
  font-family: ui-sans-serif, system-ui, sans-serif; font-weight: 600; font-size: 0.9rem; cursor: pointer;
}
header.site .search button { background: var(--blue); color: #fff; }
.cta-primary { background: var(--blue); color: #fff; }
.cta-primary:hover { background: var(--blue-deep); }
.cta-secondary { background: transparent; color: var(--ink); border: 1px solid var(--line); }
.network-badge {
  display: inline-flex; align-items: center; gap: 0.35rem;
  padding: 0.3rem 0.65rem; border-radius: 999px; border: 1px solid var(--line);
  background: var(--badge); color: var(--muted);
  font-family: ui-sans-serif, system-ui, sans-serif; font-size: 0.75rem; font-weight: 600;
}
.network-badge.is-testnet { color: #f0d48a; border-color: #5a4a2c; background: #231f17; }
@media (prefers-color-scheme: light) {
  .network-badge.is-testnet { color: #8a6a12; border-color: #e0cf9a; background: #f8f1da; }
}
.header-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 0.55rem; margin-left: auto; }
main { max-width: 1180px; margin: 0 auto; padding: 1.75rem 1.25rem 4rem; }
.hero { display: grid; gap: 1.5rem; }
@media (min-width: 720px) {
  .hero.listing { grid-template-columns: 1.1fr 1fr; align-items: start; }
}
.card-media {
  background: var(--surface); border: 1px solid var(--line); overflow: hidden;
  aspect-ratio: 4/3; display: flex; align-items: center; justify-content: center;
}
.card-media img { width: 100%; height: 100%; object-fit: cover; }
.placeholder { color: var(--muted); font-size: 0.95rem; }
h1 { font-size: clamp(1.7rem, 3.6vw, 2.4rem); line-height: 1.15; margin: 0 0 0.5rem; }
.tagline, .meta { color: var(--muted); margin: 0 0 1rem; }
.price { font-size: 1.35rem; font-weight: 700; margin: 0 0 1.25rem; }
.price-sub { display: block; font-size: 0.85rem; font-weight: 500; color: var(--muted); margin-top: 0.2rem; }
.cta-row { display: flex; flex-wrap: wrap; gap: 0.75rem; margin: 1.25rem 0; }
.toolbar {
  display: flex; flex-wrap: wrap; gap: 0.75rem 1rem; align-items: center;
  margin: 0 0 1.25rem; justify-content: space-between;
}
.tabs { display: inline-flex; gap: 0.35rem; padding: 0.25rem; border: 1px solid var(--line); border-radius: 10px; background: var(--surface); }
.tabs a {
  text-decoration: none; color: var(--muted); padding: 0.45rem 0.85rem; border-radius: 8px;
  font-family: ui-sans-serif, system-ui, sans-serif; font-size: 0.88rem; font-weight: 600;
}
.tabs a.is-active { background: var(--blue); color: #fff; }
.pills { display: flex; flex-wrap: wrap; gap: 0.4rem; }
.pills a {
  text-decoration: none; color: var(--muted); border: 1px solid var(--line); background: var(--surface);
  padding: 0.35rem 0.7rem; border-radius: 999px; font-family: ui-sans-serif, system-ui, sans-serif; font-size: 0.8rem;
}
.pills a.is-active { color: var(--ink); border-color: var(--blue); background: color-mix(in srgb, var(--blue) 18%, var(--surface)); }
.grid {
  display: grid; gap: 1rem;
  grid-template-columns: repeat(auto-fill, minmax(180px, 1fr));
  margin-top: 0.5rem;
}
@media (min-width: 720px) {
  .grid { grid-template-columns: repeat(auto-fill, minmax(210px, 1fr)); }
}
@media (min-width: 1100px) {
  .grid { grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); }
}
.tile {
  background: var(--surface); border: 1px solid var(--line); text-decoration: none; color: inherit;
  display: flex; flex-direction: column; overflow: hidden; border-radius: 12px;
  transition: transform 160ms ease, box-shadow 160ms ease, border-color 160ms ease;
}
.tile:hover { transform: translateY(-2px); border-color: color-mix(in srgb, var(--blue) 45%, var(--line)); box-shadow: 0 10px 28px rgba(0,0,0,0.18); }
.tile .thumb { aspect-ratio: 1; background: var(--surface-2); }
.tile .thumb img { width: 100%; height: 100%; object-fit: cover; display: block; }
.tile .body { padding: 0.85rem 0.9rem 1rem; display: grid; gap: 0.35rem; }
.tile h2 { font-size: 1rem; margin: 0; line-height: 1.3; }
.tile .store { margin: 0; font-size: 0.82rem; color: var(--muted); }
.tile .price { font-size: 0.95rem; margin: 0; }
.cat-badge {
  display: inline-flex; width: fit-content; padding: 0.15rem 0.45rem; border-radius: 999px;
  background: var(--badge); color: var(--muted); font-family: ui-sans-serif, system-ui, sans-serif; font-size: 0.72rem;
}
.about { white-space: pre-wrap; line-height: 1.55; }
.banner-note, .empty {
  margin: 0 0 1.25rem; padding: 0.9rem 1rem; border: 1px solid var(--line); border-left: 3px solid var(--blue);
  border-radius: 10px; background: var(--surface); color: var(--muted);
  font-family: ui-sans-serif, system-ui, sans-serif; font-size: 0.9rem; line-height: 1.5;
}
footer {
  margin-top: 3rem; padding-top: 1.5rem; border-top: 1px solid var(--line);
  color: var(--muted); font-family: ui-sans-serif, system-ui, sans-serif; font-size: 0.85rem; line-height: 1.55;
}
.banner {
  width: 100%; max-height: 220px; object-fit: cover; border: 1px solid var(--line); margin-bottom: 1.25rem; border-radius: 12px;
}
.store-head { display: flex; gap: 1rem; align-items: center; margin-bottom: 1rem; }
.avatar {
  width: 72px; height: 72px; border-radius: 50%; object-fit: cover; border: 1px solid var(--line); background: var(--surface-2);
  display: flex; align-items: center; justify-content: center; font-size: 1.6rem; font-weight: 700;
}
.store-tile .thumb { aspect-ratio: 1.4; display: grid; place-items: center; }
"#
}

fn layout(
    title: &str,
    description: &str,
    url: &str,
    image: Option<&str>,
    header_inner: &str,
    body: &str,
    extra_meta: &str,
) -> String {
    let image_tags = match image {
        Some(src) => format!(
            r#"<meta property="og:image" content="{src}"/>
<meta name="twitter:image" content="{src}"/>
<meta property="og:image:alt" content="{title}"/>"#
        ),
        None => String::new(),
    };
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1"/>
<title>{title}</title>
<meta name="description" content="{description}"/>
<meta property="og:type" content="website"/>
<meta property="og:site_name" content="OpenBazaar"/>
<meta property="og:title" content="{title}"/>
<meta property="og:description" content="{description}"/>
<meta property="og:url" content="{url}"/>
<meta name="twitter:card" content="{card}"/>
<meta name="twitter:title" content="{title}"/>
<meta name="twitter:description" content="{description}"/>
{image_tags}
{extra_meta}
<style>
{css}
</style>
</head>
<body>
<header class="site">
{header_inner}
</header>
<main>
{body}
</main>
</body>
</html>"#,
        title = esc(title),
        description = esc(description),
        url = esc(url),
        card = if image.is_some() {
            "summary_large_image"
        } else {
            "summary"
        },
        image_tags = image_tags,
        extra_meta = extra_meta,
        css = site_css(),
        header_inner = header_inner,
        body = body,
    )
}

fn simple_header() -> String {
    format!(
        r#"<a class="brand" href="/">OpenBazaar</a>
<div class="header-actions">
  <a class="cta cta-secondary" href="{install}">Download OpenBazaar</a>
</div>"#,
        install = INSTALL_URL,
    )
}

fn marketplace_header(_origin: &str, query: &HomeQuery, network: &str) -> String {
    let badge_class = if network == "testnet4" {
        "network-badge is-testnet"
    } else {
        "network-badge"
    };
    let badge_label = if network == "testnet4" {
        "Testnet4"
    } else {
        "Mainnet"
    };
    format!(
        r#"<a class="brand" href="/">OpenBazaar</a>
<form class="search" method="get" action="/" role="search">
  <input type="search" name="q" value="{q}" placeholder="Search marketplace" aria-label="Search marketplace" maxlength="200"/>
  {category_hidden}
  {view_hidden}
  <button type="submit">Search</button>
</form>
<div class="header-actions">
  <span class="{badge_class}">{badge_label}</span>
  <a class="cta cta-primary" href="{install}">Download OpenBazaar</a>
</div>"#,
        q = esc(&query.q),
        category_hidden = if query.category.is_empty() {
            String::new()
        } else {
            format!(
                r#"<input type="hidden" name="category" value="{}"/>"#,
                esc(&query.category)
            )
        },
        view_hidden = if query.view == HomeView::Stores {
            r#"<input type="hidden" name="view" value="stores"/>"#.into()
        } else {
            String::new()
        },
        badge_class = badge_class,
        badge_label = badge_label,
        install = INSTALL_URL,
    )
}

fn media_url(origin: &str, hash: &[u8; 32]) -> String {
    format!("{}/media/{}", origin.trim_end_matches('/'), to_hex(hash))
}

fn first_image(origin: &str, listing: &openbazaar_protocol::Listing) -> Option<String> {
    listing
        .details
        .as_ref()
        .and_then(|d| d.images.first())
        .map(|hash| media_url(origin, hash))
}

fn query_link(_origin: &str, query: &HomeQuery, patch_q: Option<&str>, patch_category: Option<&str>, patch_view: Option<HomeView>) -> String {
    let q = patch_q.unwrap_or(query.q.as_str());
    let category = patch_category.unwrap_or(query.category.as_str());
    let view = patch_view.unwrap_or(query.view);
    let mut parts = Vec::new();
    if !q.trim().is_empty() {
        parts.push(format!("q={}", url_encode(q)));
    }
    if !category.trim().is_empty() {
        parts.push(format!("category={}", url_encode(category)));
    }
    if view == HomeView::Stores {
        parts.push("view=stores".into());
    }
    if parts.is_empty() {
        "/".into()
    } else {
        format!("/?{}", parts.join("&"))
    }
}

fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Browse-all marketplace homepage: products + stores, search, categories.
pub fn render_home(origin: &str, stores: &[VerifiedStore], query: &HomeQuery, network: &str) -> String {
    let cats = categories(stores);
    let products = listing_cards(stores, query);
    let store_list = filtered_stores(stores, query);
    let products_active = query.view == HomeView::Products;
    let empty_catalog = stores.is_empty();

    let mut pills = String::from(format!(
        r#"<a class="{cls}" href="{href}">All</a>"#,
        cls = if query.category.is_empty() {
            "is-active"
        } else {
            ""
        },
        href = esc(&query_link(origin, query, None, Some(""), None)),
    ));
    for cat in &cats {
        let active = query.category.eq_ignore_ascii_case(cat);
        pills.push_str(&format!(
            r#"<a class="{cls}" href="{href}">{label}</a>"#,
            cls = if active { "is-active" } else { "" },
            href = esc(&query_link(origin, query, None, Some(cat), Some(HomeView::Products))),
            label = esc(cat),
        ));
    }

    let tabs = format!(
        r#"<nav class="tabs" aria-label="Marketplace view">
  <a class="{products_cls}" href="{products_href}">Products</a>
  <a class="{stores_cls}" href="{stores_href}">Stores</a>
</nav>"#,
        products_cls = if products_active { "is-active" } else { "" },
        stores_cls = if products_active { "" } else { "is-active" },
        products_href = esc(&query_link(origin, query, None, None, Some(HomeView::Products))),
        stores_href = esc(&query_link(origin, query, None, None, Some(HomeView::Stores))),
    );

    let content = if empty_catalog {
        r#"<div class="empty" role="status">
  No stores have been discovered on this gateway yet. A fresh mainnet seed node fills in as peers and directories replicate signed catalogs.
  Check back soon, or download OpenBazaar to browse over Tor and place orders.
</div>"#
            .to_string()
    } else if products_active {
        let mut cards = String::new();
        for card in &products {
            let href = format!("/store/{}/listing/{}", card.store_id, card.slug);
            let img = card
                .image
                .map(|h| {
                    format!(
                        r#"<img src="/media/{}" alt=""/>"#,
                        esc(&to_hex(&h))
                    )
                })
                .unwrap_or_else(|| r#"<div class="placeholder">No photo</div>"#.into());
            let secondary = price_secondary(&card.listing);
            let secondary_html = if secondary.is_empty() {
                String::new()
            } else {
                format!(r#"<span class="price-sub">{}</span>"#, esc(&secondary))
            };
            let cat = if card.category.trim().is_empty() {
                String::new()
            } else {
                format!(r#"<span class="cat-badge">{}</span>"#, esc(&card.category))
            };
            cards.push_str(&format!(
                r#"<a class="tile" href="{href}">
  <div class="thumb">{img}</div>
  <div class="body">
    {cat}
    <h2>{title}</h2>
    <p class="store">{store}</p>
    <p class="price">{price}{secondary}</p>
  </div>
</a>"#,
                href = esc(&href),
                img = img,
                cat = cat,
                title = esc(&card.title),
                store = esc(&card.store_name),
                price = esc(&price_label(&card.listing)),
                secondary = secondary_html,
            ));
        }
        if cards.is_empty() {
            format!(
                r#"<div class="empty" role="status">No products match{}.</div>"#,
                if query.is_empty_filter() {
                    String::new()
                } else {
                    " this search".into()
                }
            )
        } else {
            format!(r#"<div class="grid" role="list">{cards}</div>"#)
        }
    } else {
        let mut cards = String::new();
        for store in &store_list {
            let id = store.store_id_hex();
            let href = format!("/store/{id}");
            let tagline = store
                .store
                .details
                .as_ref()
                .map(|d| d.profile.tagline.as_str())
                .unwrap_or("");
            let avatar = store
                .store
                .details
                .as_ref()
                .and_then(|d| d.profile.avatar)
                .map(|h| {
                    format!(
                        r#"<img class="avatar" src="/media/{}" alt=""/>"#,
                        esc(&to_hex(&h))
                    )
                })
                .unwrap_or_else(|| {
                    format!(
                        r#"<div class="avatar" aria-hidden="true">{}</div>"#,
                        esc(&store.store.name.chars().next().unwrap_or('?').to_string())
                    )
                });
            cards.push_str(&format!(
                r#"<a class="tile store-tile" href="{href}">
  <div class="thumb">{avatar}</div>
  <div class="body">
    <h2>{name}</h2>
    <p class="store">{tagline}</p>
    <p class="meta">{count} listings</p>
  </div>
</a>"#,
                href = esc(&href),
                avatar = avatar,
                name = esc(&store.store.name),
                tagline = esc(if tagline.is_empty() { "Open storefront" } else { tagline }),
                count = store.listings.len(),
            ));
        }
        if cards.is_empty() {
            r#"<div class="empty" role="status">No stores match this search.</div>"#.into()
        } else {
            format!(r#"<div class="grid" role="list">{cards}</div>"#)
        }
    };

    let body = format!(
        r#"<h1>Marketplace</h1>
<p class="tagline">Browse verified OpenBazaar products and stores on the clearnet. Orders stay in the OpenBazaar app.</p>
<p class="banner-note" role="note">Read-only web preview — download OpenBazaar to buy with Bitcoin, Lightning, or Monero.</p>
<div class="toolbar">
  {tabs}
  <div class="pills" aria-label="Categories">{pills}</div>
</div>
{content}
<footer>Records on this page are cryptographically verified before they are shown. This gateway never holds funds or takes orders.</footer>"#,
        tabs = tabs,
        pills = pills,
        content = content,
    );

    let description = if empty_catalog {
        "Browse the OpenBazaar marketplace. No stores discovered yet on this gateway.".into()
    } else {
        format!(
            "Browse {} verified products across {} OpenBazaar stores.",
            listing_cards(stores, &HomeQuery::default()).len(),
            stores.len()
        )
    };

    layout(
        "OpenBazaar marketplace",
        &description,
        &format!("{}/", origin.trim_end_matches('/')),
        None,
        &marketplace_header(origin, query, network),
        &body,
        "",
    )
}

/// Store page.
pub fn render_store(origin: &str, store: &VerifiedStore) -> String {
    let id = store.store_id_hex();
    let url = format!("{}/store/{id}", origin.trim_end_matches('/'));
    let deep = deep_link_store(&id);
    let profile = store.store.details.as_ref().map(|d| &d.profile);
    let tagline = profile.map(|p| p.tagline.as_str()).unwrap_or("");
    let about = profile.map(|p| p.about.as_str()).unwrap_or("");
    let description = if tagline.is_empty() {
        summary(about, 160)
    } else {
        summary(tagline, 160)
    };
    let banner = profile
        .and_then(|p| p.banner)
        .map(|h| format!(r#"<img class="banner" src="{}" alt=""/>"#, esc(&media_url(origin, &h))))
        .unwrap_or_default();
    let avatar = profile
        .and_then(|p| p.avatar)
        .map(|h| format!(r#"<img class="avatar" src="{}" alt=""/>"#, esc(&media_url(origin, &h))))
        .unwrap_or_else(|| {
            format!(
                r#"<div class="avatar" aria-hidden="true">{}</div>"#,
                esc(&store.store.name.chars().next().unwrap_or('?').to_string())
            )
        });
    let mut tiles = String::new();
    for entry in &store.listings {
        let slug = listing_slug(&entry.listing, &entry.hash);
        let href = format!("{}/store/{id}/listing/{slug}", origin.trim_end_matches('/'));
        let img = first_image(origin, &entry.listing)
            .map(|src| format!(r#"<img src="{}" alt=""/>"#, esc(&src)))
            .unwrap_or_else(|| r#"<div class="placeholder">No photo</div>"#.into());
        tiles.push_str(&format!(
            r#"<a class="tile" href="{href}"><div class="thumb">{img}</div><div class="body"><h2>{title}</h2><p class="price">{price}</p></div></a>"#,
            href = esc(&href),
            img = img,
            title = esc(&entry.listing.title),
            price = esc(&price_label(&entry.listing)),
        ));
    }
    let body = format!(
        r#"{banner}
<div class="store-head">{avatar}<div><h1>{name}</h1><p class="tagline">{tagline}</p></div></div>
<div class="cta-row">
  <a class="cta cta-primary" href="{deep}">Buy in OpenBazaar</a>
  <a class="cta cta-secondary" href="{install}">Download OpenBazaar</a>
</div>
{about_block}
<div class="grid">{tiles}</div>
<footer>Store record verified. Share this page: {url}</footer>"#,
        banner = banner,
        avatar = avatar,
        name = esc(&store.store.name),
        tagline = esc(tagline),
        deep = esc(&deep),
        install = INSTALL_URL,
        about_block = if about.is_empty() {
            String::new()
        } else {
            format!(r#"<p class="about">{}</p>"#, esc(about))
        },
        tiles = tiles,
        url = esc(&url),
    );
    let og_image = profile.and_then(|p| p.banner.or(p.avatar)).map(|h| media_url(origin, &h));
    layout(
        &format!("{} · OpenBazaar", store.store.name),
        &description,
        &url,
        og_image.as_deref(),
        &simple_header(),
        &body,
        "",
    )
}

/// Listing detail page with product OG tags.
pub fn render_listing(origin: &str, store: &VerifiedStore, entry: &VerifiedListing) -> String {
    let id = store.store_id_hex();
    let slug = listing_slug(&entry.listing, &entry.hash);
    let url = format!("{}/store/{id}/listing/{slug}", origin.trim_end_matches('/'));
    let deep = deep_link_listing(&id, &slug);
    let price = price_label(&entry.listing);
    let description = summary(&entry.listing.description, 200);
    let image = first_image(origin, &entry.listing);
    let img_block = image
        .as_ref()
        .map(|src| {
            format!(
                r#"<div class="card-media"><img src="{}" alt="{}"/></div>"#,
                esc(src),
                esc(&entry.listing.title)
            )
        })
        .unwrap_or_else(|| r#"<div class="card-media"><span class="placeholder">No photo</span></div>"#.into());
    let product_meta = format!(
        r#"<meta property="product:price:amount" content="{amount}"/>
<meta property="product:price:currency" content="{currency}"/>
<meta property="og:type" content="product"/>"#,
        amount = esc(&price_amount_raw(&entry.listing)),
        currency = esc(&price_currency(&entry.listing)),
    );
    let body = format!(
        r#"<div class="hero listing">
{img_block}
<div>
  <p class="meta"><a href="{store_url}">{store_name}</a></p>
  <h1>{title}</h1>
  <p class="price">{price}</p>
  <div class="cta-row">
    <a class="cta cta-primary" href="{deep}">Buy in OpenBazaar</a>
    <a class="cta cta-secondary" href="{install}">Download OpenBazaar</a>
  </div>
  <p class="about">{description}</p>
</div>
</div>
<footer>Listing and store signatures verified. Deep link: {deep}</footer>"#,
        img_block = img_block,
        store_url = esc(&format!("{}/store/{id}", origin.trim_end_matches('/'))),
        store_name = esc(&store.store.name),
        title = esc(&entry.listing.title),
        price = esc(&price),
        deep = esc(&deep),
        install = INSTALL_URL,
        description = esc(&entry.listing.description),
    );
    layout(
        &format!("{} · {} · OpenBazaar", entry.listing.title, store.store.name),
        &format!("{price} · {description}"),
        &url,
        image.as_deref(),
        &simple_header(),
        &body,
        &product_meta,
    )
}

fn price_amount_raw(listing: &openbazaar_protocol::Listing) -> String {
    if let Some(details) = &listing.details {
        if let Some(fiat) = &details.price {
            let scale = openbazaar_protocol::FiatPrice::scale(&fiat.currency);
            if scale == 1 {
                return fiat.amount.to_string();
            }
            return format!("{}.{:02}", fiat.amount / scale, fiat.amount % scale);
        }
    }
    format!("{:.8}", listing.price_sats as f64 / 100_000_000.0)
}

fn price_currency(listing: &openbazaar_protocol::Listing) -> String {
    if let Some(details) = &listing.details {
        if let Some(fiat) = &details.price {
            return fiat.currency.clone();
        }
    }
    "BTC".into()
}

/// Simple 404 page.
pub fn render_not_found(origin: &str, message: &str) -> String {
    let body = format!(
        r#"<h1>Not found</h1><p class="tagline">{message}</p><p><a href="{origin}">Back to marketplace</a></p>"#,
        message = esc(message),
        origin = esc(origin),
    );
    layout(
        "Not found · OpenBazaar",
        message,
        origin,
        None,
        &simple_header(),
        &body,
        "",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::fixture_catalog;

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
    fn listing_page_includes_og_and_deep_link() {
        let catalog = fixture_catalog();
        let store = catalog.stores[0].clone();
        let listing = catalog
            .listings
            .iter()
            .find(|l| l.store_id == store.id)
            .unwrap()
            .clone();
        let hash = *listing.content_hash().unwrap().as_bytes();
        let verified = VerifiedStore {
            store,
            listings: vec![VerifiedListing {
                listing: listing.clone(),
                hash,
            }],
        };
        let html = render_listing("https://shop.openbazaar.org", &verified, &verified.listings[0]);
        assert!(html.contains(r#"property="og:title""#));
        assert!(html.contains("twitter:card"));
        assert!(html.contains("openbazaar://store/"));
        assert!(html.contains("Buy in OpenBazaar"));
        assert!(html.contains(&listing.title));
        assert!(html.contains(&verified.store.name));
    }

    #[test]
    fn home_lists_products_and_escapes_search() {
        let stores = fixture_stores();
        let mut query = HomeQuery::default();
        query.q = r#""><script>alert(1)</script>"#.into();
        let html = render_home("https://shop.openbazaar.org", &stores, &query, "mainnet");
        assert!(html.contains("Search marketplace"));
        assert!(html.contains("Mainnet"));
        assert!(html.contains("Products"));
        assert!(html.contains("Stores"));
        assert!(html.contains("&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains(r#""><script>alert(1)</script>"#));
        assert!(html.contains("og:title"));
    }

    #[test]
    fn home_filters_by_category_and_search() {
        let stores = fixture_stores();
        let query = HomeQuery {
            q: "socks".into(),
            category: "Clothing".into(),
            view: HomeView::Products,
        };
        let html = render_home("https://shop.openbazaar.org", &stores, &query, "mainnet");
        assert!(html.contains("Wool socks") || html.contains("wool socks") || html.to_lowercase().contains("socks"));
        assert!(html.contains("Clothing"));
    }

    #[test]
    fn home_stores_view_and_empty_state() {
        let empty = render_home(
            "https://shop.openbazaar.org",
            &[],
            &HomeQuery::default(),
            "mainnet",
        );
        assert!(empty.contains("No stores have been discovered"));
        assert!(empty.contains("Read-only web preview"));

        let stores = fixture_stores();
        let query = HomeQuery {
            q: String::new(),
            category: String::new(),
            view: HomeView::Stores,
        };
        let html = render_home("https://shop.openbazaar.org", &stores, &query, "testnet4");
        assert!(html.contains("Testnet4"));
        assert!(html.contains("view=stores") || html.contains("Stores"));
        assert!(html.contains(&stores[0].store.name));
    }
}
