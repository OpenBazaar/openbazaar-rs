# ob-gateway — Clearnet Storefront Web Gateway

Read-only HTTP gateway that serves a **browse-all marketplace homepage** plus verified OpenBazaar storefronts and listings on the clearnet (for example `https://shop.openbazaar.org`).

It pulls signed catalog records from a configured `ob-node` (`GET /public/catalog` and `/public/media/{hash}`), verifies BIP-340 store and listing signatures (and optional `OBCX` catalog indexes) before rendering, caches them in memory for a short refresh interval, and never accepts payments itself.

## Routes

| Path | Purpose |
|------|---------|
| `/` | Browse-all marketplace (products grid + stores directory) |
| `/?q=…` | Search products/stores |
| `/?category=…` | Category filter pills |
| `/?view=stores` | Stores directory view |
| `/store/<store-id>` | Storefront HTML + Open Graph tags |
| `/store/<store-id>/listing/<id-or-slug>` | Listing HTML + product OG / Twitter cards |
| `/media/<sha256>` | Proxied, hash-checked listing/store images |
| `/api/stores` | JSON list of stores |
| `/api/store/<store-id>` | JSON store + listings |
| `/api/store/<store-id>/listing/<id-or-slug>` | JSON listing |
| `/health` | Liveness |

The homepage includes:

- OpenBazaar wordmark, **Search marketplace**, Mainnet/Testnet4 badge, Download CTA
- Category pills and Products / Stores tabs
- Responsive product grid (image, title, store, fiat + sats/BTC, category)
- Stores directory (avatar, name, tagline, listing count)
- Empty-state copy for a fresh seed node, plus a read-only preview banner
- Open Graph + Twitter Card meta tags (also on store and listing pages)

Listing and store pages also include a **Buy in OpenBazaar** CTA (`openbazaar://…` deep links) and a link to `https://openbazaar.org`.

## How it connects to `ob-node`

`ob-gateway` is a thin clearnet front for a headless node:

1. On start (and every `OB_GATEWAY_REFRESH_SECS`, default 60s) it `GET`s `{OB_NODE_URL}/public/catalog`.
2. It BIP-340-verifies every store/listing (and optional catalog index), then keeps a verified in-memory cache.
3. Product images are fetched from `{OB_NODE_URL}/public/media/{sha256}`, re-hashed, and served at `/media/{sha256}`.
4. Search and category filters run against the cache — the node has no public `/search` route.

Default `OB_NODE_URL` is `http://127.0.0.1:8787` (the usual `ob-node serve` port). Point it at any reachable node HTTP base URL: local sidecar, Docker Compose loopback, LAN, or a Tor onion HTTP endpoint if your host can dial it.

## Run locally

```bash
# Terminal 1: an ob-node that already holds replicated catalogs
ob-node serve 8787 --remote …

# Terminal 2: gateway
cargo run -p ob-gateway -- \
  --node-url http://127.0.0.1:8787 \
  --origin http://127.0.0.1:8080 \
  --listen 127.0.0.1:8080 \
  --network mainnet
```

Environment variables (same meaning as flags): `OB_NODE_URL`, `OB_GATEWAY_ORIGIN`, `OB_GATEWAY_LISTEN`, `OB_GATEWAY_REFRESH_SECS`, `OB_GATEWAY_NETWORK` / `OB_NETWORK`.

## Docker Compose (node + gateway)

```bash
cd crates/gateway
echo 'OB_VAULT_PASSPHRASE=choose a long passphrase' > .env && chmod 600 .env
# optional: OB_GATEWAY_ORIGIN=https://shop.openbazaar.org
docker compose up -d --build
# marketplace: http://127.0.0.1:8080/
```

See [`docker-compose.yml`](./docker-compose.yml). The gateway uses `network_mode: service:ob-node` so it talks to the node on `127.0.0.1:8787`; port `8080` is published for browsers. Node data persists in the `ob-node-data` volume.

## Deploy `shop.openbazaar.org`

```bash
docker build -t ob-gateway -f crates/gateway/Dockerfile .
docker run -d --name ob-gateway -p 8080:8080 \
  -e OB_NODE_URL=http://ob-node:8787 \
  -e OB_GATEWAY_ORIGIN=https://shop.openbazaar.org \
  -e OB_GATEWAY_NETWORK=mainnet \
  ob-gateway
```

Put TLS termination (Caddy, nginx, Cloudflare) in front of port 8080 and point `shop.openbazaar.org` at it. The gateway itself speaks plain HTTP and expects `OB_GATEWAY_ORIGIN` to be the public `https://` origin used in absolute links and OG tags.

The backing node should be a catalog replica (introduction / discovery peer) that already verifies and stores signed `OBST` / `OBLS` / `OBCX` records. The gateway re-verifies every record before display.

## Security notes

- Only `GET` (and `OPTIONS` for CORS on JSON). No order, wallet, or write routes.
- Unsigned or invalid records are dropped, never rendered.
- Media is re-hashed; mismatched bytes are refused.
- CSP allows styles and self form posts for marketplace search; pages have no scripts.
- HTML output escapes user-controlled search and catalog text.
