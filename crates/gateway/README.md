# ob-gateway — Clearnet Storefront Web Gateway

Read-only HTTP gateway that serves **verified** OpenBazaar storefronts and listings on the clearnet (for example `https://shop.openbazaar.org`).

It pulls signed catalog records from a configured `ob-node` (`GET /public/catalog` and `/public/media/{hash}`), verifies BIP-340 store and listing signatures (and optional `OBCX` catalog indexes) before rendering, and never accepts payments itself.

## Routes

| Path | Purpose |
|------|---------|
| `/` | Index of verified stores |
| `/store/<store-id>` | Storefront HTML + Open Graph tags |
| `/store/<store-id>/listing/<id-or-slug>` | Listing HTML + product OG / Twitter cards |
| `/media/<sha256>` | Proxied, hash-checked listing/store images |
| `/api/stores` | JSON list of stores |
| `/api/store/<store-id>` | JSON store + listings |
| `/api/store/<store-id>/listing/<id-or-slug>` | JSON listing |
| `/health` | Liveness |

Each storefront and listing page includes:

- Open Graph + Twitter Card meta tags (title, description, image, price)
- A **Buy in OpenBazaar** CTA using `openbazaar://store/...` deep links
- A fallback link to `https://openbazaar.org` to install the app

## Run locally

```bash
# Terminal 1: an ob-node that already holds replicated catalogs
ob-node serve 8787 --remote …

# Terminal 2: gateway
cargo run -p ob-gateway -- \
  --node-url http://127.0.0.1:8787 \
  --origin http://127.0.0.1:8080 \
  --listen 127.0.0.1:8080
```

Environment variables (same meaning as flags): `OB_NODE_URL`, `OB_GATEWAY_ORIGIN`, `OB_GATEWAY_LISTEN`, `OB_GATEWAY_REFRESH_SECS`.

## Deploy `shop.openbazaar.org`

```bash
docker build -t ob-gateway -f crates/gateway/Dockerfile .
docker run -d --name ob-gateway -p 8080:8080 \
  -e OB_NODE_URL=http://ob-node:8787 \
  -e OB_GATEWAY_ORIGIN=https://shop.openbazaar.org \
  ob-gateway
```

Put TLS termination (Caddy, nginx, Cloudflare) in front of port 8080 and point `shop.openbazaar.org` at it. The gateway itself speaks plain HTTP and expects `OB_GATEWAY_ORIGIN` to be the public `https://` origin used in absolute links and OG tags.

The backing node should be a catalog replica (introduction / discovery peer) that already verifies and stores signed `OBST` / `OBLS` / `OBCX` records. The gateway re-verifies every record before display.

## Security notes

- Only `GET` (and `OPTIONS` for CORS on JSON). No order, wallet, or write routes.
- Unsigned or invalid records are dropped, never rendered.
- Media is re-hashed; mismatched bytes are refused.
- CSP disallows scripts; pages are static HTML only.
