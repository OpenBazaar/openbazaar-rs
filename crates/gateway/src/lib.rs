//! Clearnet read-only storefront gateway for OpenBazaar.
//!
//! Fetches signed store and listing records from a configured `ob-node`
//! (`GET /public/catalog`, `/public/store`, `/public/media/{hash}`), verifies
//! every cryptographic signature, and serves shareable HTML storefronts with
//! Open Graph / Twitter Card meta tags plus JSON API mirrors.

#![forbid(unsafe_code)]

mod browse;
mod catalog;
mod deep_link;
mod html;
mod server;
mod slug;
mod verify;

pub use browse::{categories, filtered_stores, listing_cards, HomeQuery, HomeView};
pub use catalog::{CatalogCache, GatewayConfig, VerifiedListing, VerifiedStore};
pub use deep_link::{deep_link_listing, deep_link_store, parse_deep_link, DeepLink};
pub use html::{render_home, render_listing, render_not_found, render_store};
pub use server::{serve, serve_once};
pub use slug::{listing_matches, listing_slug};
pub use verify::{from_hex, to_hex, verify_catalog_payload, verify_store_payload};
