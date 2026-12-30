//! Catalog import and export for OpenBazaar sellers.
//!
//! Supports:
//! - Shopify product CSVs (both current and older header names, multiline HTML,
//!   quoted commas, escaped quotes) with optional Shopify inventory CSV merge.
//! - Public Shopify `/products.json` stores, paginated through `egress.rs`.
//! - Generic CSVs with column mapping (including eBay and TCGplayer presets).
//! - Preview with per-product validation, dropped-field reporting, and re-import
//!   diffs backed by a private vault-sealed map (`catalog-import.obv`).
//! - Resumable one-at-a-time publishing into `create_own_listing` /
//!   `update_own_listing`, plus draft saving and RFC 4180 CSV export.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use openbazaar_protocol::public_text;
use rand::rngs::StdRng;
use rand::{RngCore, SeedableRng};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::escrow_mail::hex;
use crate::image_sanitize::{MAX_DIMENSION, MAX_PIXELS};
use crate::media::MAX_MEDIA;
use crate::own_listings::StoreError;
use crate::vault::Vault;
use crate::{Error, Node};

const FILE: &str = "catalog-import.obv";

pub(crate) const MAX_IMPORT_CSV_BYTES: usize = MAX_MEDIA;
const MAX_TITLE_CHARS: usize = 120;
const MAX_DESCRIPTION_CHARS: usize = 5_000;
const MAX_CATEGORY_CHARS: usize = 40;
const MAX_SKU_BYTES: usize = 40;
const MAX_AXES: usize = 3;
const MAX_AXIS_VALUES: usize = 16;
const MAX_VARIANTS: usize = 100;
const MAX_IMAGES: usize = 8;
const MAX_LISTINGS: usize = 500;
const MAX_DRAFTS: usize = 100;
const MAX_PRODUCTS_JSON_PAGES: usize = 20;
const PRODUCTS_JSON_PAGE_LIMIT: usize = 250;
const MAX_JSON_PAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_RAW_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_REDIRECTS: usize = 3;

const TRUSTED_SHOPIFY_IMAGE_HOSTS: &[&str] = &[
    "cdn.shopify.com",
    "cdn.shopifycdn.net",
    "shopify-assets.shopifycdn.com",
];

/// Persistent encrypted store for import mappings and the current resumable
/// import/publish session.
pub(crate) struct CatalogImportStore {
    path: PathBuf,
    vault: Vault,
    mappings: BTreeMap<String, ImportMapping>,
    session: Option<ImportSession>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportMapping {
    pub source: String,
    pub handle: String,
    pub listing_id: String,
    pub variant_ids: BTreeMap<String, String>,
    pub fingerprint: String,
    pub last_title: String,
    pub last_price: u64,
    pub last_currency: String,
    pub last_stock: u32,
    pub last_variant_count: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportDefaults {
    pub ship_from: String,
    pub currency: String,
    pub shipping: u64,
    pub returns_kind: String,
    pub returns_days: u16,
    pub returns_seller_pays: bool,
    pub category: String,
    pub taxonomy: u16,
}

impl Default for ImportDefaults {
    fn default() -> Self {
        Self {
            ship_from: "United States".to_string(),
            currency: "USD".to_string(),
            shipping: 0,
            returns_kind: "store".to_string(),
            returns_days: 30,
            returns_seller_pays: false,
            category: "Other".to_string(),
            taxonomy: 15,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ParsedVariant {
    pub options: Vec<String>,
    pub sku: String,
    pub price: u64,
    pub compare_at: Option<u64>,
    pub stock: u32,
    pub weight_g: u32,
    pub image_url: Option<String>,
    pub requires_shipping: bool,
    pub existing_variant_id: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportItem {
    pub handle: String,
    pub title: String,
    pub description: String,
    pub category: String,
    pub taxonomy: u16,
    pub kind: String,
    pub condition: String,
    pub vendor: String,
    pub specifics: BTreeMap<String, String>,
    pub price: u64,
    pub compare_at: Option<u64>,
    pub stock: u32,
    pub weight_g: u32,
    pub axes: Vec<(String, Vec<String>)>,
    pub variants: Vec<ParsedVariant>,
    pub image_urls: Vec<String>,
    pub uploaded_hashes: Vec<String>,
    pub gift_card: bool,
    pub stock_unknown: bool,
    pub stock_confirmed: bool,
    pub digital_needs_confirmation: bool,
    pub digital_confirmed: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub dropped: Vec<String>,
    pub diff_kind: String, // "new" | "updated" | "unchanged"
    pub diff_changes: Vec<String>,
    pub existing_listing_id: Option<String>,
    pub selected: bool,
    pub status: String, // "pending" | "draft" | "published" | "failed"
    pub published_listing_id: Option<String>,
    pub draft_id: Option<String>,
    pub last_error: Option<String>,
    pub fingerprint: String,
}

#[derive(Clone, Debug)]
pub(crate) struct ImportSession {
    pub session_id: String,
    pub source: String,
    pub source_kind: String,
    pub allowed_hosts: Vec<String>,
    pub consent_confirmed: bool,
    pub defaults: ImportDefaults,
    pub items: Vec<ImportItem>,
}

impl CatalogImportStore {
    pub(crate) fn open(dir: &Path, vault: Vault) -> Result<Self, Error> {
        let path = dir.join(FILE);
        let mut mappings = BTreeMap::new();
        let mut session = None;
        if let Some(bytes) = vault.read_sealed(&path)? {
            let value: Value = serde_json::from_slice(&bytes)
                .map_err(|_| Error::Detail(format!("{FILE} could not be read")))?;
            for entry in value["mappings"].as_array().into_iter().flatten() {
                if let Some(mapping) = mapping_from_value(entry) {
                    mappings.insert(mapping_key(&mapping.source, &mapping.handle), mapping);
                }
            }
            if !value["session"].is_null() {
                session = session_from_value(&value["session"]);
            }
        }
        Ok(Self { path, vault, mappings, session })
    }

    fn save(&self) -> Result<(), StoreError> {
        let mappings: Vec<Value> = self.mappings.values().map(mapping_to_value).collect();
        let session = self.session.as_ref().map(session_to_value).unwrap_or(Value::Null);
        let bytes = serde_json::to_vec(&json!({
            "v": 1,
            "mappings": mappings,
            "session": session,
        }))
        .map_err(|err| StoreError::Failed(err.to_string()))?;
        self.vault
            .write_sealed(&self.path, &bytes)
            .map_err(|err| StoreError::Failed(err.to_string()))
    }
}

fn mapping_key(source: &str, handle: &str) -> String {
    format!("{}\0{}", source.trim().to_ascii_lowercase(), handle.trim().to_ascii_lowercase())
}

fn variant_key(options: &[String], sku: &str) -> String {
    if !options.is_empty() {
        options.iter().map(|v| v.trim().to_ascii_lowercase()).collect::<Vec<_>>().join("\0")
    } else {
        sku.trim().to_ascii_lowercase()
    }
}

fn new_session_id() -> String {
    let mut bytes = [0u8; 8];
    StdRng::from_os_rng().fill_bytes(&mut bytes);
    hex(&bytes)
}

fn mapping_to_value(m: &ImportMapping) -> Value {
    json!({
        "source": m.source,
        "handle": m.handle,
        "listingId": m.listing_id,
        "variantIds": m.variant_ids,
        "fingerprint": m.fingerprint,
        "lastTitle": m.last_title,
        "lastPrice": m.last_price,
        "lastCurrency": m.last_currency,
        "lastStock": m.last_stock,
        "lastVariantCount": m.last_variant_count,
    })
}

fn mapping_from_value(v: &Value) -> Option<ImportMapping> {
    let source = v["source"].as_str()?.to_string();
    let handle = v["handle"].as_str()?.to_string();
    let listing_id = v["listingId"].as_str()?.to_string();
    let mut variant_ids = BTreeMap::new();
    if let Some(obj) = v["variantIds"].as_object() {
        for (k, val) in obj {
            if let Some(id) = val.as_str() {
                variant_ids.insert(k.clone(), id.to_string());
            }
        }
    }
    Some(ImportMapping {
        source,
        handle,
        listing_id,
        variant_ids,
        fingerprint: v["fingerprint"].as_str().unwrap_or("").to_string(),
        last_title: v["lastTitle"].as_str().unwrap_or("").to_string(),
        last_price: v["lastPrice"].as_u64().unwrap_or(0),
        last_currency: v["lastCurrency"].as_str().unwrap_or("USD").to_string(),
        last_stock: v["lastStock"].as_u64().unwrap_or(0) as u32,
        last_variant_count: v["lastVariantCount"].as_u64().unwrap_or(0) as usize,
    })
}

fn defaults_to_value(d: &ImportDefaults) -> Value {
    json!({
        "shipFrom": d.ship_from,
        "currency": d.currency,
        "shipping": d.shipping,
        "returnsKind": d.returns_kind,
        "returnsDays": d.returns_days,
        "returnsSellerPays": d.returns_seller_pays,
        "category": d.category,
        "taxonomy": d.taxonomy,
    })
}

fn defaults_from_value(v: &Value) -> Result<ImportDefaults, StoreError> {
    let base = ImportDefaults::default();
    if v.is_null() {
        return Ok(base);
    }
    let currency = v["currency"]
        .as_str()
        .unwrap_or(&base.currency)
        .trim()
        .to_ascii_uppercase();
    if currency != "SAT" && !crate::fiat::CURRENCIES.contains(&currency.as_str()) {
        return Err(StoreError::Invalid(
            "Choose a currency: SAT, USD, EUR, GBP, or JPY.".into(),
        ));
    }
    let ship_from = v["shipFrom"].as_str().unwrap_or(&base.ship_from).trim().to_string();
    if ship_from.is_empty() {
        return Err(StoreError::Invalid("Enter a ships-from country or region.".into()));
    }
    if public_text::check_region("shipFrom", &ship_from).is_err() {
        return Err(StoreError::Invalid(
            "Ships-from must be a country or region without commas or digits.".into(),
        ));
    }
    let shipping = v["shipping"].as_u64().unwrap_or(0);
    let returns_kind = v["returnsKind"].as_str().unwrap_or(&base.returns_kind).trim().to_string();
    if !matches!(returns_kind.as_str(), "store" | "none" | "days") {
        return Err(StoreError::Invalid(
            "Returns must be store, none, or days.".into(),
        ));
    }
    let returns_days = v["returnsDays"].as_u64().unwrap_or(30).min(365) as u16;
    let returns_seller_pays = v["returnsSellerPays"].as_bool().unwrap_or(false);
    let category = v["category"].as_str().unwrap_or(&base.category).trim().to_string();
    let taxonomy = v["taxonomy"].as_u64().unwrap_or(u64::from(base.taxonomy)).min(u64::from(u16::MAX)) as u16;
    Ok(ImportDefaults {
        ship_from,
        currency,
        shipping,
        returns_kind,
        returns_days,
        returns_seller_pays,
        category: if category.is_empty() { base.category } else { category },
        taxonomy,
    })
}

fn item_to_value(item: &ImportItem) -> Value {
    json!({
        "handle": item.handle,
        "title": item.title,
        "description": item.description,
        "category": item.category,
        "taxonomy": item.taxonomy,
        "kind": item.kind,
        "condition": item.condition,
        "vendor": item.vendor,
        "specifics": item.specifics,
        "price": item.price,
        "compareAt": item.compare_at,
        "stock": item.stock,
        "weightG": item.weight_g,
        "axes": item.axes.iter().map(|(n, vals)| json!({ "name": n, "values": vals })).collect::<Vec<_>>(),
        "variants": item.variants.iter().map(|v| json!({
            "options": v.options,
            "sku": v.sku,
            "price": v.price,
            "compareAt": v.compare_at,
            "stock": v.stock,
            "weightG": v.weight_g,
            "imageUrl": v.image_url,
            "requiresShipping": v.requires_shipping,
            "existingVariantId": v.existing_variant_id,
        })).collect::<Vec<_>>(),
        "imageUrls": item.image_urls,
        "uploadedHashes": item.uploaded_hashes,
        "giftCard": item.gift_card,
        "stockUnknown": item.stock_unknown,
        "stockConfirmed": item.stock_confirmed,
        "digitalNeedsConfirmation": item.digital_needs_confirmation,
        "digitalConfirmed": item.digital_confirmed,
        "errors": item.errors,
        "warnings": item.warnings,
        "dropped": item.dropped,
        "diffKind": item.diff_kind,
        "diffChanges": item.diff_changes,
        "existingListingId": item.existing_listing_id,
        "selected": item.selected,
        "status": item.status,
        "publishedListingId": item.published_listing_id,
        "draftId": item.draft_id,
        "lastError": item.last_error,
        "fingerprint": item.fingerprint,
        "canPublish": item_can_publish(item),
    })
}

fn item_from_value(v: &Value) -> Option<ImportItem> {
    let mut specifics = BTreeMap::new();
    if let Some(obj) = v["specifics"].as_object() {
        for (k, val) in obj {
            if let Some(s) = val.as_str() {
                specifics.insert(k.clone(), s.to_string());
            }
        }
    }
    let axes = v["axes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            (
                a["name"].as_str().unwrap_or("").to_string(),
                a["values"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let variants = v["variants"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|vr| ParsedVariant {
            options: vr["options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect(),
            sku: vr["sku"].as_str().unwrap_or("").to_string(),
            price: vr["price"].as_u64().unwrap_or(0),
            compare_at: vr["compareAt"].as_u64(),
            stock: vr["stock"].as_u64().unwrap_or(0) as u32,
            weight_g: vr["weightG"].as_u64().unwrap_or(0) as u32,
            image_url: vr["imageUrl"].as_str().map(str::to_string),
            requires_shipping: vr["requiresShipping"].as_bool().unwrap_or(true),
            existing_variant_id: vr["existingVariantId"].as_str().map(str::to_string),
        })
        .collect();
    let str_vec = |key: &str| -> Vec<String> {
        v[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(str::to_string))
            .collect()
    };
    Some(ImportItem {
        handle: v["handle"].as_str()?.to_string(),
        title: v["title"].as_str().unwrap_or("").to_string(),
        description: v["description"].as_str().unwrap_or("").to_string(),
        category: v["category"].as_str().unwrap_or("Other").to_string(),
        taxonomy: v["taxonomy"].as_u64().unwrap_or(15) as u16,
        kind: v["kind"].as_str().unwrap_or("physical").to_string(),
        condition: v["condition"].as_str().unwrap_or("new").to_string(),
        vendor: v["vendor"].as_str().unwrap_or("").to_string(),
        specifics,
        price: v["price"].as_u64().unwrap_or(0),
        compare_at: v["compareAt"].as_u64(),
        stock: v["stock"].as_u64().unwrap_or(0) as u32,
        weight_g: v["weightG"].as_u64().unwrap_or(0) as u32,
        axes,
        variants,
        image_urls: str_vec("imageUrls"),
        uploaded_hashes: str_vec("uploadedHashes"),
        gift_card: v["giftCard"].as_bool().unwrap_or(false),
        stock_unknown: v["stockUnknown"].as_bool().unwrap_or(false),
        stock_confirmed: v["stockConfirmed"].as_bool().unwrap_or(true),
        digital_needs_confirmation: v["digitalNeedsConfirmation"].as_bool().unwrap_or(false),
        digital_confirmed: v["digitalConfirmed"].as_bool().unwrap_or(true),
        errors: str_vec("errors"),
        warnings: str_vec("warnings"),
        dropped: str_vec("dropped"),
        diff_kind: v["diffKind"].as_str().unwrap_or("new").to_string(),
        diff_changes: str_vec("diffChanges"),
        existing_listing_id: v["existingListingId"].as_str().map(str::to_string),
        selected: v["selected"].as_bool().unwrap_or(true),
        status: v["status"].as_str().unwrap_or("pending").to_string(),
        published_listing_id: v["publishedListingId"].as_str().map(str::to_string),
        draft_id: v["draftId"].as_str().map(str::to_string),
        last_error: v["lastError"].as_str().map(str::to_string),
        fingerprint: v["fingerprint"].as_str().unwrap_or("").to_string(),
    })
}

fn session_to_value(s: &ImportSession) -> Value {
    let total = s.items.len();
    let published = s.items.iter().filter(|i| i.status == "published").count();
    let drafts = s.items.iter().filter(|i| i.status == "draft").count();
    let failed = s.items.iter().filter(|i| i.status == "failed").count();
    let pending = s.items.iter().filter(|i| i.status == "pending").count();
    let ready = s.items.iter().filter(|i| item_can_publish(i) && i.status != "published").count();
    let with_errors = s.items.iter().filter(|i| !i.errors.is_empty()).count();
    let has_remote_images = s.items.iter().any(|i| i.image_urls.iter().any(|u| u.starts_with("http")));
    json!({
        "sessionId": s.session_id,
        "source": s.source,
        "sourceKind": s.source_kind,
        "allowedHosts": s.allowed_hosts,
        "consentConfirmed": s.consent_confirmed,
        "defaults": defaults_to_value(&s.defaults),
        "hasRemoteImages": has_remote_images,
        "progress": {
            "total": total,
            "published": published,
            "drafts": drafts,
            "failed": failed,
            "pending": pending,
            "ready": ready,
            "withErrors": with_errors,
        },
        "items": s.items.iter().map(item_to_value).collect::<Vec<_>>(),
    })
}

fn session_from_value(v: &Value) -> Option<ImportSession> {
    let session_id = v["sessionId"].as_str()?.to_string();
    let source = v["source"].as_str()?.to_string();
    let source_kind = v["sourceKind"].as_str().unwrap_or("shopify-csv").to_string();
    let allowed_hosts = v["allowedHosts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect();
    let defaults = defaults_from_value(&v["defaults"]).unwrap_or_default();
    let items = v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(item_from_value)
        .collect();
    Some(ImportSession {
        session_id,
        source,
        source_kind,
        allowed_hosts,
        consent_confirmed: v["consentConfirmed"].as_bool().unwrap_or(false),
        defaults,
        items,
    })
}

fn item_can_publish(item: &ImportItem) -> bool {
    item.errors.is_empty()
        && (!item.stock_unknown || item.stock_confirmed)
        && (!item.digital_needs_confirmation || item.digital_confirmed)
        && (!item.image_urls.is_empty() || !item.uploaded_hashes.is_empty())
}

// ============================================================================
// RFC 4180 CSV parser & serializer
// ============================================================================

/// Parse an RFC 4180 CSV document, preserving multiline quoted fields,
/// quoted commas, and escaped double quotes (`""`).
pub(crate) fn parse_csv(input: &str) -> Vec<Vec<String>> {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = text.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|cell| !cell.trim().is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    if row.iter().any(|cell| !cell.trim().is_empty()) {
                        rows.push(std::mem::take(&mut row));
                    } else {
                        row.clear();
                    }
                }
                other => field.push(other),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        if row.iter().any(|cell| !cell.trim().is_empty()) {
            rows.push(row);
        }
    }
    rows
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

pub(crate) fn write_csv_row(out: &mut String, fields: &[String]) {
    for (idx, field) in fields.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&csv_escape(field));
    }
    out.push_str("\r\n");
}

// ============================================================================
// HTML to plain text
// ============================================================================

/// Convert Shopify/eBay HTML descriptions into clean plain text.
/// Drops `<script>` and `<style>` blocks completely.
pub(crate) fn html_to_plain_text(html: &str) -> String {
    let stripped = strip_tag_blocks(html, "script");
    let stripped = strip_tag_blocks(&stripped, "style");

    let mut out = String::with_capacity(stripped.len());
    let mut chars = stripped.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            let mut tag = String::new();
            for c in chars.by_ref() {
                if c == '>' {
                    break;
                }
                tag.push(c);
            }
            let lower = tag.trim().to_ascii_lowercase();
            let name = lower.split_whitespace().next().unwrap_or("");
            if matches!(
                name,
                "br" | "br/" | "/p" | "/div" | "/li" | "/tr" | "/h1" | "/h2" | "/h3" | "/h4" | "/h5" | "/h6" | "/blockquote"
            ) {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            } else if name == "li" {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("- ");
            }
        } else {
            out.push(ch);
        }
    }

    let decoded = decode_html_entities(&out);
    let mut cleaned = String::with_capacity(decoded.len());
    let mut blank_run = 0usize;
    for line in decoded.lines() {
        let trimmed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !cleaned.is_empty() {
                cleaned.push('\n');
            }
        } else {
            blank_run = 0;
            if !cleaned.is_empty() {
                cleaned.push('\n');
            }
            cleaned.push_str(&trimmed);
        }
    }
    cleaned.trim().to_string()
}

fn strip_tag_blocks(input: &str, tag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(input.len());
    let mut pos = 0usize;
    while let Some(start) = lower[pos..].find(&open) {
        let abs_start = pos + start;
        out.push_str(&input[pos..abs_start]);
        if let Some(end) = lower[abs_start..].find(&close) {
            pos = abs_start + end + close.len();
        } else {
            pos = input.len();
            break;
        }
    }
    out.push_str(&input[pos..]);
    out
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            let mut entity = String::new();
            let mut closed = false;
            for _ in 0..12 {
                match chars.peek().copied() {
                    Some(';') => {
                        chars.next();
                        closed = true;
                        break;
                    }
                    Some(c) if c.is_ascii_alphanumeric() || c == '#' => {
                        entity.push(c);
                        chars.next();
                    }
                    _ => break,
                }
            }
            if closed {
                let replacement = match entity.as_str() {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" | "#39" => Some("'".to_string()),
                    "nbsp" => Some(" ".to_string()),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16).ok().and_then(char::from_u32).map(|c| c.to_string())
                    }
                    s if s.starts_with('#') => {
                        s[1..].parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
                    }
                    _ => None,
                };
                if let Some(rep) = replacement {
                    out.push_str(&rep);
                    continue;
                }
                out.push('&');
                out.push_str(&entity);
                out.push(';');
            } else {
                out.push('&');
                out.push_str(&entity);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

// ============================================================================
// Price, category, and condition helpers
// ============================================================================

/// Parse a decimal price string (like `"$19.99"`, `"19.99"`, `"25000"`) into
/// integer minor units for `currency` (cents for USD/EUR/GBP, whole units for
/// JPY and SAT).
pub(crate) fn parse_price_minor(raw: &str, currency: &str) -> Option<u64> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
        .collect();
    if cleaned.is_empty() || cleaned.starts_with('-') {
        return None;
    }
    let zero_decimals = matches!(currency, "SAT" | "JPY");
    if let Some((whole, frac)) = cleaned.split_once('.') {
        if frac.contains('.') {
            return None;
        }
        let whole_n: u64 = if whole.is_empty() { 0 } else { whole.parse().ok()? };
        if zero_decimals {
            return Some(whole_n);
        }
        let frac_padded = match frac.len() {
            0 => "00".to_string(),
            1 => format!("{frac}0"),
            _ => frac[..2].to_string(),
        };
        let frac_n: u64 = frac_padded.parse().ok()?;
        whole_n.checked_mul(100)?.checked_add(frac_n)
    } else {
        let whole_n: u64 = cleaned.parse().ok()?;
        if zero_decimals {
            Some(whole_n)
        } else {
            whole_n.checked_mul(100)
        }
    }
}

fn format_price_decimal(minor: u64, currency: &str) -> String {
    if matches!(currency, "SAT" | "JPY") {
        minor.to_string()
    } else {
        format!("{}.{:02}", minor / 100, minor % 100)
    }
}

fn map_category(raw: &str, default_category: &str, default_taxonomy: u16) -> (String, u16) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (default_category.to_string(), default_taxonomy);
    }
    let lower = trimmed.to_ascii_lowercase();
    let taxonomy = if lower.contains("card") || lower.contains("collectib") || lower.contains("toy") || lower.contains("funko") || lower.contains("trading") || lower.contains("pokemon") || lower.contains("magic") {
        12 // Toys and hobbies / Collectibles
    } else if lower.contains("shoe") || lower.contains("sneaker") || lower.contains("apparel") || lower.contains("cloth") || lower.contains("shirt") || lower.contains("jacket") || lower.contains("hoodie") || lower.contains("fashion") {
        3 // Clothing and accessories
    } else if lower.contains("electronic") || lower.contains("computer") || lower.contains("phone") || lower.contains("hardware") || lower.contains("audio") {
        4 // Electronics
    } else if lower.contains("home") || lower.contains("kitchen") || lower.contains("ceramic") || lower.contains("mug") || lower.contains("furniture") {
        5 // Home and kitchen
    } else if lower.contains("book") || lower.contains("comic") || lower.contains("manga") || lower.contains("magazine") {
        2 // Books and media
    } else if lower.contains("art") || lower.contains("print") || lower.contains("craft") || lower.contains("handmade") {
        1 // Art and handmade
    } else if lower.contains("sport") || lower.contains("outdoor") || lower.contains("fitness") {
        11 // Sports and outdoors
    } else if lower.contains("health") || lower.contains("beauty") {
        6 // Health and beauty
    } else if lower.contains("jewelry") || lower.contains("watch") {
        7 // Jewelry and watches
    } else if lower.contains("music") || lower.contains("vinyl") || lower.contains("instrument") {
        10 // Music
    } else if lower.contains("food") || lower.contains("coffee") || lower.contains("tea") || lower.contains("grocery") {
        13 // Food and drink
    } else {
        default_taxonomy
    };
    // Keep last segment of Shopify hierarchical categories ("Apparel > Shoes > Sneakers")
    let leaf = trimmed.rsplit('>').next().unwrap_or(trimmed).trim();
    let mut cat: String = leaf.chars().take(MAX_CATEGORY_CHARS).collect();
    if cat.is_empty() {
        cat = default_category.to_string();
    }
    (cat, taxonomy)
}

fn map_condition(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.contains("new") && !lower.contains("like") && !lower.contains("near") {
        "new".to_string()
    } else if lower.contains("open") {
        "open-box".to_string()
    } else if lower.contains("like new") || lower.contains("near mint") || lower.contains("mint") || lower == "nm" {
        "like-new".to_string()
    } else if lower.contains("lightly played") || lower.contains("good") || lower == "lp" || lower.contains("used") {
        "good".to_string()
    } else if lower.contains("moderately played") || lower.contains("heavily played") || lower.contains("fair") || lower == "mp" || lower == "hp" {
        "fair".to_string()
    } else if lower.contains("damaged") || lower.contains("parts") || lower.contains("poor") {
        "for-parts".to_string()
    } else {
        "new".to_string()
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" | "y" => Some(true),
        "false" | "no" | "0" | "n" => Some(false),
        _ => None,
    }
}

fn is_video_or_3d_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path = lower.split('?').next().unwrap_or(&lower);
    path.ends_with(".mp4")
        || path.ends_with(".mov")
        || path.ends_with(".webm")
        || path.ends_with(".glb")
        || path.ends_with(".usdz")
        || path.ends_with(".m3u8")
        || lower.contains("youtube.com")
        || lower.contains("youtu.be")
        || lower.contains("vimeo.com")
}

// ============================================================================
// Shopify CSV & Inventory CSV parsing
// ============================================================================

struct HeaderIndex(BTreeMap<String, usize>);

impl HeaderIndex {
    fn from_row(row: &[String]) -> Self {
        let mut map = BTreeMap::new();
        for (i, h) in row.iter().enumerate() {
            let norm = h.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                map.entry(norm).or_insert(i);
            }
        }
        Self(map)
    }

    fn get<'a>(&self, row: &'a [String], names: &[&str]) -> &'a str {
        for name in names {
            if let Some(&idx) = self.0.get(&name.to_ascii_lowercase()) {
                if let Some(val) = row.get(idx) {
                    return val.trim();
                }
            }
        }
        ""
    }

    fn has_any(&self, names: &[&str]) -> bool {
        names.iter().any(|n| self.0.contains_key(&n.to_ascii_lowercase()))
    }

    fn keys_matching(&self, prefix: &str) -> Vec<(String, usize)> {
        let p = prefix.to_ascii_lowercase();
        self.0
            .iter()
            .filter(|(k, _)| k.starts_with(&p))
            .map(|(k, &v)| (k.clone(), v))
            .collect()
    }
}

/// Parse optional Shopify multi-location inventory CSV and sum quantities per
/// `(handle, options_key)` and `(handle, sku)`.
fn parse_shopify_inventory_csv(csv: &str) -> (BTreeMap<String, u32>, BTreeMap<String, u32>) {
    let mut by_options: BTreeMap<String, u32> = BTreeMap::new();
    let mut by_sku: BTreeMap<String, u32> = BTreeMap::new();
    let rows = parse_csv(csv);
    if rows.len() < 2 {
        return (by_options, by_sku);
    }
    let idx = HeaderIndex::from_row(&rows[0]);
    for row in &rows[1..] {
        let handle = idx.get(row, &["Handle", "URL handle"]).to_ascii_lowercase();
        if handle.is_empty() {
            continue;
        }
        let qty_raw = idx.get(row, &["Available", "On hand", "Inventory quantity", "Variant Inventory Qty"]);
        let Ok(qty_i) = qty_raw.parse::<i64>() else {
            continue;
        };
        let qty = qty_i.max(0).min(1_000_000) as u32;
        let sku = idx.get(row, &["SKU", "Variant SKU"]).to_ascii_lowercase();
        let mut opts = Vec::new();
        for names in [
            &["Option1 Value", "Option1 value"][..],
            &["Option2 Value", "Option2 value"][..],
            &["Option3 Value", "Option3 value"][..],
        ] {
            let val = idx.get(row, names);
            if !val.is_empty() && !val.eq_ignore_ascii_case("default title") {
                opts.push(val.to_ascii_lowercase());
            }
        }
        let opt_key = format!("{handle}\0{}", opts.join("\0"));
        *by_options.entry(opt_key).or_insert(0) = by_options.get(&format!("{handle}\0{}", opts.join("\0"))).copied().unwrap_or(0).saturating_add(qty).min(1_000_000);
        if !sku.is_empty() {
            let sku_key = format!("{handle}\0{sku}");
            let cur = by_sku.get(&sku_key).copied().unwrap_or(0);
            by_sku.insert(sku_key, cur.saturating_add(qty).min(1_000_000));
        }
    }
    (by_options, by_sku)
}

/// Detect CSV format and suggest a column mapping for the UI.
pub(crate) fn detect_csv_headers(csv: &str) -> Value {
    let rows = parse_csv(csv);
    let headers = rows.first().cloned().unwrap_or_default();
    let idx = HeaderIndex::from_row(&headers);
    let format = if idx.has_any(&["URL handle"]) && idx.has_any(&["Description", "Price"]) {
        "shopify-new"
    } else if idx.has_any(&["Handle"]) && idx.has_any(&["Body (HTML)", "Variant Price"]) {
        "shopify-old"
    } else if idx.has_any(&["Product Name"]) && idx.has_any(&["TCG Marketplace Price", "TCGplayer Id", "Set Name"]) {
        "tcgplayer"
    } else if idx.has_any(&["Item title", "Custom label (SKU)", "Start price", "PicURL"]) {
        "ebay"
    } else {
        "generic"
    };

    let pick = |candidates: &[&str]| -> Option<String> {
        for c in candidates {
            if let Some(&i) = idx.0.get(&c.to_ascii_lowercase()) {
                return headers.get(i).cloned();
            }
        }
        None
    };

    let suggested = json!({
        "handle": pick(&["URL handle", "Handle", "TCGplayer Id", "Item number", "SKU", "Custom label (SKU)"]),
        "title": pick(&["Title", "Product Name", "Item title", "Name"]),
        "description": pick(&["Description", "Body (HTML)", "Notes", "Set Name"]),
        "price": pick(&["Price", "Variant Price", "TCG Marketplace Price", "Start price", "Current price", "Market Price"]),
        "stock": pick(&["Inventory quantity", "Variant Inventory Qty", "Total Quantity", "Add to Quantity", "Quantity", "Available quantity", "Stock"]),
        "sku": pick(&["SKU", "Variant SKU", "Custom label (SKU)", "TCGplayer Id"]),
        "category": pick(&["Product Category", "Type", "Product Line", "Category name", "Category"]),
        "condition": pick(&["Condition", "Condition ID"]),
        "brand": pick(&["Vendor", "Brand", "Manufacturer", "Set Name"]),
        "image": pick(&["Product image URL", "Image Src", "PicURL", "Item photo URL", "Image URL", "Photo"]),
    });

    let sample_rows: Vec<Vec<String>> = rows.iter().skip(1).take(3).cloned().collect();
    json!({
        "format": format,
        "headers": headers,
        "rowCount": rows.len().saturating_sub(1),
        "sampleRows": sample_rows,
        "suggestedMapping": suggested,
    })
}

fn parse_shopify_csv_items(
    csv: &str,
    inventory_csv: Option<&str>,
    defaults: &ImportDefaults,
) -> Result<Vec<ImportItem>, StoreError> {
    let rows = parse_csv(csv);
    if rows.len() < 2 {
        return Err(StoreError::Invalid("The CSV has no product rows.".into()));
    }
    let idx = HeaderIndex::from_row(&rows[0]);
    if !idx.has_any(&["Handle", "URL handle"]) {
        return Err(StoreError::Invalid(
            "This does not look like a Shopify CSV (missing Handle or URL handle column).".into(),
        ));
    }

    let (inv_by_opts, inv_by_sku) = inventory_csv
        .map(parse_shopify_inventory_csv)
        .unwrap_or_default();
    let has_inv_csv = inventory_csv.map(|s| !s.trim().is_empty()).unwrap_or(false);
    let has_qty_col = idx.has_any(&["Variant Inventory Qty", "Inventory quantity", "Available", "On hand"]);

    // Group rows by handle in first-seen order
    let mut order: Vec<String> = Vec::new();
    let mut groups: BTreeMap<String, Vec<&Vec<String>>> = BTreeMap::new();
    for row in &rows[1..] {
        let handle = idx.get(row, &["Handle", "URL handle"]).to_string();
        if handle.is_empty() {
            continue;
        }
        if !groups.contains_key(&handle) {
            order.push(handle.clone());
        }
        groups.entry(handle).or_default().push(row);
    }

    let metafield_cols = idx.keys_matching("metafield:");
    let google_cols = idx.keys_matching("google shopping");
    let intl_price_cols = idx.keys_matching("price /");

    let mut items = Vec::with_capacity(order.len());
    for handle in order {
        let group = &groups[&handle];
        let first = group[0];

        let title = idx.get(first, &["Title"]).to_string();
        let raw_desc = idx.get(first, &["Body (HTML)", "Description"]);
        let description = html_to_plain_text(raw_desc);
        let vendor = idx.get(first, &["Vendor"]).to_string();
        let raw_cat = {
            let pc = idx.get(first, &["Product Category", "Category"]);
            if !pc.is_empty() { pc } else { idx.get(first, &["Type"]) }
        };
        let (category, taxonomy) = map_category(raw_cat, &defaults.category, defaults.taxonomy);
        let gift_card = parse_bool(idx.get(first, &["Gift Card", "Gift card"])).unwrap_or(false)
            || raw_cat.eq_ignore_ascii_case("gift cards");

        let mut dropped = BTreeSet::new();
        let warnings = Vec::new();
        let mut errors = Vec::new();

        if !idx.get(first, &["Tags"]).is_empty() {
            dropped.insert("Product tags".to_string());
        }
        if !idx.get(first, &["SEO Title"]).is_empty() || !idx.get(first, &["SEO Description"]).is_empty() {
            dropped.insert("SEO title and description".to_string());
        }
        if !idx.get(first, &["Cost per item"]).is_empty() {
            dropped.insert("Cost per item".to_string());
        }
        for (_, ci) in &metafield_cols {
            if group.iter().any(|r| r.get(*ci).map(|s| !s.trim().is_empty()).unwrap_or(false)) {
                dropped.insert("Metafields".to_string());
            }
        }
        for (_, ci) in &google_cols {
            if group.iter().any(|r| r.get(*ci).map(|s| !s.trim().is_empty()).unwrap_or(false)) {
                dropped.insert("Google Shopping fields".to_string());
            }
        }
        for (_, ci) in &intl_price_cols {
            if group.iter().any(|r| r.get(*ci).map(|s| !s.trim().is_empty()).unwrap_or(false)) {
                dropped.insert("International prices".to_string());
            }
        }

        // Option names from first row
        let mut option_names: Vec<String> = Vec::new();
        for names in [
            &["Option1 Name", "Option1 name"][..],
            &["Option2 Name", "Option2 name"][..],
            &["Option3 Name", "Option3 name"][..],
        ] {
            let name = idx.get(first, names);
            if !name.is_empty() {
                option_names.push(name.to_string());
            }
        }
        // Check if CSV has Option4+
        if idx.has_any(&["Option4 Name", "Option4 name"])
            && !idx.get(first, &["Option4 Name", "Option4 name"]).is_empty()
        {
            errors.push("Shopify product has more than 3 options (OpenBazaar supports at most 3).".into());
        }

        // Collect product images (with position) and variant rows
        let mut positioned_images: Vec<(usize, String)> = Vec::new();
        let mut raw_variants: Vec<ParsedVariant> = Vec::new();
        let mut stock_unknown = !has_qty_col && !has_inv_csv;

        for (row_idx, row) in group.iter().enumerate() {
            let img_src = idx.get(row, &["Image Src", "Product image URL"]);
            if !img_src.is_empty() {
                if is_video_or_3d_url(img_src) {
                    dropped.insert("Video or 3D media".to_string());
                } else {
                    let pos = idx
                        .get(row, &["Image Position", "Image position"])
                        .parse::<usize>()
                        .unwrap_or(row_idx + 1);
                    positioned_images.push((pos, img_src.to_string()));
                }
            }

            if !idx.get(row, &["Variant Barcode", "Barcode"]).is_empty() {
                dropped.insert("Barcodes".to_string());
            }
            if !idx.get(row, &["Variant Taxable", "Charge tax"]).is_empty() {
                dropped.insert("Tax settings".to_string());
            }

            let o1 = idx.get(row, &["Option1 Value", "Option1 value"]);
            let o2 = idx.get(row, &["Option2 Value", "Option2 value"]);
            let o3 = idx.get(row, &["Option3 Value", "Option3 value"]);
            let price_raw = idx.get(row, &["Variant Price", "Price"]);
            let sku = idx.get(row, &["Variant SKU", "SKU"]);

            // Image-only continuation row has no option values, no price, and no SKU
            if row_idx > 0 && o1.is_empty() && o2.is_empty() && o3.is_empty() && price_raw.is_empty() && sku.is_empty() {
                continue;
            }

            let price = parse_price_minor(price_raw, &defaults.currency).unwrap_or(0);
            let compare_raw = idx.get(row, &["Variant Compare At Price", "Compare-at price"]);
            let compare_at = if compare_raw.is_empty() {
                None
            } else {
                parse_price_minor(compare_raw, &defaults.currency).filter(|&p| p > 0)
            };

            let mut opts = Vec::new();
            if !o1.is_empty() {
                opts.push(o1.to_string());
            }
            if !o2.is_empty() {
                opts.push(o2.to_string());
            }
            if !o3.is_empty() {
                opts.push(o3.to_string());
            }

            let inv_opt_key = format!(
                "{}\0{}",
                handle.to_ascii_lowercase(),
                opts.iter()
                    .filter(|v| !v.eq_ignore_ascii_case("default title"))
                    .map(|v| v.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join("\0")
            );
            let inv_sku_key = format!("{}\0{}", handle.to_ascii_lowercase(), sku.to_ascii_lowercase());

            let qty_raw = idx.get(row, &["Variant Inventory Qty", "Inventory quantity", "Available", "On hand"]);
            let stock = if has_inv_csv {
                if let Some(&q) = inv_by_opts.get(&inv_opt_key).or_else(|| inv_by_sku.get(&inv_sku_key)) {
                    q
                } else if let Ok(q) = qty_raw.parse::<i64>() {
                    q.max(0).min(1_000_000) as u32
                } else {
                    stock_unknown = true;
                    0
                }
            } else if let Ok(q) = qty_raw.parse::<i64>() {
                q.max(0).min(1_000_000) as u32
            } else {
                stock_unknown = true;
                0
            };

            let weight_g = idx
                .get(row, &["Variant Grams", "Weight value (grams)"])
                .parse::<f64>()
                .ok()
                .map(|g| g.max(0.0).round() as u32)
                .unwrap_or(0);

            let requires_shipping = parse_bool(idx.get(row, &["Variant Requires Shipping", "Requires shipping"]))
                .unwrap_or(true);

            let var_img = idx.get(row, &["Variant Image", "Variant image URL"]);
            let image_url = if var_img.is_empty() || is_video_or_3d_url(var_img) {
                None
            } else {
                Some(var_img.to_string())
            };

            raw_variants.push(ParsedVariant {
                options: opts,
                sku: sku.to_string(),
                price,
                compare_at,
                stock,
                weight_g,
                image_url,
                requires_shipping,
                existing_variant_id: None,
            });
        }

        positioned_images.sort_by_key(|(pos, _)| *pos);
        let ordered_product_images: Vec<String> = positioned_images.into_iter().map(|(_, u)| u).collect();

        let item = finalize_parsed_item(
            handle,
            title,
            description,
            category,
            taxonomy,
            "new".to_string(),
            vendor,
            BTreeMap::new(),
            option_names,
            raw_variants,
            ordered_product_images,
            gift_card,
            stock_unknown,
            defaults,
            errors,
            warnings,
            dropped.into_iter().collect(),
        );
        items.push(item);
    }

    Ok(items)
}

// ============================================================================
// Generic CSV parsing (eBay, TCGplayer, custom column mapping)
// ============================================================================

fn parse_generic_csv_items(
    csv: &str,
    mapping: &Value,
    defaults: &ImportDefaults,
) -> Result<Vec<ImportItem>, StoreError> {
    let rows = parse_csv(csv);
    if rows.len() < 2 {
        return Err(StoreError::Invalid("The CSV has no product rows.".into()));
    }
    let idx = HeaderIndex::from_row(&rows[0]);
    let col = |key: &str| -> Option<&str> {
        mapping[key].as_str().map(str::trim).filter(|s| !s.is_empty())
    };
    let get_mapped = |row: &[String], key: &str| -> String {
        match col(key) {
            Some(name) => idx.get(row, &[name]).to_string(),
            None => String::new(),
        }
    };

    if col("title").is_none() || col("price").is_none() {
        return Err(StoreError::Invalid(
            "Map at least the Title and Price columns before importing.".into(),
        ));
    }

    let mut items = Vec::new();
    let mut seen_handles = BTreeSet::new();
    for (row_num, row) in rows[1..].iter().enumerate() {
        let title = get_mapped(row, "title");
        if title.is_empty() {
            continue;
        }
        let raw_handle = get_mapped(row, "handle");
        let base_handle = if !raw_handle.is_empty() {
            slugify(&raw_handle)
        } else {
            slugify(&format!("{title}-{}", row_num + 1))
        };
        let mut handle = base_handle.clone();
        let mut suffix = 2usize;
        while !seen_handles.insert(handle.clone()) {
            handle = format!("{base_handle}-{suffix}");
            suffix += 1;
        }

        let description = html_to_plain_text(&get_mapped(row, "description"));
        let price_raw = get_mapped(row, "price");
        let price = parse_price_minor(&price_raw, &defaults.currency).unwrap_or(0);
        let stock_raw = get_mapped(row, "stock");
        let (stock, stock_unknown) = if col("stock").is_none() || stock_raw.is_empty() {
            (0, true)
        } else if let Ok(q) = stock_raw.parse::<i64>() {
            (q.max(0).min(1_000_000) as u32, false)
        } else {
            (0, true)
        };
        let sku = get_mapped(row, "sku");
        let raw_cat = get_mapped(row, "category");
        let (category, taxonomy) = map_category(&raw_cat, &defaults.category, defaults.taxonomy);
        let condition = map_condition(&get_mapped(row, "condition"));
        let brand = get_mapped(row, "brand");
        let img_raw = get_mapped(row, "image");
        let image_urls: Vec<String> = img_raw
            .split(['|', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_video_or_3d_url(s))
            .map(str::to_string)
            .collect();

        let mut specifics = BTreeMap::new();
        if !sku.is_empty() {
            specifics.insert("sku".to_string(), sku.clone());
        }

        let single_variant = ParsedVariant {
            options: Vec::new(),
            sku,
            price,
            compare_at: None,
            stock,
            weight_g: 0,
            image_url: None,
            requires_shipping: true,
            existing_variant_id: None,
        };

        items.push(finalize_parsed_item(
            handle,
            title,
            description,
            category,
            taxonomy,
            condition,
            brand,
            specifics,
            Vec::new(),
            vec![single_variant],
            image_urls,
            false,
            stock_unknown,
            defaults,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ));
    }

    if items.is_empty() {
        return Err(StoreError::Invalid("No valid product rows were found in the CSV.".into()));
    }
    Ok(items)
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

// ============================================================================
// Public Shopify /products.json parsing & SSRF-safe network fetch
// ============================================================================

/// Returns true for private, loopback, link-local, unspecified, multicast,
/// CGNAT, documentation, or reserved IP addresses.
pub(crate) fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_v4(mapped);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // fc00::/7 ULA
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
                || (v6.segments()[0] == 0x2001 && v6.segments()[1] == 0x0db8) // doc
        }
    }
}

fn is_private_v4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
        || a == 0
        || (a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 198 && (b == 18 || b == 19)) // benchmark
        || a >= 240
}

fn host_is_allowed(host: &str, allowed_hosts: &[String]) -> bool {
    let h = host.to_ascii_lowercase();
    if allowed_hosts.iter().any(|a| a.eq_ignore_ascii_case(&h)) {
        return true;
    }
    if TRUSTED_SHOPIFY_IMAGE_HOSTS.iter().any(|&a| a == h) {
        return true;
    }
    // Allow subdomains of an explicitly allowed store domain (e.g. cdn.store.com)
    allowed_hosts.iter().any(|a| {
        let a_low = a.to_ascii_lowercase();
        h.ends_with(&format!(".{a_low}"))
    })
}

/// Validate that `raw_url` is HTTPS, has no credentials, targets an allowed host,
/// and does not point to a private/loopback/link-local address.
pub(crate) fn validate_remote_url(
    raw_url: &str,
    allowed_hosts: &[String],
    proxy_configured: bool,
) -> Result<url::Url, String> {
    let parsed = url::Url::parse(raw_url.trim()).map_err(|_| "That URL could not be read.".to_string())?;
    if parsed.scheme() != "https" {
        return Err("Only HTTPS URLs are allowed.".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URLs with embedded credentials are not allowed.".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "The URL is missing a host.".to_string())?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return Err("Private or local addresses are not allowed.".to_string());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        if is_private_ip(ip) {
            return Err("Private or local IP addresses are not allowed.".to_string());
        }
    }
    if !allowed_hosts.is_empty() && !host_is_allowed(&host, allowed_hosts) {
        return Err(format!("Host \"{host}\" is not part of the chosen store or its image hosts."));
    }
    // When connecting directly (no SOCKS proxy), resolve DNS and block private IPs.
    if !proxy_configured {
        let port = parsed.port_or_known_default().unwrap_or(443);
        let addrs: Vec<_> = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|_| format!("Could not resolve host \"{host}\"."))?
            .collect();
        if addrs.is_empty() {
            return Err(format!("Could not resolve host \"{host}\"."));
        }
        for addr in addrs {
            if is_private_ip(addr.ip()) {
                return Err("Refused connection to a private or local network address.".to_string());
            }
        }
    }
    Ok(parsed)
}

fn fetch_https_bytes(
    egress: &crate::Egress,
    raw_url: &str,
    allowed_hosts: &[String],
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let proxy_configured = egress.proxy.is_some();
    let agent = egress.ureq_agent(Duration::from_secs(10), Duration::from_secs(20))?;
    let mut current = validate_remote_url(raw_url, allowed_hosts, proxy_configured)?;

    for hop in 0..=MAX_REDIRECTS {
        let resp = match agent
            .get(current.as_str())
            .set("User-Agent", "OpenBazaar-Importer/0.1")
            .call()
        {
            Ok(resp) => resp,
            Err(ureq::Error::Status(code, resp)) if (300..400).contains(&code) => {
                if hop >= MAX_REDIRECTS {
                    return Err("Too many redirects.".to_string());
                }
                let loc = resp
                    .header("location")
                    .ok_or_else(|| "Redirect had no Location header.".to_string())?;
                let next = current
                    .join(loc)
                    .map_err(|_| "Redirect URL could not be read.".to_string())?;
                current = validate_remote_url(next.as_str(), allowed_hosts, proxy_configured)?;
                continue;
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(format!("The store answered HTTP {code}."));
            }
            Err(err) => {
                return Err(format!("Could not reach the store: {err}"));
            }
        };

        if let Some(len) = resp.header("content-length").and_then(|s| s.parse::<usize>().ok()) {
            if len > max_bytes {
                return Err("The remote file is larger than the safety limit.".to_string());
            }
        }
        let mut buf = Vec::new();
        resp.into_reader()
            .take((max_bytes + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|err| format!("Could not read response: {err}"))?;
        if buf.len() > max_bytes {
            return Err("The remote file exceeded the safety size limit.".to_string());
        }
        return Ok(buf);
    }
    Err("Too many redirects.".to_string())
}

fn normalize_store_origin(raw: &str) -> Result<(String, String), StoreError> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(StoreError::Invalid("Enter a store URL.".into()));
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    };
    let parsed = url::Url::parse(&with_scheme)
        .map_err(|_| StoreError::Invalid("Enter a valid HTTPS store URL.".into()))?;
    if parsed.scheme() != "https" {
        return Err(StoreError::Invalid("Only HTTPS store URLs are allowed.".into()));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| StoreError::Invalid("Enter a valid store host.".into()))?
        .to_ascii_lowercase();
    let origin = match parsed.port() {
        Some(port) => format!("https://{host}:{port}"),
        None => format!("https://{host}"),
    };
    Ok((origin, host))
}

/// Fetch paginated `/products.json` pages using `fetch_page(url)`.
pub(crate) fn parse_shopify_products_json_pages<F>(
    base_origin: &str,
    defaults: &ImportDefaults,
    mut fetch_page: F,
) -> Result<(Vec<ImportItem>, Vec<String>), StoreError>
where
    F: FnMut(&str) -> Result<Vec<u8>, String>,
{
    let mut items = Vec::new();
    let mut discovered_hosts = BTreeSet::new();
    if let Ok(u) = url::Url::parse(base_origin) {
        if let Some(h) = u.host_str() {
            discovered_hosts.insert(h.to_ascii_lowercase());
        }
    }

    for page in 1..=MAX_PRODUCTS_JSON_PAGES {
        let url = format!("{base_origin}/products.json?limit={PRODUCTS_JSON_PAGE_LIMIT}&page={page}");
        let bytes = fetch_page(&url).map_err(StoreError::Invalid)?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| StoreError::Invalid("That store did not return a Shopify products.json feed.".into()))?;
        let Some(products) = value["products"].as_array() else {
            return Err(StoreError::Invalid(
                "That store's products.json response did not include a products list.".into(),
            ));
        };
        if products.is_empty() {
            break;
        }
        for product in products {
            let item = parse_one_products_json(product, defaults, &mut discovered_hosts);
            items.push(item);
            if items.len() >= MAX_LISTINGS {
                break;
            }
        }
        if products.len() < PRODUCTS_JSON_PAGE_LIMIT || items.len() >= MAX_LISTINGS {
            break;
        }
    }

    if items.is_empty() {
        return Err(StoreError::Invalid("No products were found at /products.json.".into()));
    }
    Ok((items, discovered_hosts.into_iter().collect()))
}

fn parse_one_products_json(
    product: &Value,
    defaults: &ImportDefaults,
    discovered_hosts: &mut BTreeSet<String>,
) -> ImportItem {
    let handle = product["handle"].as_str().unwrap_or("").trim().to_string();
    let title = product["title"].as_str().unwrap_or("").trim().to_string();
    let description = html_to_plain_text(product["body_html"].as_str().unwrap_or(""));
    let vendor = product["vendor"].as_str().unwrap_or("").trim().to_string();
    let raw_type = product["product_type"].as_str().unwrap_or("");
    let (category, taxonomy) = map_category(raw_type, &defaults.category, defaults.taxonomy);
    let gift_card = raw_type.eq_ignore_ascii_case("gift cards")
        || raw_type.eq_ignore_ascii_case("gift card");

    let mut dropped = BTreeSet::new();
    let mut errors = Vec::new();
    if let Some(tags) = product["tags"].as_array() {
        if !tags.is_empty() {
            dropped.insert("Product tags".to_string());
        }
    } else if let Some(tags) = product["tags"].as_str() {
        if !tags.trim().is_empty() {
            dropped.insert("Product tags".to_string());
        }
    }

    let mut option_names = Vec::new();
    for opt in product["options"].as_array().into_iter().flatten() {
        if let Some(name) = opt["name"].as_str() {
            if !name.trim().is_empty() {
                option_names.push(name.trim().to_string());
            }
        }
    }
    if option_names.len() > MAX_AXES {
        errors.push(format!(
            "Product has {} options (OpenBazaar supports at most {MAX_AXES}).",
            option_names.len()
        ));
    }

    let mut image_urls = Vec::new();
    for img in product["images"].as_array().into_iter().flatten() {
        if let Some(src) = img["src"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            if is_video_or_3d_url(src) {
                dropped.insert("Video or 3D media".to_string());
            } else {
                if let Ok(u) = url::Url::parse(src) {
                    if let Some(h) = u.host_str() {
                        discovered_hosts.insert(h.to_ascii_lowercase());
                    }
                }
                image_urls.push(src.to_string());
            }
        }
    }

    let mut raw_variants = Vec::new();
    for vr in product["variants"].as_array().into_iter().flatten() {
        let mut opts = Vec::new();
        for key in ["option1", "option2", "option3"] {
            if let Some(val) = vr[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                opts.push(val.to_string());
            }
        }
        let price = vr["price"]
            .as_str()
            .and_then(|s| parse_price_minor(s, &defaults.currency))
            .unwrap_or(0);
        let compare_at = vr["compare_at_price"]
            .as_str()
            .and_then(|s| parse_price_minor(s, &defaults.currency))
            .filter(|&p| p > 0);
        let sku = vr["sku"].as_str().unwrap_or("").trim().to_string();
        let weight_g = vr["grams"].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
        let requires_shipping = vr["requires_shipping"].as_bool().unwrap_or(true);
        let image_url = vr["featured_image"]["src"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !is_video_or_3d_url(s))
            .map(|s| {
                if let Ok(u) = url::Url::parse(s) {
                    if let Some(h) = u.host_str() {
                        discovered_hosts.insert(h.to_ascii_lowercase());
                    }
                }
                s.to_string()
            });
        if vr["taxable"].is_boolean() {
            dropped.insert("Tax settings".to_string());
        }
        raw_variants.push(ParsedVariant {
            options: opts,
            sku,
            price,
            compare_at,
            // products.json does NOT include stock counts — never invent one!
            stock: 0,
            weight_g,
            image_url,
            requires_shipping,
            existing_variant_id: None,
        });
    }

    finalize_parsed_item(
        handle,
        title,
        description,
        category,
        taxonomy,
        "new".to_string(),
        vendor,
        BTreeMap::new(),
        option_names,
        raw_variants,
        image_urls,
        gift_card,
        true, // stock is always unknown in /products.json
        defaults,
        errors,
        Vec::new(),
        dropped.into_iter().collect(),
    )
}

// ============================================================================
// Validation, limit enforcement, and editor JSON mapping
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn finalize_parsed_item(
    handle: String,
    title: String,
    mut description: String,
    category: String,
    taxonomy: u16,
    condition: String,
    vendor: String,
    mut specifics: BTreeMap<String, String>,
    option_names: Vec<String>,
    raw_variants: Vec<ParsedVariant>,
    ordered_product_images: Vec<String>,
    gift_card: bool,
    stock_unknown: bool,
    defaults: &ImportDefaults,
    errors: Vec<String>,
    mut warnings: Vec<String>,
    mut dropped: Vec<String>,
) -> ImportItem {
    // Map vendor to brand specific, never to seller name
    if !vendor.is_empty() && !specifics.contains_key("brand") {
        specifics.insert("brand".to_string(), vendor.clone());
    }

    // Description overflow
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        let orig = description.chars().count();
        description = description.chars().take(MAX_DESCRIPTION_CHARS).collect();
        warnings.push(format!(
            "Description trimmed from {orig} to {MAX_DESCRIPTION_CHARS} characters."
        ));
    }

    // Prioritize variant images first, then product images, capped at MAX_IMAGES (8)
    let mut kept_images: Vec<String> = Vec::new();
    let mut total_unique_images = BTreeSet::new();
    for vr in &raw_variants {
        if let Some(url) = &vr.image_url {
            if total_unique_images.insert(url.clone()) && kept_images.len() < MAX_IMAGES {
                kept_images.push(url.clone());
            }
        }
    }
    for url in &ordered_product_images {
        if total_unique_images.insert(url.clone()) && kept_images.len() < MAX_IMAGES {
            kept_images.push(url.clone());
        }
    }
    if total_unique_images.len() > MAX_IMAGES {
        let extra = total_unique_images.len() - MAX_IMAGES;
        warnings.push(format!(
            "Kept {MAX_IMAGES} images (variant images first) and dropped {extra} extra."
        ));
        dropped.push(format!("{extra} extra image(s) beyond {MAX_IMAGES}"));
    }

    // Determine whether this is a single-variant default product ("Title" / "Default Title")
    let is_default_single = raw_variants.len() <= 1
        && raw_variants.first().map_or(true, |v| {
            v.options.is_empty()
                || (v.options.len() == 1
                    && v.options[0].eq_ignore_ascii_case("default title")
                    && option_names
                        .first()
                        .map_or(true, |n| n.eq_ignore_ascii_case("title")))
        });

    let all_digital = !raw_variants.is_empty() && raw_variants.iter().all(|v| !v.requires_shipping);
    let kind = if all_digital {
        "digital".to_string()
    } else {
        "physical".to_string()
    };

    let (axes, variants, base_price, compare_at, total_stock, weight_g) = if is_default_single {
        let v = raw_variants.first();
        let price = v.map(|x| x.price).unwrap_or(0);
        let cmp = v.and_then(|x| x.compare_at).and_then(|c| {
            if c > price && price > 0 {
                Some(c)
            } else {
                warnings.push("Compare-at price dropped because it was not above the listing price.".into());
                None
            }
        });
        let stock = v.map(|x| x.stock).unwrap_or(0);
        let weight_g = v.map(|x| x.weight_g).unwrap_or(0);
        if let Some(sku) = v.map(|x| x.sku.trim()).filter(|s| !s.is_empty()) {
            specifics.entry("sku".to_string()).or_insert_with(|| sku.to_string());
        }
        (Vec::new(), Vec::new(), price, cmp, stock, weight_g)
    } else {
        let axis_count = option_names
            .len()
            .max(raw_variants.iter().map(|v| v.options.len()).max().unwrap_or(0));
        let mut axes_out: Vec<(String, Vec<String>)> = (0..axis_count)
            .map(|i| {
                let name = option_names
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| format!("Option {}", i + 1));
                (name, Vec::new())
            })
            .collect();
        for vr in &raw_variants {
            for (i, val) in vr.options.iter().enumerate() {
                if let Some((_, vals)) = axes_out.get_mut(i) {
                    if !vals.iter().any(|existing| existing.eq_ignore_ascii_case(val)) {
                        vals.push(val.clone());
                    }
                }
            }
        }
        let min_price = raw_variants
            .iter()
            .map(|v| v.price)
            .filter(|&p| p > 0)
            .min()
            .unwrap_or(0);
        let max_price = raw_variants.iter().map(|v| v.price).max().unwrap_or(0);
        // Copy compare-at only when consistent and strictly greater than every variant price
        let distinct_cmp: BTreeSet<u64> = raw_variants.iter().filter_map(|v| v.compare_at).collect();
        let cmp = if distinct_cmp.is_empty() {
            None
        } else if distinct_cmp.len() == 1 {
            let val = *distinct_cmp.iter().next().unwrap();
            if val > max_price && min_price > 0 {
                Some(val)
            } else {
                warnings.push("Compare-at price dropped because it was not above every variant price.".into());
                None
            }
        } else {
            warnings.push("Per-variant compare-at prices differed; dropped because OpenBazaar stores one compare-at price per listing.".into());
            None
        };
        let total_stock: u32 = raw_variants
            .iter()
            .fold(0u32, |acc, v| acc.saturating_add(v.stock))
            .min(1_000_000);
        let weight_g = raw_variants.iter().map(|v| v.weight_g).max().unwrap_or(0);
        (axes_out, raw_variants, min_price, cmp, total_stock, weight_g)
    };

    let mut item = ImportItem {
        handle,
        title,
        description,
        category,
        taxonomy,
        kind,
        condition,
        vendor,
        specifics,
        price: base_price,
        compare_at,
        stock: total_stock,
        weight_g,
        axes,
        variants,
        image_urls: kept_images,
        uploaded_hashes: Vec::new(),
        gift_card,
        stock_unknown,
        stock_confirmed: !stock_unknown,
        digital_needs_confirmation: all_digital,
        digital_confirmed: !all_digital,
        errors,
        warnings,
        dropped,
        diff_kind: "new".to_string(),
        diff_changes: Vec::new(),
        existing_listing_id: None,
        selected: true,
        status: "pending".to_string(),
        published_listing_id: None,
        draft_id: None,
        last_error: None,
        fingerprint: String::new(),
    };
    validate_item(&mut item, defaults);
    item.fingerprint = compute_fingerprint(&item, defaults);
    item.selected = item.errors.is_empty();
    item
}

fn validate_item(item: &mut ImportItem, defaults: &ImportDefaults) {
    // Preserve any parse-time errors (like >3 options from CSV), then add live checks
    let mut errs = Vec::new();
    for e in &item.errors {
        if e.contains("more than 3 options") {
            errs.push(e.clone());
        }
    }

    if item.title.trim().is_empty() {
        errs.push("Title is missing.".into());
    } else if item.title.chars().count() > MAX_TITLE_CHARS {
        errs.push(format!(
            "Title is {} characters (max {MAX_TITLE_CHARS}).",
            item.title.chars().count()
        ));
    }
    if let Err(err) = public_text::check("title", &item.title) {
        errs.push(format!("Title contains private contact details ({err})."));
    }
    if let Err(err) = public_text::check("description", &item.description) {
        errs.push(format!("Description contains private contact details ({err})."));
    }
    if item.category.chars().count() > MAX_CATEGORY_CHARS {
        errs.push(format!("Category is over {MAX_CATEGORY_CHARS} characters."));
    }
    if let Err(err) = public_text::check("category", &item.category) {
        errs.push(format!("Category contains private contact details ({err})."));
    }
    for (k, v) in &item.specifics {
        if let Err(err) = public_text::check("specific", v) {
            errs.push(format!("Specific \"{k}\" contains private contact details ({err})."));
        }
    }

    if item.gift_card {
        errs.push("Flagged as a gift card. OpenBazaar does not generate gift card codes automatically.".into());
    }
    if item.price == 0 {
        errs.push("Price must be above zero.".into());
    }
    if item.image_urls.is_empty() && item.uploaded_hashes.is_empty() {
        errs.push("Add at least one image before publishing.".into());
    }

    if !item.variants.is_empty() {
        if defaults.currency == "SAT" {
            errs.push("Listings with variants need a fiat currency (USD, EUR, GBP, or JPY).".into());
        }
        if item.axes.len() > MAX_AXES {
            errs.push(format!(
                "Product has {} options (max {MAX_AXES}).",
                item.axes.len()
            ));
        }
        for (name, values) in &item.axes {
            if values.len() > MAX_AXIS_VALUES {
                errs.push(format!(
                    "Option \"{name}\" has {} values (max {MAX_AXIS_VALUES}).",
                    values.len()
                ));
            }
            if let Err(err) = public_text::check("option", name) {
                errs.push(format!("Option \"{name}\" contains private contact details ({err})."));
            }
            for val in values {
                if let Err(err) = public_text::check("option value", val) {
                    errs.push(format!("Option value \"{val}\" contains private contact details ({err})."));
                }
            }
        }
        if item.variants.len() > MAX_VARIANTS {
            errs.push(format!(
                "Product has {} variants (max {MAX_VARIANTS}).",
                item.variants.len()
            ));
        }
        for (idx, vr) in item.variants.iter().enumerate() {
            if vr.price == 0 {
                errs.push(format!("Variant #{} has a zero price.", idx + 1));
            }
            if vr.sku.len() > MAX_SKU_BYTES {
                errs.push(format!(
                    "Variant SKU \"{}\" is over {MAX_SKU_BYTES} bytes.",
                    vr.sku
                ));
            }
            if !vr.sku.is_empty() {
                if let Err(err) = public_text::check("sku", &vr.sku) {
                    errs.push(format!("Variant SKU \"{}\" contains private contact details ({err}).", vr.sku));
                }
            }
        }
    }

    if item.stock_unknown && !item.stock_confirmed {
        if !item.warnings.iter().any(|w| w.contains("Confirm stock")) {
            item.warnings.push("Stock is not in this feed. Confirm stock quantities before publishing.".into());
        }
    }
    if item.digital_needs_confirmation && !item.digital_confirmed {
        if !item.warnings.iter().any(|w| w.contains("digital good")) {
            item.warnings.push("No shipping required; confirm this is a digital good before publishing.".into());
        }
    }

    item.errors = errs;
}

fn compute_fingerprint(item: &ImportItem, defaults: &ImportDefaults) -> String {
    let payload = json!({
        "title": item.title,
        "description": item.description,
        "category": item.category,
        "kind": item.kind,
        "price": item.price,
        "currency": defaults.currency,
        "stock": item.stock,
        "compareAt": item.compare_at,
        "axes": item.axes,
        "variants": item.variants.iter().map(|v| (&v.options, &v.sku, v.price, v.stock)).collect::<Vec<_>>(),
        "images": item.image_urls,
    });
    let hash = Sha256::digest(payload.to_string().as_bytes());
    hex(&hash)
}

fn apply_reimport_diff(
    items: &mut [ImportItem],
    source: &str,
    defaults: &ImportDefaults,
    mappings: &BTreeMap<String, ImportMapping>,
    existing_ids: &BTreeSet<String>,
) {
    for item in items.iter_mut() {
        let key = mapping_key(source, &item.handle);
        if let Some(prev) = mappings.get(&key) {
            // Only treat as update if the listing still exists in own_listings (or preserve mapping)
            if existing_ids.contains(&prev.listing_id) {
                item.existing_listing_id = Some(prev.listing_id.clone());
                for vr in &mut item.variants {
                    let vk = variant_key(&vr.options, &vr.sku);
                    if let Some(vid) = prev.variant_ids.get(&vk) {
                        vr.existing_variant_id = Some(vid.clone());
                    }
                }
                if prev.fingerprint == item.fingerprint {
                    item.diff_kind = "unchanged".to_string();
                    item.selected = false;
                } else {
                    item.diff_kind = "updated".to_string();
                    let mut changes = Vec::new();
                    if prev.last_title != item.title {
                        changes.push("Title changed".to_string());
                    }
                    if prev.last_price != item.price || prev.last_currency != defaults.currency {
                        changes.push(format!(
                            "Price {} {} -> {} {}",
                            format_price_decimal(prev.last_price, &prev.last_currency),
                            prev.last_currency,
                            format_price_decimal(item.price, &defaults.currency),
                            defaults.currency
                        ));
                    }
                    if prev.last_stock != item.stock {
                        changes.push(format!("Stock {} -> {}", prev.last_stock, item.stock));
                    }
                    if prev.last_variant_count != item.variants.len() {
                        changes.push(format!(
                            "Variants {} -> {}",
                            prev.last_variant_count,
                            item.variants.len()
                        ));
                    }
                    if changes.is_empty() {
                        changes.push("Details or images changed".to_string());
                    }
                    item.diff_changes = changes;
                }
            }
        }
    }
}

/// Convert an `ImportItem` + uploaded media hashes into the exact editor JSON
/// accepted by `create_own_listing` and `update_own_listing`.
pub(crate) fn item_to_editor_json(
    item: &ImportItem,
    defaults: &ImportDefaults,
    image_hashes: &[String],
    url_to_index: &BTreeMap<String, u8>,
) -> Value {
    let mut body = json!({
        "title": item.title,
        "description": item.description,
        "category": item.category,
        "kind": item.kind,
        "shipFrom": if item.kind == "physical" { defaults.ship_from.as_str() } else { "" },
        "stock": item.stock,
        "images": image_hashes,
        "currency": defaults.currency,
        "price": item.price,
        "shipping": if item.kind == "physical" { defaults.shipping } else { 0 },
        "contentRating": "general",
        "contentTags": [],
    });

    // Version 7 commerce block requires a fiat currency
    if defaults.currency != "SAT" {
        let returns = match defaults.returns_kind.as_str() {
            "none" => json!({ "kind": "none" }),
            "days" => json!({
                "kind": "days",
                "days": defaults.returns_days,
                "sellerPays": defaults.returns_seller_pays,
            }),
            _ => json!({ "kind": "store" }),
        };
        let shipping = if item.kind == "physical" {
            json!({
                "weightG": item.weight_g,
                "dimsMm": [0, 0, 0],
                "handlingDays": 0,
                "freeOver": 0,
                "services": [],
                "pickup": "",
            })
        } else {
            Value::Null
        };
        let axes: Vec<Value> = item
            .axes
            .iter()
            .map(|(name, values)| json!({ "name": name, "values": values }))
            .collect();
        let variants: Vec<Value> = item
            .variants
            .iter()
            .map(|vr| {
                let img_idx = vr
                    .image_url
                    .as_ref()
                    .and_then(|u| url_to_index.get(u).copied())
                    .unwrap_or(0);
                let mut v = json!({
                    "options": vr.options,
                    "sku": vr.sku,
                    "price": vr.price,
                    "stock": vr.stock,
                    "image": img_idx,
                    "weightG": vr.weight_g,
                });
                if let Some(id) = &vr.existing_variant_id {
                    v["id"] = json!(id);
                }
                v
            })
            .collect();

        body["commerce"] = json!({
            "condition": item.condition,
            "conditionNote": "",
            "taxonomy": item.taxonomy,
            "specifics": item.specifics,
            "axes": axes,
            "variants": variants,
            "compareAt": item.compare_at.unwrap_or(0),
            "sale": Value::Null,
            "tiers": [],
            "acceptsOffers": false,
            "maxPerOrder": 0,
            "lotSize": 1,
            "availability": { "kind": "in-stock" },
            "shipping": shipping,
            "returns": returns,
        });
    }

    body
}

// ============================================================================
// Image conversion & resizing to fit MAX_MEDIA and image_sanitize limits
// ============================================================================

/// Ensure `bytes` fits within `MAX_MEDIA` (2 MiB) and `image_sanitize` limits,
/// resizing and re-encoding as JPEG if needed.
pub(crate) fn convert_image_for_media(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() <= MAX_MEDIA && crate::image_sanitize::prepare_image(bytes).is_ok() {
        return Ok(bytes.to_vec());
    }
    let img = image::load_from_memory(bytes)
        .map_err(|_| "Downloaded image could not be decoded.".to_string())?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("Downloaded image has zero dimensions.".to_string());
    }

    // Clamp to image_sanitize limits first, then step down until <= MAX_MEDIA
    let mut target_max = 2048u32.min(MAX_DIMENSION);
    if u64::from(w) * u64::from(h) > MAX_PIXELS || w > MAX_DIMENSION || h > MAX_DIMENSION {
        target_max = 2048;
    }
    let steps = [
        (target_max, 85u8),
        (1600, 82),
        (1200, 78),
        (900, 72),
        (640, 65),
    ];
    for (max_side, quality) in steps {
        let resized = if w > max_side || h > max_side {
            img.resize(max_side, max_side, image::imageops::FilterType::Triangle)
        } else {
            img.clone()
        };
        let rgb = resized.to_rgb8();
        let mut out = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        encoder
            .encode_image(&rgb)
            .map_err(|err| format!("Could not re-encode image: {err}"))?;
        if out.len() <= MAX_MEDIA && crate::image_sanitize::prepare_image(&out).is_ok() {
            return Ok(out);
        }
    }
    Err("Image is still too large after resizing.".to_string())
}

// ============================================================================
// Node HTTP-facing methods
// ============================================================================

impl Node {
    pub(crate) fn import_csv_headers(&self, body: &Value) -> Result<Value, StoreError> {
        let csv = body["csv"]
            .as_str()
            .ok_or_else(|| StoreError::Invalid("Provide a CSV file to inspect.".into()))?;
        if csv.len() > MAX_IMPORT_CSV_BYTES {
            return Err(StoreError::Invalid("That CSV file is larger than 2 MiB.".into()));
        }
        Ok(detect_csv_headers(csv))
    }

    pub(crate) fn import_preview_csv(&self, body: &Value) -> Result<Value, StoreError> {
        let csv = body["csv"]
            .as_str()
            .ok_or_else(|| StoreError::Invalid("Provide a CSV file to import.".into()))?;
        if csv.len() > MAX_IMPORT_CSV_BYTES {
            return Err(StoreError::Invalid("That CSV file is larger than 2 MiB.".into()));
        }
        let kind = body["kind"].as_str().unwrap_or("shopify");
        let defaults = defaults_from_value(&body["defaults"])?;
        let source = body["source"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(if kind == "generic" { "csv:generic" } else { "csv:shopify" })
            .to_string();

        let mut items = match kind {
            "shopify" => {
                let inv = body["inventoryCsv"].as_str().filter(|s| !s.trim().is_empty());
                parse_shopify_csv_items(csv, inv, &defaults)?
            }
            "generic" => parse_generic_csv_items(csv, &body["mapping"], &defaults)?,
            _ => return Err(StoreError::Invalid("Choose shopify or generic CSV import.".into())),
        };

        // Collect allowed hosts from image URLs present in the CSV + optional storeHost
        let mut allowed_hosts = BTreeSet::new();
        if let Some(h) = body["storeHost"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            allowed_hosts.insert(h.to_ascii_lowercase());
        }
        for item in &items {
            for u in &item.image_urls {
                if let Ok(parsed) = url::Url::parse(u) {
                    if let Some(h) = parsed.host_str() {
                        allowed_hosts.insert(h.to_ascii_lowercase());
                    }
                }
            }
        }

        let existing_ids: BTreeSet<String> = self
            .own_listings()
            .entries
            .iter()
            .filter_map(|e| e.listing.id().map(|id| hex(&id.0)))
            .collect();
        let existing_count = existing_ids.len();
        let draft_count = self.listing_drafts_value()?["drafts"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);

        let mut store = self.catalog_import.lock().unwrap();
        apply_reimport_diff(&mut items, &source, &defaults, &store.mappings, &existing_ids);

        let session = ImportSession {
            session_id: new_session_id(),
            source,
            source_kind: if kind == "generic" {
                "generic-csv".to_string()
            } else {
                "shopify-csv".to_string()
            },
            allowed_hosts: allowed_hosts.into_iter().collect(),
            consent_confirmed: body["consentConfirmed"].as_bool().unwrap_or(false),
            defaults,
            items,
        };
        let mut out = session_to_value(&session);
        out["capacity"] = json!({
            "listingsUsed": existing_count,
            "listingsMax": MAX_LISTINGS,
            "draftsUsed": draft_count,
            "draftsMax": MAX_DRAFTS,
        });
        store.session = Some(session);
        store.save()?;
        Ok(out)
    }

    pub(crate) fn import_preview_shopify_url(&self, body: &Value) -> Result<Value, StoreError> {
        if !body["consentConfirmed"].as_bool().unwrap_or(false) {
            return Err(StoreError::Invalid(
                "Confirm the privacy notice before fetching from your other store.".into(),
            ));
        }
        let store_url = body["storeUrl"]
            .as_str()
            .ok_or_else(|| StoreError::Invalid("Enter a Shopify store URL.".into()))?;
        let defaults = defaults_from_value(&body["defaults"])?;
        let (origin, host) = normalize_store_origin(store_url)?;
        let allowed_for_json = vec![host.clone()];
        let egress = self.local.egress.clone();

        let (mut items, discovered_hosts) =
            parse_shopify_products_json_pages(&origin, &defaults, |url| {
                fetch_https_bytes(&egress, url, &allowed_for_json, MAX_JSON_PAGE_BYTES)
            })?;

        let source = format!("shopify:{origin}");
        let existing_ids: BTreeSet<String> = self
            .own_listings()
            .entries
            .iter()
            .filter_map(|e| e.listing.id().map(|id| hex(&id.0)))
            .collect();
        let existing_count = existing_ids.len();
        let draft_count = self.listing_drafts_value()?["drafts"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);

        let mut store = self.catalog_import.lock().unwrap();
        apply_reimport_diff(&mut items, &source, &defaults, &store.mappings, &existing_ids);

        let session = ImportSession {
            session_id: new_session_id(),
            source,
            source_kind: "shopify-url".to_string(),
            allowed_hosts: discovered_hosts,
            consent_confirmed: true,
            defaults,
            items,
        };
        let mut out = session_to_value(&session);
        out["capacity"] = json!({
            "listingsUsed": existing_count,
            "listingsMax": MAX_LISTINGS,
            "draftsUsed": draft_count,
            "draftsMax": MAX_DRAFTS,
        });
        store.session = Some(session);
        store.save()?;
        Ok(out)
    }

    pub(crate) fn import_session_value(&self) -> Result<Value, StoreError> {
        let store = self.catalog_import.lock().unwrap();
        let existing_count = self.own_listings().entries.len();
        let draft_count = self.listing_drafts_value()?["drafts"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);
        match &store.session {
            Some(session) => {
                let mut out = session_to_value(session);
                out["capacity"] = json!({
                    "listingsUsed": existing_count,
                    "listingsMax": MAX_LISTINGS,
                    "draftsUsed": draft_count,
                    "draftsMax": MAX_DRAFTS,
                });
                Ok(json!({ "session": out }))
            }
            None => Ok(json!({ "session": Value::Null })),
        }
    }

    pub(crate) fn clear_import_session(&self) -> Result<Value, StoreError> {
        let mut store = self.catalog_import.lock().unwrap();
        store.session = None;
        store.save()?;
        Ok(json!({ "cleared": true }))
    }

    pub(crate) fn import_confirm_item(&self, body: &Value) -> Result<Value, StoreError> {
        let handle = body["handle"]
            .as_str()
            .ok_or_else(|| StoreError::Invalid("Choose a product handle to update.".into()))?;
        let mut store = self.catalog_import.lock().unwrap();
        let session = store
            .session
            .as_mut()
            .ok_or_else(|| StoreError::Invalid("No import session is open.".into()))?;
        let defaults = session.defaults.clone();
        let item = session
            .items
            .iter_mut()
            .find(|i| i.handle == handle)
            .ok_or(StoreError::NotFound)?;

        if let Some(sel) = body["selected"].as_bool() {
            item.selected = sel;
        }
        if let Some(stock) = body["stock"].as_u64() {
            item.stock = stock.min(1_000_000) as u32;
            item.stock_confirmed = true;
            if !item.variants.is_empty() && body["variantStocks"].is_null() {
                for vr in &mut item.variants {
                    vr.stock = item.stock;
                }
                item.stock = item
                    .variants
                    .iter()
                    .fold(0u32, |a, v| a.saturating_add(v.stock))
                    .min(1_000_000);
            }
        }
        if let Some(arr) = body["variantStocks"].as_array() {
            for (vr, val) in item.variants.iter_mut().zip(arr) {
                if let Some(q) = val.as_u64() {
                    vr.stock = q.min(1_000_000) as u32;
                }
            }
            item.stock = item
                .variants
                .iter()
                .fold(0u32, |a, v| a.saturating_add(v.stock))
                .min(1_000_000);
            item.stock_confirmed = true;
        }
        if let Some(confirmed) = body["stockConfirmed"].as_bool() {
            item.stock_confirmed = confirmed;
        }
        if let Some(confirmed) = body["digitalConfirmed"].as_bool() {
            item.digital_confirmed = confirmed;
        }
        if let Some(title) = body["title"].as_str() {
            item.title = title.trim().to_string();
        }
        if let Some(desc) = body["description"].as_str() {
            item.description = desc.trim().to_string();
        }
        if let Some(price) = body["price"].as_u64() {
            item.price = price;
        }
        if let Some(hashes) = body["uploadedHashes"].as_array() {
            item.uploaded_hashes = hashes
                .iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect();
        }

        validate_item(item, &defaults);
        item.fingerprint = compute_fingerprint(item, &defaults);
        let item_val = item_to_value(item);
        store.save()?;
        Ok(json!({ "item": item_val }))
    }

    pub(crate) fn import_save_draft(&self, body: &Value) -> Result<Value, StoreError> {
        let handle = body["handle"]
            .as_str()
            .ok_or_else(|| StoreError::Invalid("Choose a product handle to save as a draft.".into()))?;
        let consent = body["consentImageFetch"].as_bool().unwrap_or(false);
        let fetch_images = body["fetchImages"].as_bool().unwrap_or(false);

        let (item_clone, defaults, allowed_hosts, session_consent) = {
            let store = self.catalog_import.lock().unwrap();
            let session = store
                .session
                .as_ref()
                .ok_or_else(|| StoreError::Invalid("No import session is open.".into()))?;
            let item = session
                .items
                .iter()
                .find(|i| i.handle == handle)
                .ok_or(StoreError::NotFound)?;
            (
                item.clone(),
                session.defaults.clone(),
                session.allowed_hosts.clone(),
                session.consent_confirmed,
            )
        };

        let (hashes, url_to_index) = if fetch_images && !item_clone.image_urls.is_empty() {
            if !consent && !session_consent {
                return Err(StoreError::Invalid(
                    "Confirm the privacy notice before fetching images from your other store.".into(),
                ));
            }
            self.fetch_and_store_item_images(&item_clone, &allowed_hosts)?
        } else {
            (item_clone.uploaded_hashes.clone(), BTreeMap::new())
        };

        let editor = item_to_editor_json(&item_clone, &defaults, &hashes, &url_to_index);
        let saved = self.save_listing_draft(item_clone.draft_id.as_deref(), &editor)?;
        let draft_id = saved["draftId"].as_str().map(str::to_string);

        let mut store = self.catalog_import.lock().unwrap();
        if let Some(session) = store.session.as_mut() {
            if let Some(item) = session.items.iter_mut().find(|i| i.handle == handle) {
                item.status = "draft".to_string();
                item.draft_id = draft_id;
                item.uploaded_hashes = hashes;
                item.last_error = None;
            }
        }
        let progress = store.session.as_ref().map(|s| session_to_value(s)["progress"].clone());
        store.save()?;
        Ok(json!({ "draft": saved, "progress": progress }))
    }

    pub(crate) fn import_publish_one(&self, body: &Value) -> Result<Value, StoreError> {
        let handle = body["handle"]
            .as_str()
            .ok_or_else(|| StoreError::Invalid("Choose a product handle to publish.".into()))?;
        let consent = body["consentImageFetch"].as_bool().unwrap_or(false);

        let (mut item, defaults, allowed_hosts, source, session_consent) = {
            let store = self.catalog_import.lock().unwrap();
            let session = store
                .session
                .as_ref()
                .ok_or_else(|| StoreError::Invalid("No import session is open.".into()))?;
            let item = session
                .items
                .iter()
                .find(|i| i.handle == handle)
                .ok_or(StoreError::NotFound)?;
            (
                item.clone(),
                session.defaults.clone(),
                session.allowed_hosts.clone(),
                session.source.clone(),
                session.consent_confirmed,
            )
        };

        validate_item(&mut item, &defaults);
        if !item.errors.is_empty() {
            return Err(StoreError::Invalid(item.errors.join(" ")));
        }
        if item.stock_unknown && !item.stock_confirmed {
            return Err(StoreError::Invalid(
                "Confirm the stock quantity for this product before publishing.".into(),
            ));
        }
        if item.digital_needs_confirmation && !item.digital_confirmed {
            return Err(StoreError::Invalid(
                "Confirm that this product is a digital good before publishing.".into(),
            ));
        }

        // Resolve images: use pre-uploaded hashes, or fetch & convert remote URLs
        let (hashes, url_to_index) = if !item.uploaded_hashes.is_empty() {
            let mut map = BTreeMap::new();
            for (idx, url) in item.image_urls.iter().enumerate() {
                if idx < item.uploaded_hashes.len() {
                    map.insert(url.clone(), (idx + 1) as u8);
                }
            }
            (item.uploaded_hashes.clone(), map)
        } else if !item.image_urls.is_empty() {
            if !consent && !session_consent {
                return Err(StoreError::Invalid(
                    "Confirm the privacy notice before fetching images from your other store.".into(),
                ));
            }
            self.fetch_and_store_item_images(&item, &allowed_hosts)?
        } else {
            return Err(StoreError::Invalid(
                "Add at least one image before publishing.".into(),
            ));
        };

        if hashes.is_empty() {
            return Err(StoreError::Invalid(
                "Add at least one image before publishing.".into(),
            ));
        }

        let editor = item_to_editor_json(&item, &defaults, &hashes, &url_to_index);
        let published = match &item.existing_listing_id {
            Some(existing_id) => self.update_own_listing(existing_id, &editor),
            None => self.create_own_listing(&editor),
        };

        let listing_val = match published {
            Ok(v) => v,
            Err(err) => {
                let msg = match &err {
                    StoreError::Invalid(m) => m.clone(),
                    StoreError::Locked(_) => "Unlock your wallet to sign listings.".to_string(),
                    StoreError::NotFound => "Existing listing was not found.".to_string(),
                    StoreError::Failed(m) => m.clone(),
                };
                let mut store = self.catalog_import.lock().unwrap();
                if let Some(session) = store.session.as_mut() {
                    if let Some(it) = session.items.iter_mut().find(|i| i.handle == handle) {
                        it.status = "failed".to_string();
                        it.last_error = Some(msg);
                    }
                }
                let _ = store.save();
                return Err(err);
            }
        };

        // Record mapping (source + handle -> listingId + variantIds) and update resumable session
        let listing_id = listing_val["listingId"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let mut variant_ids = BTreeMap::new();
        if let Some(v_arr) = listing_val["commerce"]["variants"].as_array() {
            for (vr, signed_vr) in item.variants.iter().zip(v_arr) {
                if let Some(vid) = signed_vr["id"].as_str() {
                    variant_ids.insert(variant_key(&vr.options, &vr.sku), vid.to_string());
                }
            }
        }

        let mut store = self.catalog_import.lock().unwrap();
        if !listing_id.is_empty() {
            store.mappings.insert(
                mapping_key(&source, &item.handle),
                ImportMapping {
                    source: source.clone(),
                    handle: item.handle.clone(),
                    listing_id: listing_id.clone(),
                    variant_ids,
                    fingerprint: item.fingerprint.clone(),
                    last_title: item.title.clone(),
                    last_price: item.price,
                    last_currency: defaults.currency.clone(),
                    last_stock: item.stock,
                    last_variant_count: item.variants.len(),
                },
            );
        }
        if let Some(session) = store.session.as_mut() {
            if let Some(it) = session.items.iter_mut().find(|i| i.handle == handle) {
                it.status = "published".to_string();
                it.published_listing_id = Some(listing_id.clone());
                it.existing_listing_id = Some(listing_id);
                it.uploaded_hashes = hashes;
                it.last_error = None;
            }
        }
        let progress = store.session.as_ref().map(|s| session_to_value(s)["progress"].clone());
        let item_out = store
            .session
            .as_ref()
            .and_then(|s| s.items.iter().find(|i| i.handle == handle))
            .map(item_to_value);
        store.save()?;
        Ok(json!({
            "item": item_out,
            "listing": listing_val,
            "progress": progress,
        }))
    }

    fn fetch_and_store_item_images(
        &self,
        item: &ImportItem,
        allowed_hosts: &[String],
    ) -> Result<(Vec<String>, BTreeMap<String, u8>), StoreError> {
        let mut hashes = Vec::new();
        let mut url_to_index = BTreeMap::new();
        for url in item.image_urls.iter().take(MAX_IMAGES) {
            // Allow already-stored 64-char SHA-256 hashes (e.g. from local uploads or re-export)
            if let Some(raw_hash) = crate::stores::unhex32(url) {
                if self.media.get(&raw_hash).is_some() {
                    let h = hex(&raw_hash);
                    let pos = if let Some(existing) = hashes.iter().position(|x| x == &h) {
                        (existing + 1) as u8
                    } else {
                        hashes.push(h);
                        hashes.len() as u8
                    };
                    url_to_index.insert(url.clone(), pos);
                    continue;
                }
            }
            let raw = fetch_https_bytes(&self.local.egress, url, allowed_hosts, MAX_RAW_IMAGE_BYTES)
                .map_err(StoreError::Invalid)?;
            let prepared = convert_image_for_media(&raw).map_err(StoreError::Invalid)?;
            let (hash, _) = self.media.put(&prepared).map_err(StoreError::Invalid)?;
            let hex_hash = hex(&hash);
            let pos = if let Some(existing) = hashes.iter().position(|x| x == &hex_hash) {
                (existing + 1) as u8
            } else {
                hashes.push(hex_hash);
                hashes.len() as u8
            };
            url_to_index.insert(url.clone(), pos);
        }
        Ok((hashes, url_to_index))
    }

    /// Export all of this store's own listings as an RFC 4180 CSV.
    pub(crate) fn export_listings_csv(&self) -> Result<String, StoreError> {
        let own = self.own_listings();
        let mut out = String::new();
        let header = vec![
            "Listing ID".to_string(),
            "Title".to_string(),
            "Description".to_string(),
            "Category".to_string(),
            "Kind".to_string(),
            "Ships From".to_string(),
            "Currency".to_string(),
            "Price".to_string(),
            "Shipping".to_string(),
            "Compare-at Price".to_string(),
            "Stock".to_string(),
            "Condition".to_string(),
            "Option1 Name".to_string(),
            "Option1 Value".to_string(),
            "Option2 Name".to_string(),
            "Option2 Value".to_string(),
            "Option3 Name".to_string(),
            "Option3 Value".to_string(),
            "Variant SKU".to_string(),
            "Variant Price".to_string(),
            "Variant Stock".to_string(),
            "Variant Weight (g)".to_string(),
            "Image Hashes".to_string(),
        ];
        write_csv_row(&mut out, &header);

        for entry in &own.entries {
            let listing = &entry.listing;
            let id = listing.id().map(|id| hex(&id.0)).unwrap_or_default();
            let details = listing.details.as_ref();
            let (currency, price, shipping) = match details.and_then(|d| d.price.as_ref()) {
                Some(fiat) => (fiat.currency.as_str(), fiat.amount, fiat.shipping),
                None => ("SAT", listing.price_sats, listing.shipping_sats),
            };
            let images = details
                .map(|d| d.images.iter().map(|h| hex(h)).collect::<Vec<_>>().join("|"))
                .unwrap_or_default();
            let condition = listing
                .commerce
                .as_ref()
                .map(|c| c.condition.as_str())
                .unwrap_or("new");
            let compare_at = listing
                .commerce
                .as_ref()
                .map(|c| c.pricing.compare_at)
                .filter(|&p| p > 0)
                .map(|p| format_price_decimal(p, currency))
                .unwrap_or_default();

            let has_variants = listing
                .commerce
                .as_ref()
                .map(|c| !c.variants.variants.is_empty())
                .unwrap_or(false);

            if let Some(commerce) = listing.commerce.as_ref().filter(|_| has_variants) {
                let axes = &commerce.variants.axes;
                for (v_idx, vr) in commerce.variants.variants.iter().enumerate() {
                    let opt = |i: usize| -> (String, String) {
                        match axes.get(i) {
                            Some(ax) => (
                                ax.name.clone(),
                                vr.choice
                                    .get(i)
                                    .and_then(|&ci| ax.values.get(ci as usize))
                                    .cloned()
                                    .unwrap_or_default(),
                            ),
                            None => (String::new(), String::new()),
                        }
                    };
                    let (o1n, o1v) = opt(0);
                    let (o2n, o2v) = opt(1);
                    let (o3n, o3v) = opt(2);
                    let v_price = if vr.price > 0 { vr.price } else { price };
                    write_csv_row(
                        &mut out,
                        &[
                            id.clone(),
                            if v_idx == 0 { listing.title.clone() } else { String::new() },
                            if v_idx == 0 { listing.description.clone() } else { String::new() },
                            if v_idx == 0 { listing.category.clone() } else { String::new() },
                            if v_idx == 0 { listing.kind.as_str().to_string() } else { String::new() },
                            if v_idx == 0 { listing.ship_from.clone() } else { String::new() },
                            currency.to_string(),
                            format_price_decimal(price, currency),
                            format_price_decimal(shipping, currency),
                            if v_idx == 0 { compare_at.clone() } else { String::new() },
                            listing.stock.to_string(),
                            if v_idx == 0 { condition.to_string() } else { String::new() },
                            o1n,
                            o1v,
                            o2n,
                            o2v,
                            o3n,
                            o3v,
                            vr.sku.clone(),
                            format_price_decimal(v_price, currency),
                            vr.stock.to_string(),
                            vr.weight_g.to_string(),
                            if v_idx == 0 { images.clone() } else { String::new() },
                        ],
                    );
                }
            } else {
                write_csv_row(
                    &mut out,
                    &[
                        id,
                        listing.title.clone(),
                        listing.description.clone(),
                        listing.category.clone(),
                        listing.kind.as_str().to_string(),
                        listing.ship_from.clone(),
                        currency.to_string(),
                        format_price_decimal(price, currency),
                        format_price_decimal(shipping, currency),
                        compare_at,
                        listing.stock.to_string(),
                        condition.to_string(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        String::new(),
                        images,
                    ],
                );
            }
        }
        Ok(out)
    }
}

