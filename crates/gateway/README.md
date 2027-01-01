# ob-gateway — Clearnet Storefront Web Gateway

HTTP gateway that serves a **browse-all marketplace homepage** plus verified OpenBazaar storefronts and listings on the clearnet (for example `https://shop.openbazaar.org`), including **non-custodial guest Buy with Bitcoin** checkout.

It pulls signed catalog records from a configured `ob-node` (`GET /public/catalog` and `/public/media/{hash}`), verifies BIP-340 store and listing signatures (and optional `OBCX` catalog indexes) before rendering, and never holds funds or generates seller payment addresses. Checkout is relayed to the seller’s `ob-node` via the upstream node’s `/public/guest-order` API.

## Routes

| Path | Purpose |
|------|---------|
| `/` | Browse-all marketplace (products grid + stores directory) |
| `/?q=…` | Search products/stores |
| `/?category=…` | Category filter pills |
| `/?view=stores` | Stores directory view |
| `/store/<store-id>` | Storefront HTML + Open Graph tags |
| `/store/<store-id>/listing/<id-or-slug>` | Listing HTML + **Buy with Bitcoin** form |
| `POST /store/<store-id>/listing/<id-or-slug>/checkout` | Create guest order (redirects to `/checkout/<token>`) |
| `/checkout/<token>` | Payment & order status (QR, BIP-21, live status) |
| `/api/checkout/<token>` | JSON status for polling (no shipping PII) |
| `/media/<sha256>` | Proxied, hash-checked listing/store images |
| `/assets/checkout.js` | Checkout UI helpers (totals, copy, status poll) |
| `/api/stores` | JSON list of stores |
| `/robots.txt` | Crawler rules and sitemap location |
| `/sitemap.xml` | XML sitemap of public stores and listings |
| `/assets/fonts/…` | Self-hosted Instrument Sans fonts |
| `/api/store/<store-id>` | JSON store + listings |
| `/api/store/<store-id>/listing/<id-or-slug>` | JSON listing (+ `commerce` variants/shipping) |
| `/health` | Liveness |

Listing pages include **Buy with Bitcoin** (variant / shipping / address form) plus a secondary **Open in OpenBazaar** deep link.

## Guest checkout (non-custodial)

1. Browser submits the listing form to `ob-gateway`.
2. Gateway rate-limits by IP + store, re-checks the verified listing, and `POST`s JSON to `{OB_NODE_URL}/public/guest-order`.
3. The upstream `ob-node` generates an ephemeral buyer keypair, seals a pull-mode order letter to the seller’s mailbox key, dials the seller (Tor onion via the node’s Tor client, or an optional store endpoint override), and returns the **seller-minted** BTC address + exact sat amount.
4. Buyer picks a **Pay with** rail the store accepts (`btc` / `ln` / `xmr` / `zec`). Gateway redirects to `/checkout/<unguessable-token>`. The payment page loads **from the saved session immediately** (no Tor wait) with formatted amounts, QR, and an **Open in Wallet** deep link (`bitcoin:` / `lightning:` / `monero:` / `zcash:`). Status polls hit `/api/checkout/<token>?refresh=1` → node `GET /public/guest-order/<token>?refresh=1` with a short seller pull that falls back to cache (no raw shipping address in responses).

### Upstream / routing env vars

| Variable | Where | Meaning |
|----------|--------|---------|
| `OB_NODE_URL` | gateway | Backing node (default `http://127.0.0.1:8787`). On Railway this is the co-located seed. |
| `OB_GATEWAY_ORIGIN` | gateway | Public `https://` origin for links / OG tags |
| `OB_GATEWAY_LISTEN` | gateway | Bind address (default `0.0.0.0:8080`) |
| `OB_GATEWAY_REFRESH_SECS` | gateway | Catalog refresh (default `60`; runs in the background) |
| `OB_GATEWAY_NETWORK` / `OB_NETWORK` | gateway | Homepage badge |
| `OB_FEATURED_STORES` | gateway | Comma-separated store ids shown in a Featured row, in this order. See [Railway docs](../../packaging/railway/README.md#feature-stores) |
| `OB_GATEWAY_MEDIA_DIR` | gateway | Disk cache for `/media/<sha256>` (default `/data/gateway-media` when `/data` is writable) |
| `OB_GUEST_CHECKOUT` | **node** | Set `0`/`false`/`off` to disable guest orders (default on) |
| `OB_GUEST_STORE_ENDPOINTS` | **node** | Optional `storeIdHex=http://host:port` map (comma/space separated) for direct/internal routing when onion dial is unavailable (e.g. Railway private networking to `mainnet-merch`) |

Seller discovery order on the node: `OB_GUEST_STORE_ENDPOINTS` → followed/admitted replica URL → directory sale onion from the verified store record.

## How it connects to `ob-node`

1. A background loop `GET`s `{OB_NODE_URL}/public/catalog` on start and every `OB_GATEWAY_REFRESH_SECS` (visitor requests serve the last verified snapshot immediately).
2. It BIP-340-verifies every store/listing (and optional catalog index), then keeps a verified in-memory cache.
3. Product images are fetched from `{OB_NODE_URL}/public/media/{sha256}`, re-hashed, cached in memory and (when writable) on disk, pre-warmed after each catalog refresh, and served at `/media/{sha256}`.
4. Guest checkout is proxied to `{OB_NODE_URL}/public/guest-order` (the seed dials seller onions over Tor).

## Run locally

```bash
# Terminal 1: an ob-node that already holds replicated catalogs (+ Tor for remote sellers)
ob-node serve 8787 --remote …

# Terminal 2: gateway
cargo run -p ob-gateway -- \
  --node-url http://127.0.0.1:8787 \
  --origin http://127.0.0.1:8080 \
  --listen 127.0.0.1:8080 \
  --network mainnet
```

## Docker Compose (node + gateway)

```bash
cd crates/gateway
echo 'OB_VAULT_PASSPHRASE=choose a long passphrase' > .env && chmod 600 .env
docker compose up -d --build
```

## Deploy `shop.openbazaar.org`

See also [`packaging/railway/README.md`](../../packaging/railway/README.md) for the combined mainnet seed + gateway image.

```bash
docker build -t ob-gateway -f crates/gateway/Dockerfile .
docker run -d --name ob-gateway -p 8080:8080 \
  -e OB_NODE_URL=http://ob-node:8787 \
  -e OB_GATEWAY_ORIGIN=https://shop.openbazaar.org \
  -e OB_GATEWAY_NETWORK=mainnet \
  ob-gateway
```

On Railway (`mainnet-gateway`): redeploy the seed+gateway service after this change. If a merch vendor is reachable on the private network, set `OB_GUEST_STORE_ENDPOINTS=<storeId>=http://<merch-internal-host>:8787` on that service. Sellers still need Tor `--remote` so orders land in their normal `/sales` queue when dialed via onion.

## Security notes

- Guest order creation is rate-limited per IP and per store (gateway + node).
- Status URLs require an unguessable 32-byte hex token; responses omit shipping address / email.
- Cryptographic store/listing verification is unchanged before render or checkout.
- CSP: `script-src 'self'`, `connect-src 'self'`, `form-action 'self'` (checkout.js only).
- The gateway never custody keys or funds; payment addresses come only from the seller node.
