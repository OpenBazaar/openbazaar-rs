# Railway services

Images and entrypoints for headless OpenBazaar nodes on [Railway](https://railway.app).

| Service | Dockerfile | Entrypoint | Network | Role |
|---------|------------|------------|---------|------|
| Vendor / home node | `/Dockerfile` (`ENTRYPOINT vendor`) | `packaging/railway/vendor.sh` | mainnet (CMD) or override | Tor home node + web shop |
| Testnet4 introduction | `packaging/railway/intro.Dockerfile` | `packaging/railway/intro.sh` | testnet4 | Republishes the existing `ob-orders` introduction onion |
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

1. A **mainnet discovery / introduction seed** (`ob-node --remote --discovery-replica`). The public store onion is the shipped introduction and answers directory queries.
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

   That hostname is already `MAINNET_INTRODUCTIONS`. A redeploy of this service keeps the onion key on `/data` and starts answering directory queries on the same onion. Do not add `--onion`; that would publish a different hostname.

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
| `OB_XMR_DAEMON` | no | Passed as `--xmr-daemon`. The gateway starts with `--no-mainnet-rail-defaults`, so Monero stays off unless this is set. Coin settings stay on, and guest checkout still offers Monero when the store accepts it |
| `OB_ZEC_INDEXER` | no | Passed as `--zec-indexer`. Zcash stays off unless this is set. Guest checkout still offers Zcash when the store accepts it |
| `OB_LIGHTNING` | no | Set `1`/`true`/`on` to pass `--lightning`. Lightning stays off unless this is set. Guest checkout still offers Lightning when the store accepts it |
| `OB_LSP` | no | Passed as `--lsp` |
| `OB_LSP_TOKEN` | no | Passed as `--lsp-token` |
| `OB_NO_LSP` | no | Set `1`/`true`/`on` to pass `--no-lsp` |
| `OB_WEB_ACCESS_KEY` | no | Not used by this image (no `--web-listen`); pairing stays Tor-only |
| `OB_BLOCK_STORES` | no | Comma-separated store ids to remove from this discovery replica and from `ob-gateway`. Blocked ids are refused if a peer submits them again. Restart the service after changing the variable. |
| `OB_FEATURED_STORES` | no | Comma-separated store ids to show in a Featured row on `ob-gateway`, in the listed order. Leave unset to show no row. Blocking takes precedence. Restart the service after changing the variable. |

### Remove test stores

Set `OB_BLOCK_STORES` on the `mainnet-gateway` service and redeploy. The node drops those ids from `/data/mainnet/discovery` and will not accept them from peers. `ob-gateway` hides the same ids. Example for the stores left by earlier test runs:

```text
OB_BLOCK_STORES=1f7db259353b7c74e1584357f2223752e52b6790720c249774b87fe1e47d857e,ac233b7593367c5692b2271cf817c23d0de29ae17ed6d2bef7b4e071e2931ae1,c770f46d4bbe2b59077b720f06b0f0b23212786fd34af7483ad7007699132290,ae13231e2c9f848d2d5099f1f8f430ddaba6503d042b46fff41918fb4994f79b,65f07355f0c86ee761e151349b604825d54c1bd27aeff9c82c95046ccc49ce4b,6337a10a39c4132e975a1da156f6696b84075c00170362f1006ecfae5c0d5a5d,3e15bc71bd76e599bb801ba9bbc556d37b80e29de45c398dfee43ef4c3d7b166,7e2679c68939eb24395c99472692612c39f2f964041e75fe0fc37d7299d4fd7e,8d01a8c37163ddd744fc04bc0e8c452c992eaf5b406ce02affbf5e803a85ab6b
```

Leave the variable set. Clearing it does not unblock a store that was already written to `discovery/blocked-stores`; delete that file only if you intend to accept those ids again.

The same rail env vars are honored by `packaging/railway/vendor.sh` (root `/Dockerfile` / **mainnet-merch**).

### Feature stores

Set `OB_FEATURED_STORES` on the `mainnet-gateway` service and redeploy. It is a comma-separated list of store ids, which you can read from the `storeId` fields of `/api/stores`:

```text
OB_FEATURED_STORES=<first-store-id>,<second-store-id>
```

The gateway homepage and `/?view=stores` show a Featured row at the top, in the operator's order. Duplicate ids are ignored. Featured stores are not repeated in the normal store directory. The same API marks these stores with `featured: true` and gives each a zero-based `featuredOrder`, the position in the configured list; other stores have `featured: false` and `featuredOrder: null`.

Only stores that are already visible are featured. A store that is blocked, hidden, empty, without listings, or whose discovery lease has expired stays out of the row. If an id is in both `OB_FEATURED_STORES` and `OB_BLOCK_STORES`, that store remains blocked. Clear `OB_FEATURED_STORES` and redeploy to remove the row.

### Guest web checkout

`ob-gateway` listing pages expose multi-rail guest checkout (**Bitcoin**, plus **Lightning** / **Monero** / **Zcash** when the verified store’s signed record accepts them). The seed does not start its own Monero, Zcash, or Lightning wallets unless `OB_XMR_DAEMON`, `OB_ZEC_INDEXER`, or `OB_LIGHTNING` is set. Those coin switches stay on, so a store that accepts a rail can still be checked out. Orders are sealed by the co-located seed (`POST /public/guest-order` with `rail`) and delivered to the seller’s `ob-node`. The seller mints the address/invoice; the gateway never holds funds. Payment pages include native wallet deep links (`bitcoin:`, `lightning:`, `monero:`, `zcash:`).

**Redeploy:** `mainnet-gateway` (seed + gateway) and `mainnet-merch` (vendor) when enabling rails. Optionally set `OB_GUEST_STORE_ENDPOINTS` after copying the merch store id from `/api/stores`.

**mainnet-merch rails:** set `OB_XMR_DAEMON`, `OB_ZEC_INDEXER`, and/or `OB_LIGHTNING` (+ `OB_LSP` / `OB_NO_LSP`) on the vendor service, unlock the wallet, then `PUT /xmr/stores`, `PUT /zec/stores`, and/or Lightning store opt-in so the signed store record advertises those rails. Guest checkout pills appear automatically from catalog verification.

### Mainnet directory key (already shipped)

`crates/node/src/seeds.rs` now ships:

- `MAINNET_DOCUMENT_KEY` — BIP-340 x-only pubkey (secret stays offline)
- `MAINNET_INTRODUCTIONS` — `fuwycuprgvfudxyirl5djo5toam7dl25u7yz7an3bu25nyoja5rakwyd.onion`

`ob-node sign-seed` / `sign_admission_index` accept either the testnet4 or mainnet shipped operator key. Sign a head offline:

```bash
# Use the offline secret that matches MAINNET_DOCUMENT_KEY. A new random key
# will not verify against the shipped pubkey. The signed head is optional
# curation; free discovery does not need it.
ob-node sign-seed \
  --key /path/to/offline/mainnet-seed-document.key \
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

## Testnet4 introduction

`intro-a` and `intro-b` keep their existing `/data` volumes. The compiled addresses are the `ob-orders` keys under `/data/testnet4/tor/state/keystore/hss/ob-orders/`. `intro.sh` starts:

```text
ob-node serve 8787 --remote --onion --network testnet4 --discovery-replica \
  --web-dir /usr/share/openbazaar/web --data-dir /data --vault file \
  --proxy socks5h://127.0.0.1:9050 --external-tor /data/tor-c
```

`--vault file` opens the existing `vault.key`. These introductions have no `OB_VAULT_PASSPHRASE`. Monero and Lightning stay off here.

`--onion` republishes that saved key through C tor onto the sale gate. The gate answers directory and discovery traffic and does not open the wallet or pairing. A missing key is not replaced with a new address. `--network testnet4` is pinned in the entrypoint.

```text
RAILWAY_DOCKERFILE_PATH=packaging/railway/intro.Dockerfile
```

## Vendor / home node

Root `/Dockerfile` with `packaging/railway/vendor.sh`. CMD defaults to mainnet `--remote --tor`; the entrypoint swaps embedded Tor for the C tor sidecar.
