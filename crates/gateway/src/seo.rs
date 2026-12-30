//! Robots, sitemap, and structured data for public gateway pages.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::catalog::VerifiedStore;

pub(crate) const SITEMAP_LIMIT: usize = 50_000;

pub(crate) fn xml_escape(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r'))
        .map(|c| match c {
            '&' => "&amp;".to_string(),
            '<' => "&lt;".to_string(),
            '>' => "&gt;".to_string(),
            '"' => "&quot;".to_string(),
            '\'' => "&apos;".to_string(),
            c => c.to_string(),
        })
        .collect()
}

/// Serialize structured data without allowing seller text to end the script.
pub(crate) fn json_ld(value: &Value) -> String {
    let data = value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    format!(r#"<script type="application/ld+json">{data}</script>"#)
}

pub(crate) fn robots(origin: &str) -> String {
    format!(
        "User-agent: *\nDisallow: /checkout/\nDisallow: /api/\n\nSitemap: {}/sitemap.xml\n",
        origin.trim_end_matches('/')
    )
}

pub(crate) fn sitemap_urls(origin: &str, stores: &[VerifiedStore]) -> Vec<String> {
    let origin = origin.trim_end_matches('/');
    let mut urls = vec![format!("{origin}/"), format!("{origin}/?view=stores")];
    let mut items = BTreeSet::new();
    for store in stores {
        if store.listings.is_empty() {
            continue;
        }
        let id = store.store_id_hex();
        if let Ok(blocked) = std::env::var("OB_BLOCK_STORES") {
            if blocked
                .split(|c: char| c == ',' || c.is_whitespace())
                .any(|item| item.eq_ignore_ascii_case(&id))
            {
                continue;
            }
        }
        items.insert(format!("{origin}/store/{id}"));
        for entry in &store.listings {
            let slug = crate::slug::listing_slug(&entry.listing, &entry.hash);
            items.insert(format!("{origin}/store/{id}/listing/{slug}"));
        }
    }
    urls.extend(items);
    urls
}

pub(crate) fn sitemap(
    origin: &str,
    stores: &[VerifiedStore],
    page: Option<usize>,
) -> Option<String> {
    let urls = sitemap_urls(origin, stores);
    let chunks: Vec<&[String]> = urls.chunks(SITEMAP_LIMIT).collect();
    let index = page.is_none() && chunks.len() > 1;
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if index {
        out.push_str("<sitemapindex xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
        for n in 1..=chunks.len() {
            out.push_str(&format!(
                "<sitemap><loc>{}</loc></sitemap>\n",
                xml_escape(&format!("{}/sitemap-{n}.xml", origin.trim_end_matches('/')))
            ));
        }
        out.push_str("</sitemapindex>\n");
        return Some(out);
    }
    let chunk = chunks.get(page.unwrap_or(1).checked_sub(1)?)?;
    out.push_str("<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
    for url in *chunk {
        out.push_str(&format!("<url><loc>{}</loc></url>\n", xml_escape(url)));
    }
    out.push_str("</urlset>\n");
    Some(out)
}

pub(crate) fn product(
    url: &str,
    store: &VerifiedStore,
    entry: &crate::catalog::VerifiedListing,
    image: Option<&str>,
    amount: &str,
    currency: &str,
) -> String {
    let listing = &entry.listing;
    let mut value = json!({
        "@context": "https://schema.org",
        "@type": "Product",
        "name": listing.title,
        "description": if listing.description.trim().is_empty() { &listing.title } else { &listing.description },
        "sku": to_hex_id(entry),
        "category": listing.category,
        "brand": { "@type": "Brand", "name": store.store.name },
        "url": url,
        "offers": {
            "@type": "Offer",
            "url": url,
            "price": amount,
            "priceCurrency": currency,
            "availability": if listing.stock > 0 {
                "https://schema.org/InStock"
            } else {
                "https://schema.org/OutOfStock"
            },
            "seller": { "@type": "Organization", "name": store.store.name }
        }
    });
    if let Some(details) = &listing.details {
        let mut images = Vec::new();
        if let Some(first) = image {
            images.push(first.to_string());
            if let Some((base, _)) = first.rsplit_once("/media/") {
                for hash in details.images.iter().skip(1) {
                    images.push(format!("{base}/media/{}", crate::verify::to_hex(hash)));
                }
            }
        }
        if !images.is_empty() {
            value["image"] = json!(images);
        }
    }
    json_ld(&value)
}

fn to_hex_id(entry: &crate::catalog::VerifiedListing) -> String {
    crate::verify::to_hex(&entry.hash)
}
