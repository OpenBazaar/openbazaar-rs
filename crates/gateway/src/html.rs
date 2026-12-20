//! Responsive HTML storefront pages with Open Graph / Twitter Card meta tags.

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

fn summary(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let short: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    format!("{short}…")
}

fn layout(title: &str, description: &str, url: &str, image: Option<&str>, body: &str, extra_meta: &str) -> String {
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
:root {{
  --ink: #203c4b;
  --muted: #5c6b73;
  --paper: #f7f5f0;
  --line: #d9ddd8;
  --blue: #285b73;
  --blue-deep: #1a3f52;
  --surface: #ffffff;
}}
* {{ box-sizing: border-box; }}
body {{
  margin: 0;
  font-family: "Iowan Old Style", "Palatino Linotype", Palatino, "Book Antiqua", Georgia, serif;
  color: var(--ink);
  background:
    radial-gradient(1200px 600px at 10% -10%, rgba(40,91,115,0.12), transparent 60%),
    radial-gradient(900px 500px at 100% 0%, rgba(32,60,75,0.08), transparent 55%),
    linear-gradient(180deg, #eef3f4 0%, var(--paper) 40%, #f3f1ea 100%);
  min-height: 100vh;
}}
a {{ color: var(--blue); }}
header.site {{
  display: flex; align-items: center; justify-content: space-between;
  padding: 1.1rem 1.5rem; border-bottom: 1px solid var(--line);
  background: rgba(255,255,255,0.72); backdrop-filter: blur(8px);
}}
header.site a.brand {{
  font-weight: 700; font-size: 1.15rem; letter-spacing: 0.02em;
  color: var(--ink); text-decoration: none;
}}
main {{ max-width: 960px; margin: 0 auto; padding: 2rem 1.25rem 4rem; }}
.hero {{
  display: grid; gap: 1.5rem;
}}
@media (min-width: 720px) {{
  .hero.listing {{ grid-template-columns: 1.1fr 1fr; align-items: start; }}
}}
.card-media {{
  background: var(--surface); border: 1px solid var(--line); overflow: hidden;
  aspect-ratio: 4/3; display: flex; align-items: center; justify-content: center;
}}
.card-media img {{ width: 100%; height: 100%; object-fit: cover; }}
.placeholder {{ color: var(--muted); font-size: 0.95rem; }}
h1 {{ font-size: clamp(1.8rem, 4vw, 2.6rem); line-height: 1.15; margin: 0 0 0.5rem; }}
.tagline, .meta {{ color: var(--muted); margin: 0 0 1rem; }}
.price {{ font-size: 1.35rem; font-weight: 700; margin: 0 0 1.25rem; }}
.cta-row {{ display: flex; flex-wrap: wrap; gap: 0.75rem; margin: 1.25rem 0; }}
.cta {{
  display: inline-flex; align-items: center; justify-content: center;
  padding: 0.85rem 1.25rem; border-radius: 4px; text-decoration: none;
  font-family: ui-sans-serif, system-ui, sans-serif; font-weight: 600; font-size: 0.95rem;
}}
.cta-primary {{ background: var(--blue); color: #fff; }}
.cta-primary:hover {{ background: var(--blue-deep); }}
.cta-secondary {{ background: transparent; color: var(--ink); border: 1px solid var(--line); }}
.grid {{
  display: grid; gap: 1rem;
  grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
  margin-top: 2rem;
}}
.tile {{
  background: var(--surface); border: 1px solid var(--line); text-decoration: none; color: inherit;
  display: flex; flex-direction: column; overflow: hidden;
  transition: transform 160ms ease, box-shadow 160ms ease;
}}
.tile:hover {{ transform: translateY(-2px); box-shadow: 0 8px 24px rgba(32,60,75,0.08); }}
.tile .thumb {{ aspect-ratio: 1; background: #eef2f1; }}
.tile .thumb img {{ width: 100%; height: 100%; object-fit: cover; display: block; }}
.tile .body {{ padding: 0.85rem 0.9rem 1rem; }}
.tile h2 {{ font-size: 1rem; margin: 0 0 0.35rem; }}
.tile .price {{ font-size: 0.95rem; margin: 0; }}
.about {{ white-space: pre-wrap; line-height: 1.55; }}
footer {{
  margin-top: 3rem; padding-top: 1.5rem; border-top: 1px solid var(--line);
  color: var(--muted); font-family: ui-sans-serif, system-ui, sans-serif; font-size: 0.85rem;
}}
.banner {{
  width: 100%; max-height: 220px; object-fit: cover; border: 1px solid var(--line); margin-bottom: 1.25rem;
}}
.store-head {{ display: flex; gap: 1rem; align-items: center; margin-bottom: 1rem; }}
.avatar {{
  width: 72px; height: 72px; border-radius: 50%; object-fit: cover; border: 1px solid var(--line); background: #e8eeef;
  display: flex; align-items: center; justify-content: center; font-size: 1.6rem; font-weight: 700;
}}
</style>
</head>
<body>
<header class="site">
  <a class="brand" href="/">OpenBazaar</a>
  <a class="cta cta-secondary" href="{install}">Get the app</a>
</header>
<main>
{body}
</main>
</body>
</html>"#,
        title = esc(title),
        description = esc(description),
        url = esc(url),
        card = if image.is_some() { "summary_large_image" } else { "summary" },
        image_tags = image_tags,
        extra_meta = extra_meta,
        install = INSTALL_URL,
        body = body,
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

/// Home page listing verified stores.
pub fn render_home(origin: &str, stores: &[VerifiedStore]) -> String {
    let mut cards = String::new();
    for store in stores {
        let id = store.store_id_hex();
        let href = format!("{}/store/{id}", origin.trim_end_matches('/'));
        let avatar = store
            .store
            .details
            .as_ref()
            .and_then(|d| d.profile.avatar)
            .map(|h| format!(r#"<img src="{}" alt=""/>"#, esc(&media_url(origin, &h))))
            .unwrap_or_else(|| format!("<div class=\"avatar\">{}</div>", esc(&store.store.name.chars().next().unwrap_or('?').to_string())));
        cards.push_str(&format!(
            r#"<a class="tile" href="{href}"><div class="thumb">{avatar}</div><div class="body"><h2>{name}</h2><p class="meta">{count} listings</p></div></a>"#,
            href = esc(&href),
            avatar = avatar,
            name = esc(&store.store.name),
            count = store.listings.len(),
        ));
    }
    if cards.is_empty() {
        cards.push_str(r#"<p class="meta">No verified stores are available on this gateway yet.</p>"#);
    }
    let body = format!(
        r#"<h1>OpenBazaar shops</h1>
<p class="tagline">Browse verified, signed storefronts. Buy in the OpenBazaar app.</p>
<div class="grid">{cards}</div>
<footer>Records on this page are cryptographically verified before they are shown. Purchases happen in the OpenBazaar app, not on this gateway.</footer>"#
    );
    layout(
        "OpenBazaar — verified storefronts",
        "Browse verified OpenBazaar stores and listings on the clearnet.",
        origin,
        None,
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
  <a class="cta cta-secondary" href="{install}">Install the app</a>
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
        .map(|src| format!(r#"<div class="card-media"><img src="{}" alt="{}"/></div>"#, esc(src), esc(&entry.listing.title)))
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
    <a class="cta cta-secondary" href="{install}">Install the app</a>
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
        r#"<h1>Not found</h1><p class="tagline">{message}</p><p><a href="{origin}">Back to shops</a></p>"#,
        message = esc(message),
        origin = esc(origin),
    );
    layout("Not found · OpenBazaar", message, origin, None, &body, "")
}

#[cfg(test)]
mod tests {
    use super::*;
    use openbazaar_protocol::fixture_catalog;

    #[test]
    fn listing_page_includes_og_and_deep_link() {
        let catalog = fixture_catalog();
        let store = catalog.stores[0].clone();
        let listing = catalog.listings.iter().find(|l| l.store_id == store.id).unwrap().clone();
        let hash = *listing.content_hash().unwrap().as_bytes();
        let verified = VerifiedStore {
            store,
            listings: vec![VerifiedListing { listing: listing.clone(), hash }],
        };
        let html = render_listing("https://shop.openbazaar.org", &verified, &verified.listings[0]);
        assert!(html.contains(r#"property="og:title""#));
        assert!(html.contains("twitter:card"));
        assert!(html.contains("openbazaar://store/"));
        assert!(html.contains("Buy in OpenBazaar"));
        assert!(html.contains(&listing.title));
        assert!(html.contains(&verified.store.name));
    }
}
