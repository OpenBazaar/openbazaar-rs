//! Clearnet storefront gateway for OpenBazaar.
//!
//! Fetches signed store and listing records from a configured `ob-node`
//! (`GET /public/catalog`, `/public/media/{hash}`), verifies every cryptographic
//! signature, and serves shareable HTML storefronts with Open Graph / Twitter
//! Card meta tags plus JSON API mirrors.
//!
//! Guest **Buy with Bitcoin** checkout posts to the upstream node's
//! `/public/guest-order` (ephemeral buyer keys + sealed mail). The gateway never
//! holds funds or mints seller payment addresses.

#![forbid(unsafe_code)]

mod browse;
mod catalog;
mod checkout;
mod deep_link;
pub mod fiat_checkout;
mod html;
mod media_cache;
mod seo;
mod server;
mod slug;
mod verify;

pub use browse::{categories, filtered_stores, listing_cards, HomeQuery, HomeView};
pub use catalog::{CatalogCache, GatewayConfig, VerifiedListing, VerifiedStore};
pub use checkout::{bip21_qr_svg, listing_commerce_json};
pub use deep_link::{deep_link_listing, deep_link_store, parse_deep_link, DeepLink};
pub use fiat_checkout::{
    sign_webhook_body, verify_webhook_signature, FiatCheckoutConfig, FiatCheckoutError,
    FiatCheckoutManager, FiatCheckoutProvider, FiatCheckoutSession, FiatPaymentState, FiatQuote,
    FiatQuoteRequest, MockFiatProvider, ProviderSession, RefundRequest, RefundResult,
    WebhookEvent, WebhookEventKind, FIAT_KYC_DISCLOSURE,
};
pub use html::{
    render_checkout, render_checkout_with_fiat, render_home, render_listing,
    render_mock_fiat_checkout, render_not_found, render_store,
};
pub use server::{serve, serve_once};
pub use slug::{listing_matches, listing_slug};
pub use verify::{from_hex, to_hex, verify_catalog_payload, verify_store_payload};
