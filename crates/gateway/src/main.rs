//! Clearnet storefront gateway binary (browse + guest Buy with Bitcoin).
//!
//! Environment:
//! - `OB_NODE_URL` — backing node (default `http://127.0.0.1:8787`)
//! - `OB_GATEWAY_ORIGIN` — public origin (default `https://shop.openbazaar.org`)
//! - `OB_GATEWAY_LISTEN` — bind address (default `0.0.0.0:8080`)
//! - `OB_GATEWAY_REFRESH_SECS` — catalog refresh interval (default `60`)
//! - `OB_GATEWAY_NETWORK` / `OB_NETWORK` — `mainnet` or `testnet4` badge (default `mainnet`)
//! - `OB_GATEWAY_MEDIA_DIR` — disk cache for `/media/<sha256>` (default `/data/gateway-media` when `/data` is writable)
//! - `OB_GATEWAY_FIAT_CHECKOUT` — enable feature-flagged hosted fiat checkout (default `false`)
//! - `OB_GATEWAY_FIAT_PROVIDER` — fiat provider (`mock` for test mode; default `none`)
//!
//! Guest checkout is proxied to `{OB_NODE_URL}/public/guest-order`. On the node,
//! optional `OB_GUEST_STORE_ENDPOINTS` and `OB_GUEST_CHECKOUT` apply (see README).
//!
//! Flags: `--node-url`, `--origin`, `--listen`, `--refresh-secs`, `--network`,
//! `--fiat-checkout`, `--fiat-provider`

use std::env;
use std::time::Duration;

use ob_gateway::{serve, CatalogCache, GatewayConfig};

fn main() {
    let mut config = GatewayConfig::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--node-url" => {
                if let Some(v) = args.next() {
                    config.node_url = v;
                }
            }
            "--origin" => {
                if let Some(v) = args.next() {
                    config.public_origin = v;
                }
            }
            "--listen" => {
                if let Some(v) = args.next() {
                    config.listen = v;
                }
            }
            "--refresh-secs" => {
                if let Some(v) = args.next() {
                    if let Ok(secs) = v.parse::<u64>() {
                        config.refresh = Duration::from_secs(secs.max(5));
                    }
                }
            }
            "--network" => {
                if let Some(v) = args.next() {
                    config.network = match v.trim().to_ascii_lowercase().as_str() {
                        "testnet4" | "testnet" => "testnet4".into(),
                        _ => "mainnet".into(),
                    };
                }
            }
            "--fiat-checkout" => {
                config.fiat_checkout.enabled = true;
                if config.fiat_checkout.provider == "none" {
                    config.fiat_checkout.provider = "mock".into();
                }
            }
            "--fiat-provider" => {
                if let Some(v) = args.next() {
                    config.fiat_checkout.provider = v.trim().to_ascii_lowercase();
                }
            }
            "--help" | "-h" => {
                eprintln!(
                    "ob-gateway — clearnet OpenBazaar storefront gateway\n\n\
                     --node-url URL          backing ob-node (default env OB_NODE_URL)\n\
                     --origin URL            public origin (default env OB_GATEWAY_ORIGIN)\n\
                     --listen ADDR           bind address (default env OB_GATEWAY_LISTEN)\n\
                     --refresh-secs N        catalog refresh interval\n\
                     --network mainnet|testnet4  homepage network badge\n\
                     --fiat-checkout         enable feature-flagged hosted fiat checkout (off by default)\n\
                     --fiat-provider NAME    fiat checkout provider (e.g. mock)"
                );
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                std::process::exit(2);
            }
        }
    }
    if let Ok(secs) = env::var("OB_GATEWAY_REFRESH_SECS") {
        if let Ok(n) = secs.parse::<u64>() {
            config.refresh = Duration::from_secs(n.max(5));
        }
    }
    let cache = CatalogCache::new(config);
    if let Err(err) = serve(cache, None) {
        eprintln!("ob-gateway failed: {err}");
        std::process::exit(1);
    }
}
