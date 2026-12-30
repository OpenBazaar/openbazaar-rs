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

/// Official brand mark SVGs for payment rails (inline, no CDN).
fn rail_icon_svg(rail: &str) -> &'static str {
    match rail {
        "ln" => {
            r##"<svg class="rail-icon" width="16" height="16" viewBox="0 0 32 32" aria-hidden="true" focusable="false"><circle cx="16" cy="16" r="16" fill="#792EE5"/><path fill="#F5B700" d="M18.8 6.2 9.5 17.4h5.2l-1.5 8.4 9.3-11.2h-5.2l1.5-8.4z"/></svg>"##
        }
        "xmr" => {
            r##"<svg class="rail-icon" width="16" height="16" viewBox="0 0 32 32" aria-hidden="true" focusable="false"><circle cx="16" cy="16" r="16" fill="#FF6600"/><path fill="#fff" d="M8 22V10.8l8 8.4 8-8.4V22h-2.4v-6.6l-5.6 5.9-5.6-5.9V22H8z"/></svg>"##
        }
        "zec" => {
            r##"<svg class="rail-icon" width="16" height="16" viewBox="0 0 32 32" aria-hidden="true" focusable="false"><circle cx="16" cy="16" r="16" fill="#F4B728"/><path fill="#000" d="M11 9.2h10v2.4h-5.1l5.1 9.2V23H11v-2.4h5.1L11 11.4V9.2z"/></svg>"##
        }
        "fiat" | "card" => {
            r##"<svg class="rail-icon" width="16" height="16" viewBox="0 0 32 32" aria-hidden="true" focusable="false"><rect x="2" y="7" width="28" height="18" rx="3" fill="#1F6FEB"/><rect x="2" y="11" width="28" height="4" fill="#0B1F3A"/><rect x="6" y="19" width="10" height="2.5" rx="1" fill="#fff" opacity=".9"/></svg>"##
        }
        _ => {
            r##"<svg class="rail-icon" width="16" height="16" viewBox="0 0 32 32" aria-hidden="true" focusable="false"><circle cx="16" cy="16" r="16" fill="#F7931A"/><path fill="#fff" d="M21.8 14.2c.3-2.1-1.3-3.2-3.4-3.9l.7-2.8-1.7-.4-.7 2.7c-.4-.1-.9-.2-1.4-.3l.7-2.7-1.7-.4-.7 2.8c-.3-.1-.7-.2-1-.3l-2.3-.6-.4 1.8s1.2.3 1.2.3c.7.2.8.6.7.9l-.7 3c0 0 .1 0 .2 0l-.2.1-1 4.2c-.1.2-.2.6-.7.4 0 0-1.2-.3-1.2-.3l-.8 1.8 2.1.5c.4.1.8.2 1.2.3l-.7 2.9 1.7.4.7-2.8c.5.1.9.2 1.4.3l-.7 2.8 1.7.4.7-2.9c3 .6 5.2.3 6.2-2.4.8-2.2-.1-3.4-1.7-4.2 1.2-.3 2.1-1.1 2.3-2.8zm-4 5.6c-.6 2.3-4.3 1-5.5.7l1-3.9c1.2.3 5.1 1 4.5 3.2zm.5-5.6c-.5 2-3.6 1-4.6.7l.9-3.5c1 .3 4.2.8 3.7 2.8z"/></svg>"##
        }
    }
}

fn provider_link(label: &str, href: &str, primary: bool) -> String {
    let class = if primary { "cta cta-primary" } else { "cta cta-secondary" };
    format!(
        r#"<a class="{class}" href="{href}" target="_blank" rel="noopener noreferrer">{label}</a>"#,
        class = class,
        href = esc(href),
        label = esc(label),
    )
}

#[derive(Clone, Debug, PartialEq)]
enum MoonPayAmount {
    Fiat { currency: String, amount: String },
    Crypto(String),
}

fn moonpay_url(currency: &str, address: &str, amount: Option<&MoonPayAmount>) -> String {
    let mut url = format!(
        "https://buy.moonpay.com/?currencyCode={}&walletAddress={}",
        currency,
        urlencoding_lite(address)
    );
    match amount {
        Some(MoonPayAmount::Fiat { currency, amount }) => {
            url.push_str(&format!("&baseCurrencyCode={}&baseCurrencyAmount={amount}", currency));
        }
        Some(MoonPayAmount::Crypto(amount)) => {
            url.push_str(&format!("&quoteCurrencyAmount={amount}"));
        }
        None => {}
    }
    url
}

fn urlencoding_lite(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The order total in the currency the buyer agreed to, as exact major units.
fn moonpay_amount(status: &serde_json::Value, rail: &str) -> Option<MoonPayAmount> {
    let quote = &status["quote"];
    if !quote.is_null() {
        let currency = quote.get("currency")?.as_str()?.to_ascii_uppercase();
        let total = quote.get("total")?.as_u64()?;
        if total == 0
            || currency.len() != 3
            || !currency.bytes().all(|b| b.is_ascii_uppercase())
            || matches!(currency.as_str(), "BTC" | "SAT" | "XMR" | "ZEC")
        {
            return None;
        }
        let scale = openbazaar_protocol::FiatPrice::scale(&currency);
        let amount = if scale == 1 {
            total.to_string()
        } else {
            format!("{}.{:02}", total / scale, total % scale)
        };
        return Some(MoonPayAmount::Fiat {
            currency: currency.to_ascii_lowercase(),
            amount,
        });
    }
    // Orders priced only in crypto: buy the exact amount of that cryptocurrency.
    if rail == "zec" {
        let amount = status["payment"]["amountZec"].as_str()?.trim();
        let valid = !amount.is_empty()
            && amount.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && amount.parse::<f64>().is_ok_and(|n| n.is_finite() && n > 0.0);
        return valid.then(|| MoonPayAmount::Crypto(amount.to_string()));
    }
    if matches!(rail, "btc" | "bitcoin" | "onchain" | "fiat" | "card") {
        let sats = status["amountSats"].as_u64().filter(|n| *n > 0)?;
        return Some(MoonPayAmount::Crypto(format_btc_amount_html(sats)));
    }
    None
}

/// Non-custodial card / Apple Pay / bank on-ramp buttons for the payment page.
fn fiat_onramp_html(
    rail: &str,
    address: &str,
    invoice: &str,
    fiat: Option<&MoonPayAmount>,
    prefer_fiat: bool,
) -> String {
    let mut links = String::new();
    match rail {
        "ln" => {
            links.push_str(&provider_link("Strike", "https://strike.me", prefer_fiat));
            links.push_str(&provider_link("Cash App", "https://cash.app", false));
            links.push_str(&provider_link(
                "MoonPay",
                "https://buy.moonpay.com/?currencyCode=btc",
                false,
            ));
            links.push_str(&provider_link(
                "Coinbase",
                "https://pay.coinbase.com/buy/bitcoin",
                false,
            ));
            if !invoice.is_empty() {
                links.push_str(&format!(
                    r#"<button type="button" class="cta cta-secondary" data-copy-text="{}">Copy invoice</button>"#,
                    esc(invoice)
                ));
            }
        }
        "xmr" => {
            links.push_str(&provider_link("RetoSwap", "https://retoswap.com", prefer_fiat));
            let trocador = if address.is_empty() {
                "https://trocador.app/".to_string()
            } else {
                format!(
                    "https://trocador.app/?ticker_from=btc&ticker_to=xmr&address={}",
                    urlencoding_lite(address)
                )
            };
            links.push_str(&provider_link("Trocador", &trocador, false));
            links.push_str(&provider_link(
                "Cake / MoonPay",
                "https://buy.moonpay.com/?currencyCode=xmr",
                false,
            ));
        }
        "zec" => {
            let moon = if address.is_empty() {
                "https://buy.moonpay.com/?currencyCode=zec".to_string()
            } else {
                moonpay_url("zec", address, fiat)
            };
            links.push_str(&provider_link("MoonPay", &moon, prefer_fiat));
            links.push_str(&provider_link(
                "Coinbase",
                "https://pay.coinbase.com/buy/select-asset?defaultAsset=ZEC",
                false,
            ));
            links.push_str(&provider_link("Trocador", "https://trocador.app/", false));
        }
        _ => {
            let moon = if address.is_empty() {
                "https://buy.moonpay.com/?currencyCode=btc".to_string()
            } else {
                moonpay_url("btc", address, fiat)
            };
            links.push_str(&provider_link("MoonPay", &moon, prefer_fiat));
            links.push_str(&provider_link(
                "Coinbase",
                "https://pay.coinbase.com/buy/bitcoin",
                false,
            ));
            links.push_str(&provider_link("Strike", "https://strike.me", false));
            links.push_str(&provider_link("Cash App", "https://cash.app", false));
        }
    }
    let blurb = match rail {
        "ln" => "Pay the Lightning invoice from Strike or Cash App with USD/card/bank, or buy BTC elsewhere and open a Lightning wallet. OpenBazaar never holds funds.",
        "xmr" => "Buy or swap into Monero with a non-custodial provider, then send the exact XMR amount to this order subaddress. OpenBazaar never holds funds.",
        "zec" => "Buy ZEC with card / Apple Pay / bank and send it directly to the seller's order address. OpenBazaar never holds funds.",
        _ => "Buy exact BTC with card, Apple Pay, or bank—sent directly to the seller's order address. OpenBazaar never holds funds.",
    };
    let class = if prefer_fiat {
        "ob-fiat-onramp is-primary"
    } else {
        "ob-fiat-onramp"
    };
    format!(
        r##"<section class="{class}" id="ob-fiat-onramp">
  <h2>{icon} Pay with Card / Apple Pay / Bank</h2>
  <p>{blurb}</p>
  <div class="ob-fiat-providers">{links}</div>
  <p class="ob-fiat-note">Opens the provider in your browser over clearnet. Provider KYC may apply. OpenBazaar never sees your card and never holds coins.</p>
</section>"##,
        class = class,
        icon = rail_icon_svg("fiat"),
        blurb = blurb,
        links = links,
    )
}

fn open_in_app_cta(deep: &str, class: &str) -> String {
    format!(
        r#"<div class="ob-open-app">
  <a class="{class}" href="{deep}" data-ob-deeplink="{deep}">Open in OpenBazaar</a>
  <div class="ob-deeplink-fallback" hidden>
    <p>App didn't open? Copy the link or install OpenBazaar.</p>
    <div class="ob-deeplink-actions">
      <button type="button" class="cta cta-secondary" data-copy-text="{deep}">Copy openbazaar:// link</button>
      <a class="cta cta-secondary" href="{install}" rel="noopener noreferrer">Get OpenBazaar</a>
    </div>
  </div>
</div>"#,
        class = class,
        deep = esc(deep),
        install = INSTALL_URL,
    )
}

fn site_css() -> &'static str {
    // Tokens mirror apps/mobile/public/marketplace.css (product theme).
    // Dark-first defaults; OS light via prefers-color-scheme.
    r#"
@font-face {
  font-family: "Instrument Sans"; font-style: normal; font-weight: 400 600; font-display: swap;
  src: url("/assets/fonts/instrument-sans-latin-ext-v4.woff2") format("woff2");
  unicode-range: U+0100-02BA, U+02BD-02C5, U+02C7-02CC, U+02CE-02D7, U+02DD-02FF, U+0304, U+0308, U+0329, U+1D00-1DBF, U+1E00-1E9F, U+1EF2-1EFF, U+2020, U+20A0-20AB, U+20AD-20C4, U+2113, U+2C60-2C7F, U+A720-A7FF;
}
@font-face {
  font-family: "Instrument Sans"; font-style: normal; font-weight: 400 600; font-display: swap;
  src: url("/assets/fonts/instrument-sans-latin-v4.woff2") format("woff2");
  unicode-range: U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD;
}
:root {
  color-scheme: dark;
  --ob-ink: #F9FAFB;
  --ob-paper: #0B0F17;
  --ob-line: #1F2937;
  --ob-line-hover: #374151;
  --ob-surface: #111827;
  --ob-subtle: #111827;
  --ob-secondary: #9CA3AF;
  --ob-muted: #9CA3AF;
  --ob-brand: #2563EB;
  --ob-brand-hover: #3B82F6;
  --ob-selected: #1E3A5F;
  --ob-gutter: clamp(20px, 2.5vw, 40px);
  --ob-content-max: 1400px;
  --ob-mainnet-fg: #b7dccb;
  --ob-mainnet-bg: #17241e;
  --ob-mainnet-border: #2a4036;
  --ob-mainnet-dot: #6fbf9a;
  --ob-testnet-fg: #eed29a;
  --ob-testnet-bg: #231f17;
  --ob-testnet-border: #3a3121;
  --ob-testnet-dot: #e0ab4c;
}
@media (prefers-color-scheme: light) {
  :root {
    color-scheme: light;
    --ob-ink: #173b58;
    --ob-paper: #f8fafc;
    --ob-line: #dce4ed;
    --ob-line-hover: #c5ced8;
    --ob-surface: #ffffff;
    --ob-subtle: #edf3f9;
    --ob-secondary: #536779;
    --ob-muted: #617588;
    --ob-brand: #1062a9;
    --ob-brand-hover: #025a92;
    --ob-selected: #dcecfb;
    --ob-mainnet-fg: #1f5c45;
    --ob-mainnet-bg: #eef6f1;
    --ob-mainnet-border: #cfe0d6;
    --ob-mainnet-dot: #3d8f6e;
    --ob-testnet-fg: #6b4a0e;
    --ob-testnet-bg: #fbf4e2;
    --ob-testnet-border: #efe3c4;
    --ob-testnet-dot: #c08a2a;
  }
}
* { box-sizing: border-box; }
html, body {
  max-width: 100%;
  overflow-x: clip;
}
body {
  margin: 0;
  min-height: 100vh;
  font: 14px/1.5 "Instrument Sans", "Segoe UI", system-ui, -apple-system, sans-serif;
  color: var(--ob-ink);
  background: var(--ob-paper);
}
a { color: var(--ob-brand); }
header.site {
  display: flex; flex-wrap: wrap; align-items: center; gap: 12px 16px;
  width: 100%; box-sizing: border-box; min-width: 0;
  min-height: 72px; padding: 12px var(--ob-gutter);
  border-bottom: 1px solid var(--ob-line); background: var(--ob-paper);
  position: sticky; top: 0; z-index: 5;
}
/* Narrow viewports: sticky header wraps taller — keep store/listing content clear. */
@media (max-width: 720px) {
  header.site {
    position: static;
    min-height: 0;
  }
  main { padding-top: 20px; }
  .store-head, .hero.listing { scroll-margin-top: 12px; }
  .store-head { margin-top: 4px; }
}
a.brand {
  display: inline-flex; align-items: center; gap: 10px;
  color: var(--ob-ink); text-decoration: none; flex: 0 0 auto;
  font-size: 22px; font-weight: 500; letter-spacing: -1px;
}
a.brand .mark {
  width: 42px; height: 42px; border-radius: 8px; overflow: hidden;
  background: #071824; display: grid; place-items: center; flex-shrink: 0;
}
@media (prefers-color-scheme: light) {
  a.brand .mark { background: transparent; border-radius: 0; }
}
a.brand .mark img { width: 42px; height: 42px; display: block; object-fit: contain; }
header.site .search {
  flex: 1 1 320px; max-width: min(960px, 100%); min-width: 0; margin-inline: 8px;
  display: flex; align-items: stretch; gap: 0;
  background: var(--ob-surface); border: 1px solid var(--ob-line); border-radius: 6px;
  min-height: 48px; overflow: hidden;
}
header.site .search:focus-within {
  border-color: var(--ob-brand);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--ob-brand) 15%, transparent);
}
header.site .search input {
  flex: 1; min-width: 0; border: 0; background: transparent; color: var(--ob-ink);
  padding: 0 14px; font: inherit; font-size: 16px; outline: none;
}
header.site .search input::placeholder { color: var(--ob-muted); }
header.site .search button {
  border: 0; border-left: 1px solid var(--ob-line); background: transparent;
  color: var(--ob-secondary); padding: 0 16px; font: inherit; font-weight: 500;
  font-size: 14px; cursor: pointer;
}
header.site .search button:hover { color: var(--ob-ink); background: var(--ob-subtle); }
.cta {
  display: inline-flex; align-items: center; justify-content: center;
  min-height: 36px; padding: 8px 14px; border-radius: 8px; text-decoration: none;
  font: inherit; font-weight: 500; font-size: 14px; cursor: pointer; border: 1px solid transparent;
}
.cta-primary { background: var(--ob-brand); color: #fff; border-color: var(--ob-brand); }
.cta-primary:hover { background: var(--ob-brand-hover); border-color: var(--ob-brand-hover); }
.cta-secondary { background: var(--ob-surface); color: var(--ob-ink); border-color: var(--ob-line); }
.cta-secondary:hover { background: var(--ob-subtle); border-color: var(--ob-brand); }
.network-badge {
  display: inline-flex; align-items: center; gap: 8px;
  min-height: 36px; padding: 0 12px; border-radius: 999px;
  border: 1px solid var(--ob-mainnet-border); background: var(--ob-mainnet-bg);
  color: var(--ob-mainnet-fg); font-size: 13px; font-weight: 500; white-space: nowrap;
}
.network-badge .dot {
  width: 6px; height: 6px; border-radius: 50%; background: var(--ob-mainnet-dot); flex-shrink: 0;
}
.network-badge.is-testnet {
  color: var(--ob-testnet-fg); background: var(--ob-testnet-bg); border-color: var(--ob-testnet-border);
}
.network-badge.is-testnet .dot { background: var(--ob-testnet-dot); }
.header-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; margin-left: auto; }
main {
  max-width: var(--ob-content-max); width: 100%; min-width: 0;
  margin: 0 auto; padding: 28px var(--ob-gutter) 64px; box-sizing: border-box;
}
.page-intro { margin: 0 0 20px; color: var(--ob-secondary); font-size: 15px; max-width: 40rem; line-height: 1.55; }
.hero { display: grid; gap: 28px; }
@media (min-width: 860px) {
  .hero.listing { grid-template-columns: minmax(0, 1.05fr) minmax(0, 1fr); align-items: start; }
}
.card-media {
  background: var(--ob-subtle); border: 1px solid var(--ob-line); border-radius: 8px; overflow: hidden;
  aspect-ratio: 1; display: flex; align-items: center; justify-content: center;
}
.card-media img { width: 100%; height: 100%; object-fit: cover; }
.placeholder { color: var(--ob-muted); font-size: 14px; }
h1 {
  font-size: 30px; font-weight: 500; line-height: 1.25; letter-spacing: -0.7px;
  margin: 0 0 8px;
}
.tagline, .meta { color: var(--ob-secondary); margin: 0 0 12px; font-size: 14px; }
.meta a { color: var(--ob-secondary); text-decoration: none; }
.meta a:hover { color: var(--ob-brand); }
.price { font-size: 22px; font-weight: 600; margin: 0 0 18px; font-variant-numeric: tabular-nums; }
.price-sub { display: block; font-size: 13px; font-weight: 400; color: var(--ob-secondary); margin-top: 4px; }
.cta-row { display: flex; flex-wrap: wrap; gap: 12px; margin: 18px 0; align-items: flex-start; }
.ob-open-app { display: grid; gap: 10px; justify-items: start; min-width: 0; }
.ob-deeplink-fallback {
  width: min(28rem, 100%); padding: 12px 14px; border-radius: 12px;
  border: 1px solid var(--ob-line); background: var(--ob-subtle);
  display: grid; gap: 10px; font-size: 13px; color: var(--ob-secondary); line-height: 1.45;
}
.ob-deeplink-fallback[hidden] { display: none !important; }
.ob-deeplink-fallback p { margin: 0; }
.ob-deeplink-actions { display: flex; flex-wrap: wrap; gap: 8px; }
.ob-deeplink-fallback .cta, .ob-deeplink-fallback button.cta {
  min-height: 40px; font-size: 13px; width: auto; padding: 0 14px; cursor: pointer;
}
.toolbar {
  display: flex; flex-wrap: wrap; gap: 12px 16px; align-items: center;
  margin: 0 0 20px;
}
.tabs { display: inline-flex; gap: 4px; }
.tabs a {
  text-decoration: none; color: var(--ob-secondary); padding: 8px 12px; border-radius: 8px;
  font-size: 14px; font-weight: 500; border: 1px solid transparent;
}
.tabs a:hover { background: var(--ob-subtle); color: var(--ob-ink); }
.tabs a.is-active {
  background: var(--ob-selected); color: var(--ob-ink);
  box-shadow: inset 0 -2px 0 var(--ob-brand);
}
.pills { display: flex; flex-wrap: wrap; gap: 8px; }
.pills a {
  text-decoration: none; color: var(--ob-secondary); border: 1px solid var(--ob-line);
  background: var(--ob-surface); padding: 7px 12px; border-radius: 999px; font-size: 13px; font-weight: 500;
}
.pills a:hover { background: var(--ob-subtle); border-color: var(--ob-brand); color: var(--ob-ink); }
.pills a.is-active { background: var(--ob-brand); border-color: var(--ob-brand); color: #fff; }
.grid {
  display: grid; gap: 28px 20px;
  grid-template-columns: repeat(auto-fill, minmax(min(100%, 200px), 1fr));
}
.tile {
  text-decoration: none; color: inherit; display: flex; flex-direction: column; gap: 10px;
  background: transparent; border: 0; border-radius: 0;
}
.tile .thumb {
  aspect-ratio: 1; background: var(--ob-subtle); border: 1px solid var(--ob-line);
  border-radius: 8px; overflow: hidden;
}
.tile:hover .thumb { border-color: var(--ob-line-hover); }
.tile .thumb img { width: 100%; height: 100%; object-fit: cover; display: block; transition: transform 180ms ease; }
.tile:hover .thumb img { transform: scale(1.045); }
.tile .body { display: grid; gap: 4px; padding: 0 2px; }
.tile h2 {
  font-size: 16px; font-weight: 500; margin: 0; line-height: 1.35;
  min-height: 2.7em; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden;
}
.tile .store { margin: 0; font-size: 13px; color: var(--ob-secondary); }
.tile .price { font-size: 16px; font-weight: 600; margin: 0; }
.cat-badge {
  display: inline-flex; width: fit-content; padding: 2px 8px; border-radius: 999px;
  background: var(--ob-subtle); border: 1px solid var(--ob-line);
  color: var(--ob-secondary); font-size: 12px; font-weight: 500;
}
.about { white-space: pre-wrap; line-height: 1.65; color: var(--ob-secondary); font-size: 15px; }
.banner-note {
  margin: 0 0 20px; color: var(--ob-muted); font-size: 13px; line-height: 1.5;
}
.empty {
  display: flex; flex-direction: column; align-items: center; justify-content: center;
  text-align: center; gap: 10px; min-height: 280px; padding: 48px 20px;
  color: var(--ob-secondary); font-size: 15px; line-height: 1.65; max-width: 28rem; margin: 0 auto;
}
.empty strong { color: var(--ob-ink); font-size: 22px; font-weight: 500; letter-spacing: -0.4px; }
footer.site-foot {
  margin-top: 48px; padding-top: 20px; border-top: 1px solid var(--ob-line);
  color: var(--ob-muted); font-size: 13px; line-height: 1.55;
}
.banner {
  width: 100%; max-height: 180px; object-fit: cover; border: 1px solid var(--ob-line);
  margin-bottom: 20px; border-radius: 10px; background: var(--ob-subtle);
}
.store-head { display: flex; gap: 16px; align-items: center; margin-bottom: 12px; }
.avatar {
  width: 64px; height: 64px; border-radius: 12px; object-fit: cover;
  border: 3px solid var(--ob-surface); background: var(--ob-selected);
  display: flex; align-items: center; justify-content: center; font-size: 1.4rem; font-weight: 600;
}
.store-tile {
  border: 1px solid var(--ob-line); border-radius: 10px; background: var(--ob-surface);
  overflow: hidden; gap: 0;
}
.store-tile:hover { border-color: var(--ob-line-hover); }
.store-tile .thumb {
  aspect-ratio: auto; height: 76px; border: 0; border-radius: 0;
  background: color-mix(in srgb, var(--ob-selected) 55%, var(--ob-surface));
  display: grid; place-items: center;
}
.store-tile .thumb .avatar { margin-top: 24px; width: 48px; height: 48px; }
.store-tile .body { padding: 28px 16px 16px; gap: 6px; }
.store-tile h2 { min-height: 0; font-weight: 600; }
.checkout {
  margin-top: 28px; padding: 22px; border: 1px solid var(--ob-line); border-radius: 16px;
  background: color-mix(in srgb, var(--ob-surface) 92%, var(--ob-paper));
  display: grid; gap: 18px; max-width: 36rem; width: 100%; box-sizing: border-box;
}
.checkout h2 {
  margin: 0; font-size: 20px; font-weight: 650; letter-spacing: -0.35px;
}
.checkout > .meta { margin: -6px 0 0; }
.checkout .field { display: grid; gap: 8px; }
.checkout label, .checkout .field-label {
  font-size: 13px; font-weight: 550; color: var(--ob-secondary);
}
.checkout input, .checkout select, .checkout textarea {
  font: inherit; font-size: 16px; color: var(--ob-ink);
  background: var(--ob-paper); border: 1px solid var(--ob-line); border-radius: 10px;
  padding: 12px 14px; width: 100%; box-sizing: border-box;
}
.checkout input:focus, .checkout select:focus, .checkout textarea:focus {
  outline: none; border-color: var(--ob-brand);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--ob-brand) 18%, transparent);
}
.checkout .row { display: grid; gap: 12px; }
@media (min-width: 560px) {
  .checkout .row.two { grid-template-columns: 1fr 1fr; }
  .checkout .row.three { grid-template-columns: 1fr 1fr 1fr; }
}
.sr-only {
  position: absolute; width: 1px; height: 1px; padding: 0; margin: -1px;
  overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap; border: 0;
}
.ship-fields {
  display: grid; gap: 18px; margin: 0; padding: 0; border: 0; min-width: 0;
}
.rail-pills, .option-pills {
  display: flex; flex-wrap: wrap; gap: 8px; min-width: 0; max-width: 100%;
}
.rail-pills label, .option-pills label {
  position: relative; cursor: pointer; margin: 0; min-width: 0;
}
/* Visually hidden radios — never use off-screen left offsets (they widen scrollWidth). */
.rail-pills input, .option-pills input, .ship-cards input {
  position: absolute; opacity: 0; width: 1px; height: 1px; margin: 0;
  overflow: hidden; clip-path: inset(50%); pointer-events: none;
}
.rail-pills span, .option-pills span {
  display: inline-flex; align-items: center; justify-content: center; gap: 8px;
  min-height: 40px; padding: 0 14px; border-radius: 999px;
  border: 1px solid var(--ob-line); background: var(--ob-paper);
  color: var(--ob-ink); font-size: 14px; font-weight: 550;
  transition: border-color .15s ease, background .15s ease, color .15s ease;
  max-width: 100%;
}
.rail-icon, .pay-rail-icon {
  width: 16px; height: 16px; flex-shrink: 0; display: block;
}
.pay-rail-icon { width: 18px; height: 18px; }
.rail-pills input:checked + span, .option-pills input:checked + span {
  border-color: var(--ob-brand); background: var(--ob-selected); color: #fff;
}
.rail-pills input:focus-visible + span, .option-pills input:focus-visible + span {
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--ob-brand) 22%, transparent);
}
.ship-cards { display: grid; gap: 10px; min-width: 0; max-width: 100%; }
.ship-cards label {
  position: relative;
  display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 8px 12px; align-items: center;
  margin: 0; padding: 12px 14px; border-radius: 12px; border: 1px solid var(--ob-line);
  background: var(--ob-paper); cursor: pointer; min-width: 0; max-width: 100%;
}
.ship-cards .ship-name { font-weight: 600; color: var(--ob-ink); font-size: 14px; }
.ship-cards .ship-meta { grid-column: 1 / -1; color: var(--ob-muted); font-size: 12px; }
.ship-cards .ship-price { font-variant-numeric: tabular-nums; font-weight: 600; font-size: 14px; }
.ship-cards label:has(input:checked) {
  border-color: var(--ob-brand); background: color-mix(in srgb, var(--ob-selected) 55%, var(--ob-paper));
}
.checkout .summary {
  background: var(--ob-paper); border: 1px solid var(--ob-line); border-radius: 12px;
  padding: 14px 16px; display: grid; gap: 10px; font-variant-numeric: tabular-nums;
}
.checkout .summary div { display: flex; justify-content: space-between; gap: 12px; font-size: 14px; }
.checkout .summary .total { font-weight: 650; font-size: 16px; padding-top: 10px; border-top: 1px solid var(--ob-line); }
.checkout .summary .fiat-hint { color: var(--ob-muted); font-size: 12px; justify-content: flex-start; }
.checkout .err {
  color: #fecaca; background: #3f1d1d; border: 1px solid #7f1d1d; border-radius: 10px;
  padding: 10px 12px; font-size: 14px;
}
@media (prefers-color-scheme: light) {
  .checkout .err { color: #b91c1c; background: #fef2f2; border-color: #fecaca; }
}
.checkout button.cta {
  width: 100%; justify-content: center; min-height: 48px; border-radius: 12px; font-size: 16px;
}
.checkout button.cta.is-busy {
  display: inline-flex; align-items: center; gap: 10px;
  opacity: 0.92; cursor: wait; pointer-events: none;
}
.ob-spinner {
  width: 16px; height: 16px; border-radius: 50%;
  border: 2px solid rgba(255,255,255,0.35); border-top-color: #fff;
  animation: ob-spin 0.7s linear infinite; flex-shrink: 0;
}
@keyframes ob-spin { to { transform: rotate(360deg); } }
.pay {
  display: grid; gap: 20px;
  max-width: min(1040px, 100%); width: 100%; margin: 0 auto; box-sizing: border-box;
}
.pay-hero {
  display: grid; gap: 12px; justify-items: start;
}
.pay-hero h1 {
  margin: 0; font-size: clamp(1.55rem, 4vw, 2rem); letter-spacing: -0.4px;
  display: inline-flex; align-items: center; gap: 10px; flex-wrap: wrap;
}
.pay .status-pill {
  display: inline-flex; align-items: center; gap: 8px;
  min-height: 34px; padding: 0 12px; border-radius: 999px; width: fit-content;
  border: 1px solid var(--ob-mainnet-border); background: var(--ob-mainnet-bg);
  color: var(--ob-mainnet-fg); font-size: 13px; font-weight: 550;
}
.pay .status-pill::before {
  content: ""; width: 8px; height: 8px; border-radius: 50%;
  background: var(--ob-mainnet-dot); box-shadow: 0 0 0 0 color-mix(in srgb, var(--ob-mainnet-dot) 55%, transparent);
  animation: ob-pulse 1.6s ease-out infinite;
}
.pay[data-state="PaymentSeen"] .status-pill,
.pay[data-state="Paid"] .status-pill,
.pay[data-state="Shipped"] .status-pill,
.pay[data-state="Completed"] .status-pill {
  border-color: #2f6b4f; background: #163528; color: #c7f0d8;
}
@keyframes ob-pulse {
  0% { box-shadow: 0 0 0 0 color-mix(in srgb, var(--ob-mainnet-dot) 45%, transparent); }
  70% { box-shadow: 0 0 0 8px transparent; }
  100% { box-shadow: 0 0 0 0 transparent; }
}
.pay-grid {
  display: grid; gap: 16px;
}
.pay-side { display: grid; gap: 16px; align-content: start; min-width: 0; }
@media (min-width: 760px) {
  .pay-grid {
    grid-template-columns: minmax(0, 1.35fr) minmax(300px, 0.85fr);
    gap: 26px; align-items: start;
  }
  .pay-side { gap: 18px; }
}
.pay .panel {
  background: var(--ob-surface); border: 1px solid var(--ob-line); border-radius: 16px;
  padding: 18px; display: grid; gap: 16px; box-sizing: border-box; min-width: 0;
}
.pay .amount-block { display: grid; gap: 6px; }
.pay .amount-primary {
  font-size: clamp(1.45rem, 3.5vw, 1.85rem); font-weight: 700; letter-spacing: -0.35px;
  font-variant-numeric: tabular-nums; word-break: break-word;
}
.pay .amount-secondary { color: var(--ob-secondary); font-size: 14px; font-variant-numeric: tabular-nums; }
.pay .fiat-total { color: var(--ob-ink); font-weight: 600; font-size: 15px; }
.receipt {
  display: grid; gap: 8px; padding-top: 4px; border-top: 1px solid var(--ob-line);
  font-size: 14px; font-variant-numeric: tabular-nums;
}
.receipt .row { display: flex; justify-content: space-between; gap: 16px; color: var(--ob-secondary); }
.receipt .row > span { flex: 0 0 auto; }
.receipt .row strong {
  color: var(--ob-ink); font-weight: 600; text-align: right;
  min-width: 0; overflow-wrap: anywhere;
}
.receipt .row.total { padding-top: 8px; border-top: 1px solid var(--ob-line); color: var(--ob-ink); font-weight: 650; }
.copy-stack { display: grid; gap: 10px; }
.copy-row {
  display: grid; grid-template-columns: 1fr auto; gap: 10px; align-items: center;
  padding: 12px 12px; border: 1px solid var(--ob-line); border-radius: 12px; background: var(--ob-paper);
}
.copy-row .copy-meta { display: grid; gap: 4px; min-width: 0; }
.copy-row .copy-label { font-size: 12px; color: var(--ob-muted); font-weight: 550; }
.copy-row .mono {
  font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
  font-size: 13px; line-height: 1.4; overflow-wrap: anywhere; word-break: break-word;
}
.copy-row button {
  min-height: 40px; min-width: 72px; padding: 0 14px; border-radius: 999px;
  border: 1px solid var(--ob-line); background: var(--ob-surface); color: var(--ob-ink);
  font: inherit; font-size: 13px; font-weight: 600; cursor: pointer;
}
.copy-row button:hover { border-color: var(--ob-line-hover); }
.pay .wallet-cta {
  display: inline-flex; align-items: center; justify-content: center; gap: 8px;
  width: 100%; min-height: 52px; border-radius: 14px; text-decoration: none;
  background: var(--ob-brand); color: #fff; font-weight: 650; font-size: 16px;
  border: 0;
}
.pay .wallet-cta:hover { background: var(--ob-brand-hover); color: #fff; }
.pay .qr-wrap { display: grid; gap: 10px; justify-items: center; text-align: center; }
.pay .qr {
  width: min(260px, 100%); background: #fff; border-radius: 18px;
  padding: 14px; border: 1px solid color-mix(in srgb, var(--ob-line) 70%, #fff);
  box-shadow: 0 10px 30px rgba(0,0,0,0.18);
}
@media (min-width: 760px) {
  .pay .qr { width: min(300px, 100%); padding: 16px; }
}
.pay .qr svg { width: 100%; height: auto; display: block; }
.pay .need-btc {
  color: var(--ob-secondary); font-size: 14px; line-height: 1.55;
}
.pay .need-btc a { font-weight: 550; }
.pay .site-foot { margin-top: 4px; }
.site-foot, .wrap-anywhere {
  overflow-wrap: anywhere; word-break: break-word; max-width: 100%; min-width: 0;
}
.ob-fiat-onramp {
  display: grid; gap: 12px; padding: 16px; border-radius: 14px;
  border: 1px solid var(--ob-line); background: var(--ob-subtle); min-width: 0;
}
.ob-fiat-onramp.is-primary {
  border-color: color-mix(in srgb, var(--ob-brand) 45%, var(--ob-line));
  background: color-mix(in srgb, var(--ob-selected) 40%, var(--ob-surface));
}
.ob-fiat-onramp h2 {
  margin: 0; font-size: 16px; font-weight: 650; letter-spacing: -0.2px;
  display: inline-flex; align-items: center; gap: 8px; flex-wrap: wrap;
}
.ob-fiat-onramp p { margin: 0; color: var(--ob-secondary); font-size: 13px; line-height: 1.5; }
.ob-fiat-providers {
  display: flex; flex-wrap: wrap; gap: 8px; min-width: 0;
}
.ob-fiat-providers .cta {
  min-height: 42px; font-size: 13px; width: auto; padding: 0 14px;
}
.ob-fiat-onramp .ob-fiat-note { font-size: 12px; color: var(--ob-muted); }
.grid, .hero, .checkout, .pay, .pay-grid, .pay-side, .panel, .copy-stack, .copy-row, .receipt {
  min-width: 0; max-width: 100%;
}
"#
}

const NOINDEX: &str = r#"<meta name="robots" content="noindex, nofollow"/>"#;

fn layout(
    title: &str,
    description: &str,
    url: &str,
    image: Option<&str>,
    header_inner: &str,
    body: &str,
    extra_meta: &str,
) -> String {
    layout_with_scripts(title, description, url, image, header_inner, body, extra_meta, "")
}

fn layout_with_scripts(
    title: &str,
    description: &str,
    url: &str,
    image: Option<&str>,
    header_inner: &str,
    body: &str,
    extra_meta: &str,
    scripts: &str,
) -> String {
    let product_tag = r#"<meta property="og:type" content="product"/>"#;
    let og_type = if extra_meta.contains(product_tag) { "product" } else { "website" };
    let extra_clean = extra_meta.replace(product_tag, "");
    let private = extra_meta.contains(NOINDEX);
    let indexing = if private {
        String::new()
    } else {
        format!(r#"<link rel="canonical" href="{}"/>"#, esc(url))
    };
    let image_tags = match image {
        Some(src) => format!(
            r#"<meta property="og:image" content="{}"/>
<meta name="twitter:image" content="{}"/>
<meta property="og:image:alt" content="{}"/>"#,
            esc(src),
            esc(src),
            esc(title)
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
{indexing}
<meta property="og:type" content="{og_type}"/>
<meta property="og:site_name" content="OpenBazaar"/>
<meta property="og:title" content="{title}"/>
<meta property="og:description" content="{description}"/>
<meta property="og:url" content="{url}"/>
<meta name="twitter:card" content="{card}"/>
<meta name="twitter:title" content="{title}"/>
<meta name="twitter:description" content="{description}"/>
{image_tags}
{extra_meta}
<link rel="preload" href="/assets/fonts/instrument-sans-latin-v4.woff2" as="font" type="font/woff2" crossorigin/>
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
{scripts}
</body>
</html>"#,
        title = esc(title),
        description = esc(description),
        url = esc(url),
        og_type = og_type,
        indexing = indexing,
        card = if image.is_some() {
            "summary_large_image"
        } else {
            "summary"
        },
        image_tags = image_tags,
        extra_meta = extra_clean,
        css = site_css(),
        header_inner = header_inner,
        body = body,
        scripts = scripts,
    )
}

fn brand_mark() -> &'static str {
    r#"<span class="mark" aria-hidden="true"><img src="/brand/ob-mark.svg" width="42" height="42" alt=""/></span>"#
}

fn network_pill(network: &str) -> String {
    let (class, label) = if network == "testnet4" {
        ("network-badge is-testnet", "Testnet4")
    } else {
        ("network-badge", "Mainnet")
    };
    format!(
        r#"<span class="{class}" role="status"><span class="dot" aria-hidden="true"></span>{label}</span>"#
    )
}

fn simple_header() -> String {
    format!(
        r#"<a class="brand" href="/">{mark}<span>OpenBazaar</span></a>
<div class="header-actions">
  <a class="cta cta-secondary" href="{install}">Get OpenBazaar</a>
</div>"#,
        mark = brand_mark(),
        install = INSTALL_URL,
    )
}

fn marketplace_header(_origin: &str, query: &HomeQuery, network: &str) -> String {
    format!(
        r#"<a class="brand" href="/">{mark}<span>OpenBazaar</span></a>
<form class="search" method="get" action="/" role="search">
  <input type="search" name="q" value="{q}" placeholder="Search marketplace" aria-label="Search marketplace" maxlength="200"/>
  {category_hidden}
  {view_hidden}
  <button type="submit">Search</button>
</form>
<div class="header-actions">
  {badge}
  <a class="cta cta-secondary" href="{install}">Get OpenBazaar</a>
</div>"#,
        mark = brand_mark(),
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
        badge = network_pill(network),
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
  <strong>No products yet</strong>
  <span>This seed is still discovering stores on the network. Check back soon, or open OpenBazaar to browse over Tor.</span>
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
                r#"<div class="empty" role="status"><strong>No matches</strong><span>No products match{}.</span></div>"#,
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
            r#"<div class="empty" role="status"><strong>No matches</strong><span>No stores match this search.</span></div>"#.into()
        } else {
            format!(r#"<div class="grid" role="list">{cards}</div>"#)
        }
    };

    let body = format!(
        r#"<div class="toolbar">
  {tabs}
  <div class="pills" aria-label="Categories">{pills}</div>
</div>
{content}
<p class="banner-note" role="note">Read-only web preview — open OpenBazaar to buy with Bitcoin, Lightning, or Monero.</p>
<footer class="site-foot">Listings are cryptographically verified before they are shown. This gateway never holds funds or takes orders.</footer>"#,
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

    let mut canonical = format!("{}/", origin.trim_end_matches('/'));
    let mut params = Vec::new();
    if !query.category.trim().is_empty() {
        params.push(format!("category={}", url_encode(query.category.trim())));
    }
    if query.view == HomeView::Stores {
        params.push("view=stores".to_string());
    }
    if !params.is_empty() {
        canonical.push('?');
        canonical.push_str(&params.join("&"));
    }
    let home_title = if !query.q.trim().is_empty() {
        format!("Search results for {} · OpenBazaar", summary(&query.q, 80))
    } else if !query.category.trim().is_empty() {
        format!("{} · OpenBazaar marketplace", query.category.trim())
    } else if query.view == HomeView::Stores {
        "Stores · OpenBazaar marketplace".to_string()
    } else {
        "OpenBazaar marketplace".to_string()
    };
    let home_description = if !query.category.trim().is_empty() {
        format!("Browse verified {} products from OpenBazaar stores. {}", query.category.trim(), description)
    } else if query.view == HomeView::Stores {
        format!("Browse verified stores on the OpenBazaar marketplace. {}", description)
    } else {
        description.clone()
    };

    layout(
        &home_title,
        &home_description,
        &canonical,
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
  {open_cta}
  <a class="cta cta-secondary" href="{install}">Get OpenBazaar</a>
</div>
{about_block}
<div class="grid">{tiles}</div>
<footer class="site-foot">Store record verified. Share this page: {url}</footer>"#,
        banner = banner,
        avatar = avatar,
        name = esc(&store.store.name),
        tagline = esc(tagline),
        open_cta = open_in_app_cta(&deep, "cta cta-primary"),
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
    let description = if description.trim().is_empty() {
        format!("Shop {} on OpenBazaar. Browse verified listings and store details.", store.store.name)
    } else {
        description
    };
    let store_meta = crate::seo::json_ld(&serde_json::json!({
        "@context": "https://schema.org",
        "@type": "Organization",
        "name": store.store.name,
        "description": description,
        "url": url,
    }));
    let scripts = r#"<script src="/assets/deeplink.js" defer></script>"#;
    layout_with_scripts(
        &format!("{} · OpenBazaar", store.store.name),
        &description,
        &url,
        og_image.as_deref(),
        &simple_header(),
        &body,
        &store_meta,
        scripts,
    )
}

/// Listing detail page with product OG tags and guest Buy with Bitcoin checkout.
pub fn render_listing(origin: &str, store: &VerifiedStore, entry: &VerifiedListing) -> String {
    render_listing_with_error(origin, store, entry, None)
}

pub fn render_listing_for(
    origin: &str,
    store: &VerifiedStore,
    entry: &VerifiedListing,
    coins: crate::checkout::NodeCoins,
) -> String {
    render_listing_with_coins(origin, store, entry, None, coins)
}

/// Listing page after a failed checkout POST (re-render form with error).
pub fn render_listing_with_error(
    origin: &str,
    store: &VerifiedStore,
    entry: &VerifiedListing,
    error: Option<&str>,
) -> String {
    render_listing_with_coins(origin, store, entry, error, crate::checkout::NodeCoins::default())
}

pub fn render_listing_with_coins(
    origin: &str,
    store: &VerifiedStore,
    entry: &VerifiedListing,
    error: Option<&str>,
    coins: crate::checkout::NodeCoins,
) -> String {
    let id = store.store_id_hex();
    let slug = listing_slug(&entry.listing, &entry.hash);
    let url = format!("{}/store/{id}/listing/{slug}", origin.trim_end_matches('/'));
    let deep = deep_link_listing(&id, &slug);
    let price = price_label(&entry.listing);
    let secondary = price_secondary(&entry.listing);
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
    let mut product_meta = product_meta;
    product_meta.push('\n');
    product_meta.push_str(&crate::seo::product(
        &url,
        store,
        entry,
        image.as_deref(),
        &price_amount_raw(&entry.listing),
        &price_currency(&entry.listing),
    ));
    let commerce = crate::checkout::listing_checkout_json_for(&store.store, &entry.listing, coins);
    let commerce_json = commerce.to_string().replace('<', "\\u003c");
    let checkout_form = checkout_form_html(store, &id, &to_hex(&entry.hash), &entry.listing, &commerce, error, coins);
    let buy_label = {
        let rails = crate::checkout::store_payment_rails_for(&store.store, coins);
        let bitcoin = rails["btc"].as_bool() == Some(true);
        let alt = rails["ln"].as_bool() == Some(true)
            || rails["xmr"].as_bool() == Some(true)
            || rails["zec"].as_bool() == Some(true);
        if bitcoin && !alt { "Buy with Bitcoin" } else { "Buy now" }
    };
    let price_block = if secondary.is_empty() {
        format!(r#"<p class="price">{}</p>"#, esc(&price))
    } else {
        format!(
            r#"<p class="price">{}<span class="price-sub">{}</span></p>"#,
            esc(&price),
            esc(&secondary)
        )
    };
    let body = format!(
        r##"<div class="hero listing">
{img_block}
<div>
  <p class="meta"><a href="{store_url}">{store_name}</a></p>
  <h1>{title}</h1>
  {price_block}
  <div class="cta-row">
    <a class="cta cta-primary" href="#ob-checkout">{buy_label}</a>
    {open_cta}
  </div>
  <p class="about">{description}</p>
  {checkout_form}
</div>
</div>
<script type="application/json" id="ob-commerce-data">{commerce_raw}</script>
<footer class="site-foot">Listing and store signatures verified. Payments go directly to the seller — this gateway never holds funds.</footer>"##,
        img_block = img_block,
        store_url = esc(&format!("{}/store/{id}", origin.trim_end_matches('/'))),
        store_name = esc(&store.store.name),
        title = esc(&entry.listing.title),
        price_block = price_block,
        buy_label = buy_label,
        open_cta = open_in_app_cta(&deep, "cta cta-secondary"),
        description = esc(&entry.listing.description),
        checkout_form = checkout_form,
        commerce_raw = commerce_json,
    );
    let scripts = r#"<script src="/assets/checkout.js" defer></script>
<script src="/assets/deeplink.js" defer></script>"#;
    layout_with_scripts(
        &format!("{} · {} · OpenBazaar", entry.listing.title, store.store.name),
        &format!("{price} · {}", if description.is_empty() {
            format!("{} from {}", entry.listing.title, store.store.name)
        } else {
            description.clone()
        }),
        &url,
        image.as_deref(),
        &simple_header(),
        &body,
        &product_meta,
        scripts,
    )
}

fn checkout_form_html(
    store: &VerifiedStore,
    store_id: &str,
    listing_hash: &str,
    listing: &openbazaar_protocol::Listing,
    commerce: &serde_json::Value,
    error: Option<&str>,
    coins: crate::checkout::NodeCoins,
) -> String {
    let variants = commerce["variants"].as_array().cloned().unwrap_or_default();
    let services = commerce["services"].as_array().cloned().unwrap_or_default();
    let rails = crate::checkout::store_payment_rails_for(&store.store, coins);
    let bitcoin = rails["btc"].as_bool() == Some(true);
    let mut checked = false;
    let mut mark = |on: bool| {
        if on && !checked {
            checked = true;
            " checked"
        } else {
            ""
        }
    };

    let mut rail_field = String::from(
        r#"<div class="field"><span class="field-label">Pay with</span><div class="rail-pills" role="radiogroup" aria-label="Payment method">"#,
    );
    if bitcoin {
        rail_field.push_str(&format!(
            r#"<label><input type="radio" name="rail" value="btc"{checked}/><span>{icon} Bitcoin</span></label>"#,
            checked = mark(true),
            icon = rail_icon_svg("btc"),
        ));
    }
    if rails["ln"].as_bool() == Some(true) {
        rail_field.push_str(&format!(
            r#"<label><input type="radio" name="rail" value="ln"{checked}/><span>{icon} Lightning</span></label>"#,
            checked = mark(true),
            icon = rail_icon_svg("ln"),
        ));
    }
    if rails["xmr"].as_bool() == Some(true) {
        rail_field.push_str(&format!(
            r#"<label><input type="radio" name="rail" value="xmr"{checked}/><span>{icon} Monero</span></label>"#,
            checked = mark(true),
            icon = rail_icon_svg("xmr"),
        ));
    }
    if rails["zec"].as_bool() == Some(true) {
        rail_field.push_str(&format!(
            r#"<label><input type="radio" name="rail" value="zec"{checked}/><span>{icon} Zcash</span></label>"#,
            checked = mark(true),
            icon = rail_icon_svg("zec"),
        ));
    }
    if bitcoin {
        rail_field.push_str(&format!(
            r#"<label><input type="radio" name="rail" value="fiat"{checked}/><span>{icon} Card / Apple Pay</span></label>"#,
            checked = mark(true),
            icon = rail_icon_svg("fiat"),
        ));
    }
    rail_field.push_str("</div></div>");
    if bitcoin {
        rail_field.push_str(
            r#"<p class="meta" style="margin:0">Card / Apple Pay creates a Bitcoin order, then opens a non-custodial fiat→BTC provider so payment goes straight to the seller.</p>"#,
        );
    } else if !checked {
        rail_field.push_str(r#"<p class="meta" style="margin:0">This checkout has no payment method this store and node both offer.</p>"#);
    }

    let mut variant_field = String::new();
    if !variants.is_empty() {
        let stocked: Vec<_> = variants
            .iter()
            .filter(|v| v["stock"].as_u64().unwrap_or(0) > 0)
            .collect();
        if !stocked.is_empty() && stocked.len() <= 8 {
            let mut pills = String::new();
            for (i, v) in stocked.iter().enumerate() {
                let id = v["id"].as_str().unwrap_or("");
                let label = v["label"].as_str().unwrap_or("");
                let checked = if i == 0 { " checked" } else { "" };
                pills.push_str(&format!(
                    r#"<label><input type="radio" name="variant" value="{}"{checked} required/><span>{}</span></label>"#,
                    esc(id),
                    esc(label)
                ));
            }
            variant_field = format!(
                r#"<div class="field"><span class="field-label">Option</span><div class="option-pills" id="ob-variant-pills" role="radiogroup">{pills}</div></div>"#
            );
        } else if !stocked.is_empty() {
            let mut opts = String::new();
            for v in stocked {
                opts.push_str(&format!(
                    r#"<option value="{}">{}</option>"#,
                    esc(v["id"].as_str().unwrap_or("")),
                    esc(v["label"].as_str().unwrap_or(""))
                ));
            }
            variant_field = format!(
                r#"<div class="field"><label for="ob-variant">Option</label><select id="ob-variant" name="variant" required>{opts}</select></div>"#
            );
        }
    }

    let mut service_field = String::new();
    if listing.kind == openbazaar_protocol::ListingKind::Physical && !services.is_empty() {
        let mut cards = String::new();
        for (i, s) in services.iter().enumerate() {
            let idx = s["index"].as_u64().unwrap_or(i as u64);
            let name = s["name"].as_str().unwrap_or("Shipping");
            let price = s["price"].as_u64().unwrap_or(0);
            let days_min = s["daysMin"].as_u64();
            let days_max = s["daysMax"].as_u64();
            let eta = match (days_min, days_max) {
                (Some(a), Some(b)) if a > 0 || b > 0 => format!("{a}–{b} days"),
                (Some(a), _) if a > 0 => format!("{a}+ days"),
                _ => String::new(),
            };
            let checked = if i == 0 { " checked" } else { "" };
            let meta = if eta.is_empty() {
                String::new()
            } else {
                format!(r#"<span class="ship-meta">{}</span>"#, esc(&eta))
            };
            cards.push_str(&format!(
                r#"<label><input type="radio" name="service" value="{idx}"{checked} required/><span class="ship-name">{}</span><span class="ship-price" data-ship-price="{price}">{}</span>{meta}</label>"#,
                esc(name),
                esc(&format_sats_label(price)),
            ));
        }
        if commerce["pickup"].as_str().is_some() {
            cards.push_str(
                r#"<label><input type="radio" name="service" value="pickup"/><span class="ship-name">Local pickup</span><span class="ship-price" data-ship-price="0">Free</span></label>"#,
            );
        }
        service_field = format!(
            r#"<div class="field"><span class="field-label">Shipping</span><div class="ship-cards" id="ob-service">{cards}</div></div>"#
        );
    }

    let address_fields = if listing.kind == openbazaar_protocol::ListingKind::Physical {
        r#"
<fieldset class="ship-fields">
  <legend class="sr-only">Shipping address</legend>
  <div class="field"><label for="ob-name">Full name</label><input id="ob-name" name="name" type="text" autocomplete="shipping name" required maxlength="200"/></div>
  <div class="field"><label for="ob-street">Street address</label><input id="ob-street" name="street" type="text" autocomplete="shipping address-line1" required maxlength="200"/></div>
  <div class="field"><label for="ob-street2">Apt, suite, etc. (optional)</label><input id="ob-street2" name="street2" type="text" autocomplete="shipping address-line2" maxlength="200"/></div>
  <div class="row two">
    <div class="field"><label for="ob-city">City</label><input id="ob-city" name="city" type="text" autocomplete="shipping address-level2" required maxlength="200"/></div>
    <div class="field"><label for="ob-region">State / province</label><input id="ob-region" name="region" type="text" autocomplete="shipping address-level1" required maxlength="200"/></div>
  </div>
  <div class="row two">
    <div class="field"><label for="ob-postal">Postal code</label><input id="ob-postal" name="postalCode" type="text" autocomplete="shipping postal-code" inputmode="text" required maxlength="32"/></div>
    <div class="field"><label for="ob-country">Country</label><input id="ob-country" name="country" type="text" autocomplete="shipping country-name" maxlength="64" placeholder="US"/></div>
  </div>
</fieldset>"#.to_string()
    } else {
        String::new()
    };
    let err_block = error
        .map(|e| format!(r#"<div class="err" role="alert">{}</div>"#, esc(e)))
        .unwrap_or_default();
    let heading = "Checkout";
    let submit = "Place order &amp; get payment details";
    format!(
        r#"<form id="ob-checkout" class="checkout" method="post" action="/store/{store_id}/listing/{listing_hash}/checkout" autocomplete="on">
  <h2>{heading}</h2>
  <p class="meta">Pay the seller directly. This page never holds your funds or private keys.</p>
  {err_block}
  <input type="hidden" name="storeId" value="{store_id}"/>
  <input type="hidden" name="listingHash" value="{listing_hash}"/>
  {rail_field}
  {variant_field}
  <div class="field"><label for="ob-qty">Quantity</label><input id="ob-qty" name="quantity" type="number" min="1" max="99" value="1" required/></div>
  {service_field}
  {address_fields}
  <div class="field"><label for="ob-email">Email for updates (optional)</label><input id="ob-email" name="email" type="email" autocomplete="email" maxlength="200"/></div>
  <div class="field"><label for="ob-note">Order note (optional)</label><textarea id="ob-note" name="note" rows="2" maxlength="500"></textarea></div>
  <div class="summary" aria-live="polite">
    <div><span>Subtotal</span><span id="ob-sum-items">—</span></div>
    <div><span>Shipping</span><span id="ob-sum-shipping">—</span></div>
    <div class="total"><span>Total</span><span id="ob-sum-total">—</span></div>
    <div class="fiat-hint" id="ob-sum-fiat"></div>
  </div>
  <button class="cta cta-primary" type="submit">{submit}</button>
</form>"#,
        store_id = esc(store_id),
        listing_hash = esc(listing_hash),
        heading = heading,
        err_block = err_block,
        rail_field = rail_field,
        variant_field = variant_field,
        service_field = service_field,
        address_fields = address_fields,
        submit = submit,
    )
}

fn format_sats_label(sats: u64) -> String {
    if sats == 0 {
        return "Free".into();
    }
    let digits: Vec<char> = sats.to_string().chars().collect();
    let mut out = String::new();
    let len = digits.len();
    for (i, ch) in digits.into_iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    format!("{out} sats")
}

/// Payment & order status page (reload-safe via unguessable token).
///
/// `prefer_fiat` promotes the non-custodial Card / Apple Pay / Bank panel
/// (from `?pay=fiat` after choosing that pill on the listing form).
pub fn render_checkout(origin: &str, status: &serde_json::Value, qr_svg: &str, prefer_fiat: bool) -> String {
    render_checkout_with_fiat(origin, status, qr_svg, prefer_fiat, None, None)
}

/// Payment & order status page with optional feature-flagged hosted Card / Apple Pay checkout.
pub fn render_checkout_with_fiat(
    origin: &str,
    status: &serde_json::Value,
    qr_svg: &str,
    prefer_fiat: bool,
    preview_quote: Option<&crate::fiat_checkout::FiatQuote>,
    fiat_session: Option<&crate::fiat_checkout::FiatCheckoutSession>,
) -> String {
    let token = status["token"].as_str().unwrap_or("");
    let url = format!("{}/checkout/{token}", origin.trim_end_matches('/'));
    let title = status["title"].as_str().unwrap_or("Order");
    let store = status["storeName"].as_str().unwrap_or("Store");
    let rail = status["rail"].as_str().unwrap_or("btc");
    let rail_label = status["railLabel"].as_str().unwrap_or(match rail {
        "ln" => "Lightning",
        "xmr" => "Monero",
        "zec" => "Zcash",
        _ => "Bitcoin",
    });
    let payment_target = status["paymentTarget"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| status["address"].as_str())
        .or_else(|| status["invoice"].as_str())
        .unwrap_or("");
    let target_label = status["paymentTargetLabel"].as_str().unwrap_or("Payment address");
    let amount = status["amountSats"].as_u64().unwrap_or(0);
    let items = status["itemsSats"].as_u64().unwrap_or(0);
    let shipping = status["shippingSats"].as_u64().unwrap_or(0);
    let uri = status["uri"]
        .as_str()
        .filter(|u| !u.is_empty())
        .or_else(|| status["bip21"].as_str())
        .unwrap_or("");
    let amount_primary = status["amountPrimary"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{} BTC", format_btc_amount_html(amount)));
    let amount_secondary = status["amountSecondary"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let amount_copy = status["amountCopy"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| amount.to_string());
    let status_label = status["statusLabel"].as_str().unwrap_or("Waiting for payment");
    let variant = status["variantLabel"].as_str().unwrap_or("");
    let qty = status["quantity"].as_u64().unwrap_or(1);
    let service = status["serviceLabel"].as_str().unwrap_or("");
    let quote_line = status["quote"]
        .as_object()
        .map(|q| {
            let currency = q.get("currency").and_then(|v| v.as_str()).unwrap_or("USD");
            let total = q.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
            let scale = openbazaar_protocol::FiatPrice::scale(currency);
            if currency.eq_ignore_ascii_case("USD") && scale > 1 {
                format!("${}.{:02} USD", total / scale, total % scale)
            } else if scale == 1 {
                format!("{total} {currency}")
            } else {
                format!("{}.{:02} {currency}", total / scale, total % scale)
            }
        })
        .unwrap_or_default();
    let item_detail = {
        let mut parts = Vec::new();
        if !variant.is_empty() {
            parts.push(variant.to_string());
        }
        parts.push(format!("Qty {qty}"));
        if !service.is_empty() {
            parts.push(service.to_string());
        }
        parts.join(" · ")
    };
    let wallet_cta = if uri.is_empty() {
        String::new()
    } else {
        format!(
            r#"<a class="wallet-cta" id="ob-wallet-cta" href="{uri}">Open in Wallet</a>"#,
            uri = esc(uri)
        )
    };
    let fiat = moonpay_amount(status, rail);
    let invoice = status["invoice"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| (rail == "ln").then_some(payment_target).filter(|s| !s.is_empty()))
        .unwrap_or("");
    let fiat_panel = fiat_onramp_html(rail, payment_target, invoice, fiat.as_ref(), prefer_fiat);
    let hosted_fiat_panel = hosted_fiat_checkout_html(token, status, preview_quote, fiat_session);
    let promote_hosted = prefer_fiat || fiat_session.is_some();
    let (primary_actions, secondary_fiat) = if !hosted_fiat_panel.is_empty() && promote_hosted {
        (format!("{hosted_fiat_panel}{wallet_cta}"), fiat_panel)
    } else if !hosted_fiat_panel.is_empty() {
        (wallet_cta, format!("{hosted_fiat_panel}{fiat_panel}"))
    } else if prefer_fiat {
        (format!("{fiat_panel}{wallet_cta}"), String::new())
    } else {
        (wallet_cta, fiat_panel)
    };
    let secondary_amount = if amount_secondary.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="amount-secondary" id="ob-amount-secondary">{}</div>"#,
            esc(&amount_secondary)
        )
    };
    let fiat_block = if quote_line.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="fiat-total">Fiat total · {}</div>"#,
            esc(&quote_line)
        )
    };
    let help = match rail {
        "ln" => (
            "Need a Lightning wallet?",
            "Pay the invoice from Phoenix, Strike, Muun, BlueWallet, or any Lightning wallet. Exact amount is locked in the invoice.",
            "https://www.lightning.engineering/",
        ),
        "xmr" => (
            "Need Monero?",
            "Send the exact XMR amount from Cake Wallet, Monerujo, or another Monero wallet to the order subaddress.",
            "https://www.getmonero.org/downloads/",
        ),
        "zec" => (
            "Need Zcash?",
            "Send the exact ZEC amount to the shielded Ironwood address from a Zcash wallet that supports it.",
            "https://z.cash/wallets/",
        ),
        _ => (
            "Need Bitcoin?",
            "Buy BTC in any non-custodial wallet you control, then send the exact amount above. This gateway never holds funds — payment goes straight to the seller for this order.",
            "https://bitcoin.org/en/getting-started",
        ),
    };
    let qr_block = if qr_svg.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="qr-wrap"><div class="qr" aria-label="{rail} payment QR code">{qr}</div><p class="meta">Scan with your {rail_label} wallet</p></div>"#,
            rail = esc(rail_label),
            qr = qr_svg,
            rail_label = esc(rail_label),
        )
    };
    let rail_icon = rail_icon_svg(rail).replace(r#"class="rail-icon""#, r#"class="pay-rail-icon""#);
    let body = format!(
        r##"<div class="pay" id="ob-pay-status" data-token="{token}" data-state="{state}" data-rail="{rail}">
  <div class="pay-hero">
    <p class="meta"><a href="{origin}">{store}</a></p>
    <h1>{rail_icon} Pay with {rail_label}</h1>
    <p class="tagline">{title}</p>
    <span class="status-pill" id="ob-status-label">{status_label}</span>
    <p id="ob-tracking" class="meta" hidden></p>
  </div>
  <div class="pay-grid">
    <div class="panel">
      <div class="amount-block">
        <div class="meta">Exact amount</div>
        <div class="amount-primary" id="ob-amount">{amount_primary}</div>
        {secondary_amount}
        {fiat_block}
      </div>
      <div class="receipt" aria-label="Order summary">
        <div class="row"><span>Item</span><strong>{title}</strong></div>
        <div class="row"><span>Details</span><strong>{item_detail}</strong></div>
        <div class="row"><span>Items</span><strong>{items_label}</strong></div>
        <div class="row"><span>Shipping</span><strong>{shipping_label}</strong></div>
        <div class="row total"><span>Total</span><strong>{total_label}</strong></div>
      </div>
      <div class="copy-stack">
        <div class="copy-row">
          <div class="copy-meta">
            <span class="copy-label">Exact amount</span>
            <span class="mono wrap-anywhere" id="ob-amount-copy">{amount_primary}</span>
          </div>
          <button type="button" data-copy-text="{amount_copy}">Copy</button>
        </div>
        <div class="copy-row">
          <div class="copy-meta">
            <span class="copy-label">{target_label}</span>
            <span class="mono wrap-anywhere" id="ob-payment-target">{payment_target}</span>
          </div>
          <button type="button" data-copy-text="{payment_target_attr}">Copy</button>
        </div>
      </div>
      {primary_actions}
      {secondary_fiat}
    </div>
    <div class="pay-side">
      <div class="panel">
        {qr_block}
        <p class="meta mono wrap-anywhere" id="ob-pay-uri" hidden>{uri}</p>
        <button type="button" class="cta cta-secondary" data-copy-text="{uri_attr}" style="width:100%;justify-content:center;border-radius:12px;min-height:44px;">Copy payment URI</button>
      </div>
      <div class="panel need-btc">
        <strong>{help_title}</strong>
        <p>{help_body}</p>
        <p><a href="{help_link}" rel="noopener noreferrer">Learn more</a></p>
      </div>
    </div>
  </div>
  <footer class="site-foot">Bookmark this page for your receipt: <span class="wrap-anywhere">{url}</span><br/>Shipping details stay private — this status link only shows payment and fulfillment.</footer>
</div>"##,
        token = esc(token),
        state = esc(status["status"].as_str().unwrap_or("")),
        rail = esc(rail),
        origin = esc(origin.trim_end_matches('/')),
        store = esc(store),
        rail_icon = rail_icon,
        rail_label = esc(rail_label),
        title = esc(title),
        status_label = esc(status_label),
        amount_primary = esc(&amount_primary),
        secondary_amount = secondary_amount,
        fiat_block = fiat_block,
        item_detail = esc(&item_detail),
        items_label = esc(&format_sats_label(items)),
        shipping_label = esc(&format_sats_label(shipping)),
        total_label = esc(&format_sats_label(amount)),
        amount_copy = esc(&amount_copy),
        target_label = esc(target_label),
        payment_target = esc(payment_target),
        payment_target_attr = esc(payment_target),
        primary_actions = primary_actions,
        secondary_fiat = secondary_fiat,
        qr_block = qr_block,
        uri = esc(uri),
        uri_attr = esc(uri),
        help_title = esc(help.0),
        help_body = esc(help.1),
        help_link = esc(help.2),
        url = esc(&url),
    );
    let scripts = r#"<script src="/assets/checkout.js" defer></script>"#;
    let refresh = format!(r#"<meta http-equiv="refresh" content="30"/>{NOINDEX}"#);
    layout_with_scripts(
        &format!("Pay · {title} · OpenBazaar"),
        &format!("Send {amount_primary} to complete your OpenBazaar order"),
        &url,
        None,
        &simple_header(),
        &body,
        &refresh,
        scripts,
    )
}

fn format_btc_amount_html(sats: u64) -> String {
    let whole = sats / 100_000_000;
    let fraction = sats % 100_000_000;
    if fraction == 0 {
        whole.to_string()
    } else {
        let digits = format!("{fraction:08}");
        format!("{whole}.{}", digits.trim_end_matches('0'))
    }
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


fn hosted_fiat_checkout_html(
    token: &str,
    status: &serde_json::Value,
    preview_quote: Option<&crate::fiat_checkout::FiatQuote>,
    fiat_session: Option<&crate::fiat_checkout::FiatCheckoutSession>,
) -> String {
    use crate::fiat_checkout::{format_fiat_minor, FiatPaymentState, FIAT_KYC_DISCLOSURE};

    let quote = match (fiat_session, preview_quote) {
        (Some(s), _) => &s.quote,
        (None, Some(q)) => q,
        (None, None) => return String::new(),
    };

    let mode_badge = if quote.is_mock {
        r#"<span class="status-pill" style="background:rgba(245,158,11,.15);color:#b45309;border-color:rgba(245,158,11,.35);margin-bottom:8px;">Mock Test Mode — No Real Charge</span>"#
    } else {
        ""
    };

    let cta_label = if quote.is_mock {
        format!("Pay {} with Card / Apple Pay (Mock Test Mode)", quote.total_display())
    } else {
        format!("Pay {} with Card / Apple Pay", quote.total_display())
    };

    let order_paid = status["status"]
        .as_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("Paid"));

    let state_block = if let Some(s) = fiat_session {
        let mut details = String::new();
        match s.state {
            FiatPaymentState::Pending => {
                details.push_str(&format!(
                    r#"<p class="meta">Quote locked for exact delivery of <strong>{sats} sats</strong> to the seller's Bitcoin address.</p>
<a class="cta cta-primary" id="ob-fiat-continue" href="{url}" style="width:100%;justify-content:center;margin-top:8px;">Continue to Card / Apple Pay Checkout</a>"#,
                    sats = s.quote.exact_crypto_sats,
                    url = esc(&s.hosted_url),
                ));
            }
            FiatPaymentState::Sent | FiatPaymentState::Confirming => {
                let tx_note = s
                    .txid
                    .as_deref()
                    .map(|t| format!(r#"<p class="meta mono wrap-anywhere">Tx: {}</p>"#, esc(t)))
                    .unwrap_or_default();
                details.push_str(&format!(
                    r#"<p class="meta">Your card was charged and <strong>{sats} sats</strong> was broadcast to the seller's order address. Waiting for on-chain confirmations.</p>{tx_note}"#,
                    sats = s.received_sats.max(s.quote.exact_crypto_sats),
                ));
            }
            FiatPaymentState::Paid => {
                let tx_note = s
                    .txid
                    .as_deref()
                    .map(|t| format!(r#"<p class="meta mono wrap-anywhere">Tx: {}</p>"#, esc(t)))
                    .unwrap_or_default();
                details.push_str(&format!(
                    r#"<p class="meta"><strong>Exact crypto settled:</strong> {sats} sats confirmed to the seller's order address.</p>{tx_note}"#,
                    sats = s.received_sats.max(s.quote.exact_crypto_sats),
                ));
            }
            FiatPaymentState::Underpaid => {
                details.push_str(&format!(
                    r#"<p class="meta"><strong>Underpayment detected:</strong> received {recv} sats of {due} sats due (short by <strong>{short} sats</strong>). You can top up the remaining {short} sats directly to the Bitcoin address above, or request a fiat refund.</p>
<form method="post" action="/api/fiat-checkout/session/{sid}/refund" style="margin-top:8px;">
  <input type="hidden" name="reason" value="Underpayment refund"/>
  <button type="submit" class="cta cta-secondary" style="width:100%;justify-content:center;">Request Refund</button>
</form>"#,
                    recv = s.received_sats,
                    due = s.quote.exact_crypto_sats,
                    short = s.shortfall_sats,
                    sid = esc(&s.session_id),
                ));
            }
            FiatPaymentState::Overpaid => {
                details.push_str(&format!(
                    r#"<p class="meta"><strong>Order paid (overpaid by {excess} sats):</strong> the seller's order is fully paid. You can request a refund for the excess amount.</p>
<form method="post" action="/api/fiat-checkout/session/{sid}/refund" style="margin-top:8px;">
  <input type="hidden" name="reason" value="Overpayment excess refund"/>
  <button type="submit" class="cta cta-secondary" style="width:100%;justify-content:center;">Request Excess Refund</button>
</form>"#,
                    excess = s.excess_sats,
                    sid = esc(&s.session_id),
                ));
            }
            FiatPaymentState::Expired => {
                details.push_str(&format!(
                    r#"<p class="meta">Your locked fiat quote expired before payment completed. Lock a fresh quote below or pay directly with Bitcoin.</p>
<form method="post" action="/api/fiat-checkout/session" style="margin-top:8px;">
  <input type="hidden" name="orderToken" value="{tok}"/>
  <input type="hidden" name="currency" value="{ccy}"/>
  <button type="submit" class="cta cta-primary" style="width:100%;justify-content:center;">Lock Fresh Quote &amp; Retry</button>
</form>"#,
                    tok = esc(token),
                    ccy = esc(&s.quote.fiat_currency),
                ));
            }
            FiatPaymentState::LatePayment => {
                details.push_str(&format!(
                    r#"<p class="meta"><strong>Late payment:</strong> payment arrived after the locked quote expired. Request a fiat refund below.</p>
<form method="post" action="/api/fiat-checkout/session/{sid}/refund" style="margin-top:8px;">
  <input type="hidden" name="reason" value="Late payment refund"/>
  <button type="submit" class="cta cta-secondary" style="width:100%;justify-content:center;">Request Refund</button>
</form>"#,
                    sid = esc(&s.session_id),
                ));
            }
            FiatPaymentState::Cancelled | FiatPaymentState::Failed => {
                let reason = s
                    .failure_reason
                    .as_deref()
                    .unwrap_or("Payment did not complete.");
                details.push_str(&format!(
                    r#"<p class="meta">{reason}</p>
<form method="post" action="/api/fiat-checkout/session" style="margin-top:8px;">
  <input type="hidden" name="orderToken" value="{tok}"/>
  <input type="hidden" name="currency" value="{ccy}"/>
  <button type="submit" class="cta cta-primary" style="width:100%;justify-content:center;">Try Card / Apple Pay Again</button>
</form>"#,
                    reason = esc(reason),
                    tok = esc(token),
                    ccy = esc(&s.quote.fiat_currency),
                ));
            }
            FiatPaymentState::RefundPending | FiatPaymentState::Refunded => {
                let rid = s.refund_id.as_deref().unwrap_or("pending");
                let amt = format_fiat_minor(s.refunded_fiat_minor, &s.quote.fiat_currency);
                details.push_str(&format!(
                    r#"<p class="meta"><strong>Refund {st}:</strong> {amt} (ref <span class="mono">{rid}</span>).</p>"#,
                    st = if s.state == FiatPaymentState::Refunded { "completed" } else { "in progress" },
                    amt = esc(&amt),
                    rid = esc(rid),
                ));
            }
        }
        format!(
            r#"<div id="ob-fiat-banner" style="margin:10px 0;">
  <span class="status-pill" id="ob-fiat-state-label">{label}</span>
  {details}
</div>"#,
            label = esc(s.state.label()),
            details = details,
        )
    } else if !order_paid {
        format!(
            r#"<form method="post" action="/api/fiat-checkout/session" id="ob-fiat-start-form" style="margin-top:12px;">
  <input type="hidden" name="orderToken" value="{tok}"/>
  <input type="hidden" name="currency" value="{ccy}"/>
  <button type="submit" class="cta cta-primary" id="ob-fiat-pay-btn" style="width:100%;justify-content:center;min-height:46px;">{cta}</button>
</form>"#,
            tok = esc(token),
            ccy = esc(&quote.fiat_currency),
            cta = esc(&cta_label),
        )
    } else {
        String::new()
    };

    format!(
        r#"<div class="panel" id="ob-hosted-fiat" style="margin:14px 0;border:1px solid var(--border);">
  {mode_badge}
  <h2 style="margin:0 0 6px;font-size:1.05rem;">Pay by Card / Apple Pay (Exact Crypto)</h2>
  <p class="meta" style="margin:0 0 10px;">Locked all-in quote. Fees are added on top so the seller receives the exact Bitcoin amount.</p>
  <div class="receipt" aria-label="Fiat checkout quote">
    <div class="row"><span>Order subtotal</span><strong>{sub}</strong></div>
    <div class="row"><span>Card / provider fee</span><strong>{pfee}</strong></div>
    <div class="row"><span>Bitcoin network fee</span><strong>{nfee}</strong></div>
    <div class="row total"><span>All-in total</span><strong id="ob-fiat-total">{tot}</strong></div>
    <div class="row"><span>Exact crypto to seller</span><strong>{sats} sats</strong></div>
  </div>
  {state_block}
  <p class="meta" style="margin:10px 0 0;font-size:0.82rem;">{disclosure}</p>
</div>"#,
        mode_badge = mode_badge,
        sub = esc(&quote.subtotal_display()),
        pfee = esc(&quote.provider_fee_display()),
        nfee = esc(&quote.network_fee_display()),
        tot = esc(&quote.total_display()),
        sats = quote.exact_crypto_sats,
        state_block = state_block,
        disclosure = esc(FIAT_KYC_DISCLOSURE),
    )
}

/// Hosted mock Card / Apple Pay checkout page (test mode only).
pub fn render_mock_fiat_checkout(
    origin: &str,
    session: &crate::fiat_checkout::FiatCheckoutSession,
) -> String {
    use crate::fiat_checkout::FIAT_KYC_DISCLOSURE;

    let url = format!(
        "{}/fiat-checkout/mock/{}",
        origin.trim_end_matches('/'),
        session.session_id
    );
    let body = format!(
        r##"<div class="pay" id="ob-mock-fiat-page" data-session="{sid}">
  <div class="pay-hero">
    <span class="status-pill" style="background:rgba(245,158,11,.15);color:#b45309;border-color:rgba(245,158,11,.35);">Mock Card / Apple Pay Checkout — Test Mode (No Real Charge)</span>
    <h1>Complete Mock Card Payment</h1>
    <p class="tagline">{store} · {title}</p>
  </div>
  <div class="pay-grid">
    <div class="panel">
      <div class="amount-block">
        <div class="meta">All-in card total (mock)</div>
        <div class="amount-primary">{tot}</div>
        <div class="amount-secondary">Delivers exact {sats} sats to seller</div>
      </div>
      <div class="receipt" aria-label="Mock checkout summary">
        <div class="row"><span>Order subtotal</span><strong>{sub}</strong></div>
        <div class="row"><span>Card / provider fee</span><strong>{pfee}</strong></div>
        <div class="row"><span>Bitcoin network fee</span><strong>{nfee}</strong></div>
        <div class="row total"><span>Total charged (mock)</span><strong>{tot}</strong></div>
        <div class="row"><span>Seller BTC address</span><strong class="mono wrap-anywhere">{addr}</strong></div>
      </div>
      <form method="post" action="/fiat-checkout/mock/{sid}" style="margin-top:14px;">
        <input type="hidden" name="action" value="pay_exact"/>
        <button type="submit" class="cta cta-primary" id="ob-mock-pay-exact" style="width:100%;justify-content:center;min-height:48px;">Pay {tot} with Apple Pay / Card (Mock)</button>
      </form>
      <p class="meta" style="margin-top:10px;font-size:0.82rem;">{disclosure}</p>
    </div>
    <div class="pay-side">
      <div class="panel">
        <strong>Test Edge-Case Scenarios</strong>
        <p class="meta">Simulate provider outcomes to verify state transitions and buyer recovery UX:</p>
        <form method="post" action="/fiat-checkout/mock/{sid}" style="margin-top:8px;">
          <input type="hidden" name="action" value="underpay"/>
          <button type="submit" class="cta cta-secondary" id="ob-mock-underpay" style="width:100%;justify-content:center;">Simulate Underpayment</button>
        </form>
        <form method="post" action="/fiat-checkout/mock/{sid}" style="margin-top:8px;">
          <input type="hidden" name="action" value="overpay"/>
          <button type="submit" class="cta cta-secondary" id="ob-mock-overpay" style="width:100%;justify-content:center;">Simulate Overpayment</button>
        </form>
        <form method="post" action="/fiat-checkout/mock/{sid}" style="margin-top:8px;">
          <input type="hidden" name="action" value="fail"/>
          <button type="submit" class="cta cta-secondary" id="ob-mock-fail" style="width:100%;justify-content:center;">Simulate Card Declined</button>
        </form>
        <form method="post" action="/fiat-checkout/mock/{sid}" style="margin-top:8px;">
          <input type="hidden" name="action" value="cancel"/>
          <button type="submit" class="cta cta-secondary" id="ob-mock-cancel" style="width:100%;justify-content:center;">Cancel &amp; Return to Order</button>
        </form>
      </div>
    </div>
  </div>
</div>"##,
        sid = esc(&session.session_id),
        store = esc(&session.store_name),
        title = esc(&session.title),
        tot = esc(&session.quote.total_display()),
        sats = session.quote.exact_crypto_sats,
        sub = esc(&session.quote.subtotal_display()),
        pfee = esc(&session.quote.provider_fee_display()),
        nfee = esc(&session.quote.network_fee_display()),
        addr = esc(&session.quote.destination_address),
        disclosure = esc(FIAT_KYC_DISCLOSURE),
    );
    layout(
        "Mock Card Checkout (Test Mode) · OpenBazaar",
        "Mock card to exact crypto checkout simulator (no real charge)",
        &url,
        None,
        &simple_header(),
        &body,
        "",
    )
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
        NOINDEX,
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
        assert!(html.contains("Open in OpenBazaar"));
        assert!(html.contains("data-ob-deeplink="));
        assert!(html.contains("ob-deeplink-fallback"));
        assert!(html.contains("Copy openbazaar:// link"));
        assert!(html.contains("/assets/deeplink.js"));
        assert!(html.contains("Buy with Bitcoin") || html.contains("Buy now"));
        assert!(html.contains("Pay with"));
        assert!(html.contains(r#"name="rail""#));
        assert!(html.contains(r#"value="btc""#));
        assert!(html.contains("#F7931A"));
        assert!(html.contains("ob-checkout"));
        assert!(html.contains(r#"autocomplete="on""#));
        assert!(html.contains(r#"autocomplete="shipping name""#));
        assert!(html.contains(r#"autocomplete="shipping address-line1""#));
        assert!(html.contains(r#"autocomplete="shipping postal-code""#));
        assert!(html.contains(r#"class="ship-fields""#));
        assert!(html.contains("/assets/checkout.js"));
        assert!(html.contains(&listing.title));
        assert!(html.contains(&verified.store.name));
        assert!(html.contains("@media (max-width: 720px)"));
        assert!(html.contains("position: static"));
        assert!(html.contains("max-width: min(1040px, 100%)"));
        assert!(html.contains("minmax(0, 1.35fr) minmax(300px, 0.85fr)"));
    }

    #[test]
    fn checkout_status_page_has_qr_and_copy() {
        let status = serde_json::json!({
            "token": "ab".repeat(32),
            "title": "Pocket tee",
            "storeName": "Marlow",
            "rail": "btc",
            "railLabel": "Bitcoin",
            "address": "tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh",
            "paymentTarget": "tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh",
            "paymentTargetLabel": "Payment address",
            "amountSats": 25000,
            "itemsSats": 22000,
            "shippingSats": 3000,
            "amountPrimary": "0.00025 BTC",
            "amountSecondary": "25,000 sats",
            "amountCopy": "25000",
            "uri": "bitcoin:tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh?amount=0.00025",
            "bip21": "bitcoin:tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh?amount=0.00025",
            "status": "Awaiting payment",
            "statusLabel": "Waiting for payment",
            "quantity": 1,
            "variantLabel": "M / Navy",
            "serviceLabel": "Standard",
            "quote": { "currency": "USD", "total": 4200 }
        });
        let qr = crate::checkout::payment_qr_svg(status["uri"].as_str().unwrap());
        let html = render_checkout("https://shop.openbazaar.org", &status, &qr, false);
        assert!(html.contains("Pay with Bitcoin"));
        assert!(html.contains("Open in Wallet"));
        assert!(html.contains("bitcoin:tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh?amount=0.00025"));
        assert!(html.contains("tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh"));
        assert!(html.contains("0.00025 BTC"));
        assert!(html.contains("25,000 sats") || html.contains("data-copy-text"));
        assert!(html.contains("$42.00 USD"));
        assert!(html.contains("data-copy-text"));
        assert!(html.contains("<svg"));
        assert!(html.contains("#F7931A"));
        assert!(html.contains("pay-side"));
        assert!(html.contains("Need Bitcoin?"));
        assert!(html.contains("wallet-cta"));
        assert!(html.contains("ob-fiat-onramp"));
        assert!(html.contains("buy.moonpay.com"));
        assert!(html.contains("walletAddress=tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh"));
        assert!(html.contains("overflow-x: clip"));
        assert!(html.contains("clip-path: inset(50%)"));
        assert!(html.contains("wrap-anywhere"));
        assert!(!html.contains("shipTo"));
        let fiat_first = render_checkout("https://shop.openbazaar.org", &status, &qr, true);
        assert!(fiat_first.contains("ob-fiat-onramp is-primary"));
        let fiat_pos = fiat_first.find("ob-fiat-onramp").unwrap();
        let wallet_pos = fiat_first.find("ob-wallet-cta").unwrap();
        assert!(fiat_pos < wallet_pos, "fiat panel should lead when ?pay=fiat");
    }

    #[test]
    fn checkout_status_page_supports_lightning_uri() {
        let status = serde_json::json!({
            "token": "cd".repeat(32),
            "title": "Sticker",
            "storeName": "Marlow",
            "rail": "ln",
            "railLabel": "Lightning",
            "paymentTarget": "lnbc1invoice",
            "paymentTargetLabel": "Lightning invoice",
            "amountSats": 1000,
            "itemsSats": 1000,
            "shippingSats": 0,
            "amountPrimary": "1,000 sats",
            "amountSecondary": "0.00001 BTC",
            "amountCopy": "1000",
            "uri": "lightning:LNBC1INVOICE",
            "status": "Awaiting payment",
            "statusLabel": "Waiting for payment",
            "quantity": 1
        });
        let qr = crate::checkout::payment_qr_svg(status["uri"].as_str().unwrap());
        let html = render_checkout("https://shop.openbazaar.org", &status, &qr, false);
        assert!(html.contains("Pay with Lightning"));
        assert!(html.contains("lightning:LNBC1INVOICE"));
        assert!(html.contains("Open in Wallet"));
        assert!(html.contains("Need a Lightning wallet?"));
        assert!(html.contains("#792EE5"));
        assert!(html.contains("pay-rail-icon"));
        assert!(html.contains("strike.me"));
        assert!(html.contains("Copy invoice"));
    }

    #[test]
    fn listing_offers_card_apple_pay_fiat_rail() {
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
        assert!(html.contains(r#"value="fiat""#));
        assert!(html.contains("Card / Apple Pay"));
        assert!(html.contains("overflow-x: clip"));
        assert!(html.contains("clip-path: inset(50%)"));
    }

    #[test]
    fn checkout_hides_bitcoin_and_card_when_the_store_or_node_declines_bitcoin() {
        let catalog = fixture_catalog();
        let mut store = catalog.stores[0].clone();
        if let Some(details) = store.details.as_mut() {
            details.accepts_bitcoin = false;
            details.accepts_xmr = true;
        }
        let listing = catalog.listings.iter().find(|l| l.store_id == store.id).unwrap().clone();
        let hash = *listing.content_hash().unwrap().as_bytes();
        let verified = VerifiedStore {
            store,
            listings: vec![VerifiedListing { listing, hash }],
        };
        let declined = render_listing("https://shop.openbazaar.org", &verified, &verified.listings[0]);
        assert!(!declined.contains(r#"value="btc""#), "{declined}");
        assert!(!declined.contains(r#"value="fiat""#), "{declined}");
        assert!(!declined.contains("Card / Apple Pay"));
        assert!(declined.contains(r#"value="xmr""#));

        let fixture = fixture_stores().into_iter().next().unwrap();
        let monero_only = crate::checkout::NodeCoins { bitcoin: false, lightning: false, monero: true, zcash: false };
        let html = render_listing_for("https://shop.openbazaar.org", &fixture, &fixture.listings[0], monero_only);
        assert!(!html.contains(r#"value="btc""#), "{html}");
        assert!(!html.contains(r#"value="fiat""#), "{html}");
        assert!(!html.contains("Card / Apple Pay"));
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
        assert!(html.contains("/brand/ob-mark.svg"));
        assert!(html.contains("Instrument Sans"));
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
        assert!(empty.contains("No products yet"));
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

#[cfg(test)]
mod ws0_tests {
    use super::*;

    fn store() -> VerifiedStore {
        let catalog = openbazaar_protocol::fixture_catalog();
        let store = catalog.stores[0].clone();
        let listings = catalog.listings.iter()
            .filter(|l| l.store_id == store.id)
            .map(|l| VerifiedListing { listing: l.clone(), hash: *l.content_hash().unwrap().as_bytes() })
            .collect();
        VerifiedStore { store, listings }
    }

    fn moonpay_href(status: &serde_json::Value) -> String {
        let html = render_checkout("https://shop.openbazaar.org", status, "", true);
        html.split("href=\"")
            .skip(1)
            .map(|part| part.split('"').next().unwrap())
            .find(|url| url.starts_with("https://buy.moonpay.com/") && url.contains("walletAddress="))
            .unwrap()
            .replace("&amp;", "&")
    }

    fn check_fiat(currency: &str, total: u64, expected_code: &str, expected_amount: &str) {
        for rail in ["btc", "zec"] {
            let status = serde_json::json!({
                "token": "ab",
                "rail": rail,
                "address": "test-address",
                "amountSats": 25000,
                "quote": { "currency": currency, "total": total }
            });
            assert_eq!(
                moonpay_href(&status),
                format!("https://buy.moonpay.com/?currencyCode={rail}&walletAddress=test-address&baseCurrencyCode={expected_code}&baseCurrencyAmount={expected_amount}")
            );
        }
    }

    #[test]
    fn moonpay_usd_handoff() { check_fiat("USD", 4205, "usd", "42.05"); }
    #[test]
    fn moonpay_eur_handoff() { check_fiat("EUR", 1999, "eur", "19.99"); }
    #[test]
    fn moonpay_gbp_handoff() { check_fiat("GBP", 3050, "gbp", "30.50"); }
    #[test]
    fn moonpay_jpy_handoff() { check_fiat("JPY", 15000, "jpy", "15000"); }
    #[test]
    fn moonpay_other_fiat_handoff() {
        check_fiat("CAD", 1001, "cad", "10.01");
        check_fiat("CHF", 800, "chf", "8.00");
    }

    #[test]
    fn moonpay_btc_handoff() {
        let status = serde_json::json!({
            "rail": "btc", "address": "test-address", "amountSats": 25000, "quote": null
        });
        assert_eq!(
            moonpay_href(&status),
            "https://buy.moonpay.com/?currencyCode=btc&walletAddress=test-address&quoteCurrencyAmount=0.00025"
        );
    }

    #[test]
    fn moonpay_zec_crypto_handoff() {
        let status = serde_json::json!({
            "rail": "zec", "address": "test-address", "amountSats": 25000,
            "payment": { "amountZec": "0.125" }
        });
        assert_eq!(
            moonpay_href(&status),
            "https://buy.moonpay.com/?currencyCode=zec&walletAddress=test-address&quoteCurrencyAmount=0.125"
        );
    }

    #[test]
    fn moonpay_invalid_quote_does_not_prefill_fiat() {
        for quote in [
            serde_json::json!({"currency":"EUR","total":0}),
            serde_json::json!({"currency":"E&R","total":100}),
            serde_json::json!({"currency":"BTC","total":100}),
            serde_json::json!({"total":100}),
        ] {
            let status = serde_json::json!({"rail":"btc","address":"test-address","quote":quote});
            let url = moonpay_href(&status);
            assert!(!url.contains("baseCurrency"), "{url}");
            assert!(!url.contains("quoteCurrency"), "{url}");
        }
        let checkout = render_checkout("https://shop.openbazaar.org", &serde_json::json!({"token":"ab"}), "", false);
        assert!(checkout.contains(NOINDEX));
        assert!(!checkout.contains("rel=\"canonical\""));
    }

    fn ld(html: &str) -> serde_json::Value {
        let start = "<script type=\"application/ld+json\">";
        let body = html.split(start).nth(1).unwrap().split("</script>").next().unwrap();
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn listing_has_canonical_metadata_and_product_json_ld() {
        let mut store = store();
        let entry_index = 0;
        {
            let listing = &mut store.listings[entry_index].listing;
            listing.title = "Mug </script><script>alert(1)</script>".into();
            listing.description = "A mug & saucer.".into();
            listing.stock = 2;
            listing.details = Some(openbazaar_protocol::ListingDetails {
                id: openbazaar_protocol::ListingId([3; 16]),
                images: vec![[1; 32], [2; 32]],
                price: Some(openbazaar_protocol::FiatPrice {
                    currency: "EUR".into(), amount: 1250, shipping: 0,
                }),
            });
        }
        let entry = &store.listings[entry_index];
        let html = render_listing("https://shop.openbazaar.org", &store, entry);
        let product = ld(&html);
        assert_eq!(product["@context"], "https://schema.org");
        assert_eq!(product["@type"], "Product");
        assert_eq!(product["name"], entry.listing.title);
        assert_eq!(product["offers"]["@type"], "Offer");
        assert_eq!(product["offers"]["price"], "12.50");
        assert_eq!(product["offers"]["priceCurrency"], "EUR");
        assert_eq!(product["offers"]["availability"], "https://schema.org/InStock");
        assert_eq!(product["image"].as_array().unwrap().len(), 2);
        assert!(!html.contains("<script>alert(1)</script>"));
        let url = format!(
            "https://shop.openbazaar.org/store/{}/listing/{}",
            store.store_id_hex(),
            listing_slug(&entry.listing, &entry.hash)
        );
        assert!(html.contains(&format!("<link rel=\"canonical\" href=\"{url}\"/>")));
        assert!(html.contains(&format!("<meta property=\"og:url\" content=\"{url}\"/>")));
        assert_eq!(html.matches("property=\"og:type\"").count(), 1);
        assert!(html.contains("property=\"og:type\" content=\"product\""));

        store.listings[0].listing.stock = 0;
        store.listings[0].listing.details.as_mut().unwrap().price = None;
        store.listings[0].listing.price_sats = 18000;
        let product = ld(&render_listing("https://shop.openbazaar.org", &store, &store.listings[0]));
        assert_eq!(product["offers"]["availability"], "https://schema.org/OutOfStock");
        assert_eq!(product["offers"]["priceCurrency"], "BTC");
        assert_eq!(product["offers"]["price"], "0.00018000");
    }

    #[test]
    fn home_and_store_metadata_use_self_hosted_fonts() {
        let store = store();
        let home = render_home("https://shop.openbazaar.org/", &[store.clone()], &HomeQuery::default(), "mainnet");
        assert!(home.contains("<link rel=\"canonical\" href=\"https://shop.openbazaar.org/\"/>"));
        let directory = render_home(
            "https://shop.openbazaar.org", &[store.clone()], &HomeQuery::parse("view=stores"), "mainnet",
        );
        assert!(directory.contains("<title>Stores · OpenBazaar marketplace</title>"));
        assert!(directory.contains("href=\"https://shop.openbazaar.org/?view=stores\""));
        let page = render_store("https://shop.openbazaar.org", &store);
        assert!(page.contains(&format!(
            "<link rel=\"canonical\" href=\"https://shop.openbazaar.org/store/{}\"/>",
            store.store_id_hex()
        )));
        assert_eq!(ld(&page)["name"], store.store.name);
        for html in [&home, &directory, &page] {
            assert!(!html.contains("fonts.googleapis.com"));
            assert!(!html.contains("fonts.gstatic.com"));
            assert!(html.contains("/assets/fonts/instrument-sans-latin-v4.woff2"));
        }
        let missing = render_not_found("https://shop.openbazaar.org", "Missing");
        assert!(missing.contains(NOINDEX));
        assert!(!missing.contains("rel=\"canonical\""));
    }
}
