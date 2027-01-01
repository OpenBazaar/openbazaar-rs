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
mod featured;
mod catalog;
mod checkout;
mod media_cache;
mod seo;
mod deep_link;
mod html;
mod server;
mod slug;
mod verify;

pub use browse::{categories, filtered_stores, listing_cards, HomeQuery, HomeView};
pub use catalog::{CatalogCache, GatewayConfig, VerifiedListing, VerifiedStore};
pub use checkout::{bip21_qr_svg, listing_commerce_json};
pub use deep_link::{deep_link_listing, deep_link_store, parse_deep_link, DeepLink};
pub use html::{render_checkout, render_home, render_listing, render_not_found, render_store};
pub use server::{serve, serve_once};
pub use slug::{listing_matches, listing_slug};
pub use verify::{from_hex, to_hex, verify_catalog_payload, verify_store_payload};
