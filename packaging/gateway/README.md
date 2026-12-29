# Deploying shop.openbazaar.org

See [`crates/gateway/README.md`](../../crates/gateway/README.md) for the full gateway docs, including browse-all marketplace homepage, **guest Buy with Bitcoin checkout**, Compose stack, and env vars (`OB_NODE_URL`, `OB_GUEST_STORE_ENDPOINTS` on the upstream node, etc.).

Quick start (gateway only):

```bash
docker build -t ob-gateway -f crates/gateway/Dockerfile .
docker run -d --name ob-gateway -p 8080:8080 \
  -e OB_NODE_URL=http://ob-node:8787 \
  -e OB_GATEWAY_ORIGIN=https://shop.openbazaar.org \
  -e OB_GATEWAY_NETWORK=mainnet \
  ob-gateway
```

Node + gateway together:

```bash
cd crates/gateway
echo 'OB_VAULT_PASSPHRASE=choose a long passphrase' > .env && chmod 600 .env
docker compose up -d --build
```

Terminate TLS in front of port 8080 and point `shop.openbazaar.org` at the proxy.

Railway: use `packaging/railway/mainnet-gateway.Dockerfile` (seed + gateway). After deploying guest checkout, set optional `OB_GUEST_STORE_ENDPOINTS` on the seed process when a vendor is reachable over private HTTP instead of (or in addition to) Tor.
