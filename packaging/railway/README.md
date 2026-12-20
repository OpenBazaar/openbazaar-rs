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
| `OB_WEB_ACCESS_KEY` | no | Not used by this image (no `--web-listen`); pairing stays Tor-only |

### After deploy: wire the official mainnet seed

Mainnet currently ships **no** directory operator key and **no** introduction onions (`document_key(Mainnet)` is `None`, `introductions(Mainnet)` is `[]` in `crates/node/src/seeds.rs`).

1. **Generate the directory signing secret** (64 hex chars = 32 bytes). There is no `ob-node` keygen subcommand:

   ```bash
   openssl rand -hex 32 > data/mainnet-seed-document.key
   chmod 600 data/mainnet-seed-document.key
   ```

2. **Derive the BIP-340 x-only public key** from that secret and add it as e.g. `MAINNET_DOCUMENT_KEY` in `crates/node/src/seeds.rs`. Point `document_key(Mainnet)` at it. Put the live Railway store onion(s) in `introductions(Mainnet)` (and optionally a `MAINNET_INTRODUCTIONS` constant).

3. **Teach `sign-seed` to accept the mainnet key.** Today `crate::head_plan::sign_head` refuses any secret whose x-only pubkey is not the testnet4 `DOCUMENT_KEY`. Extend that check (and admission-index signing) to accept `document_key(network)` / the new mainnet constant before signing mainnet heads.

4. **Sign and publish the first head** (after the binary knows the key):

   ```bash
   ob-node sign-seed \
     --key data/mainnet-seed-document.key \
     --sequence 1 \
     --introductions <railway-store>.onion \
     --out /tmp/document.obsd
   ```

   Copy `document.obsd` onto the introduction under `mainnet/directory/document.obsd` in its data dir (or submit to a running introduction). **Never** put the secret key on the Railway host.

5. Ship a release so every client dials the new mainnet introductions.

---

## Moderator (testnet4)

```text
RAILWAY_DOCKERFILE_PATH=packaging/railway/moderator.Dockerfile
```

Requires `OB_VAULT_PASSPHRASE`, volume at `/data`, and usually `OB_WEB_ACCESS_KEY` plus a public domain for browser admin (`--web-listen` on `$PORT`).

## Vendor / home node

Root `/Dockerfile` with `packaging/railway/vendor.sh`. CMD defaults to mainnet `--remote --tor`; the entrypoint swaps embedded Tor for the C tor sidecar.
