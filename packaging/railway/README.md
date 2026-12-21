# Railway services

Images and entrypoints for headless OpenBazaar nodes on [Railway](https://railway.app).

| Service | Dockerfile | Entrypoint | Network | Role |
|---------|------------|------------|---------|------|
| Vendor / home node | `/Dockerfile` (`ENTRYPOINT vendor`) | `packaging/railway/vendor.sh` | mainnet (CMD) or override | Tor home node + web shop |
| Moderator | `packaging/railway/moderator.Dockerfile` | `packaging/railway/moderator.sh` | testnet4 | Dispute moderator |
| **Mainnet seed + clearnet gateway** | `packaging/railway/mainnet-gateway.Dockerfile` | `packaging/railway/mainnet-gateway.sh` | **mainnet** | Discovery replica + `ob-gateway` marketplace |

All of these:

- Start as root, `chown` the Railway volume at `/data`, then `setpriv` to uid `10001` (`openbazaar`).
- Run a **C tor** sidecar (`SocksPort 9050`, `ControlPort 9051`) and pass `--external-tor /data/tor-c` + `--proxy socks5h://127.0.0.1:9050` (embedded `--tor` / Arti is not used).
- **Must not** declare a Docker `VOLUME` — Railway rejects that keyword and mounts `/data` itself (5 GB+).

`ob-node` binds `127.0.0.1` and answers `421 Misdirected Request` for non-loopback `Host` headers. Clearnet traffic therefore goes through a same-container listener that Railway’s HTTPS proxy can reach (`ob-gateway` or `--web-listen`), while peers use the node’s Tor store onion.

---

## Mainnet seed + `ob-gateway`

Single Railway service that is both:

1. A **mainnet discovery / introduction seed** (`ob-node --remote --discovery-replica`), and
2. The **clearnet browse-all marketplace** (`ob-gateway` on `$PORT`).

### Deploy

1. New Railway service in project `openbazaar-onion-letter` (or a dedicated mainnet project).
2. Connect this repo; set:
   - `RAILWAY_DOCKERFILE_PATH=packaging/railway/mainnet-gateway.Dockerfile`
3. Attach a **persistent volume at `/data`**.
4. Set environment variables (below).
5. Give the service a public domain (e.g. `shop.openbazaar.org`) so Railway terminates TLS on `$PORT`.
6. Deploy. In the logs, find:

   ```text
   mainnet-gateway: MAINNET STORE ONION: <56chars>.onion
   ```

   Keep that hostname for `crates/node/src/seeds.rs` once the directory signing key is ready.

### Environment

| Variable | Required | Meaning |
|----------|----------|---------|
| `OB_VAULT_PASSPHRASE` | **yes** | Unlocks `--vault passphrase` for `ob-node` |
| `OB_GATEWAY_ORIGIN` | recommended | Public `https://` origin for OG tags / absolute links (default `https://$RAILWAY_PUBLIC_DOMAIN` or `https://shop.openbazaar.org`) |
| `PORT` | no | Gateway listen port (Railway sets this; default `8080`) |
| `OB_NODE_PORT` | no | Loopback node port (default `8787`) |
| `OB_BOOTSTRAP_REPLICA` | no | Comma/space-separated onion(s) passed as repeatable `--bootstrap-replica` |
| `OB_GATEWAY_REFRESH_SECS` | no | Catalog cache refresh (default `60`) |
| `OB_GATEWAY_NETWORK` | no | Homepage badge (default `mainnet`) |
| `OB_GUEST_CHECKOUT` | no | Node-side guest checkout (`0`/`false` to disable; default on) |
| `OB_GUEST_STORE_ENDPOINTS` | no | Optional `storeIdHex=http://host:port` overrides so the seed can reach a vendor over private HTTP (e.g. Railway internal URL for `mainnet-merch`) when onion dial is undesired |
| `OB_WEB_ACCESS_KEY` | no | Not used by this image (no `--web-listen`); pairing stays Tor-only |

### Guest web checkout

`ob-gateway` listing pages expose **Buy with Bitcoin**. Orders are sealed by the co-located seed (`POST /public/guest-order`) and delivered to the seller’s `ob-node` (Tor onion from the verified store record, or `OB_GUEST_STORE_ENDPOINTS`). The seller mints the payment address; the gateway never holds funds.

**Redeploy:** `mainnet-gateway` (seed + gateway). Optionally set `OB_GUEST_STORE_ENDPOINTS` after copying the merch store id from `/api/stores`. Vendor services (`mainnet-merch`) need no new env vars if their store onion is already in the catalog.

### Mainnet directory key (already shipped)

`crates/node/src/seeds.rs` now ships:

- `MAINNET_DOCUMENT_KEY` — BIP-340 x-only pubkey (secret stays offline)
- `MAINNET_INTRODUCTIONS` — `fuwycuprgvfudxyirl5djo5toam7dl25u7yz7an3bu25nyoja5rakwyd.onion`

`ob-node sign-seed` / `sign_admission_index` accept either the testnet4 or mainnet shipped operator key. Sign a head offline:

```bash
openssl rand -hex 32 > data/mainnet-seed-document.key   # only if rotating; keep existing secret offline
ob-node sign-seed \
  --key data/mainnet-seed-document.key \
  --sequence 1 \
  --introductions fuwycuprgvfudxyirl5djo5toam7dl25u7yz7an3bu25nyoja5rakwyd.onion \
  --out /tmp/document.obsd
```

Copy `document.obsd` onto the introduction under `mainnet/directory/document.obsd` (never the secret key).

---

## Moderator (testnet4)

```text
RAILWAY_DOCKERFILE_PATH=packaging/railway/moderator.Dockerfile
```

Requires `OB_VAULT_PASSPHRASE`, volume at `/data`, and usually `OB_WEB_ACCESS_KEY` plus a public domain for browser admin (`--web-listen` on `$PORT`).

## Vendor / home node

Root `/Dockerfile` with `packaging/railway/vendor.sh`. CMD defaults to mainnet `--remote --tor`; the entrypoint swaps embedded Tor for the C tor sidecar.
