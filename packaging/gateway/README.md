# Deploying shop.openbazaar.org

See [`crates/gateway/README.md`](../../crates/gateway/README.md) for the full gateway docs.

Quick start:

```bash
docker build -t ob-gateway -f crates/gateway/Dockerfile .
docker run -d --name ob-gateway -p 8080:8080 \
  -e OB_NODE_URL=http://ob-node:8787 \
  -e OB_GATEWAY_ORIGIN=https://shop.openbazaar.org \
  ob-gateway
```

Terminate TLS in front of port 8080 and point `shop.openbazaar.org` at the proxy.
