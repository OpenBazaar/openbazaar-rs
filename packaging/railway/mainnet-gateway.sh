#!/bin/sh
# Start C tor + mainnet ob-node (seed/replica) + clearnet ob-gateway in one
# Railway container. See packaging/railway/mainnet-gateway.Dockerfile.
set -eu

if [ "$(id -u)" = 0 ]; then
  # Railway volumes mount as root. Hand /data to the node user and re-exec.
  install -d -m 700 -o openbazaar -g openbazaar /data /data/tor-c
  chown -R openbazaar:openbazaar /data
  exec setpriv --reuid openbazaar --regid openbazaar --init-groups "$0" "$@"
fi

NODE_PORT="${OB_NODE_PORT:-8787}"
GATEWAY_PORT="${PORT:-8080}"
NODE_URL="http://127.0.0.1:${NODE_PORT}"
TOR_DATA=/data/tor-c
NODE_PID=""
GATEWAY_PID=""
TOR_PID=""
TAIL_PID=""

log() {
  printf '%s\n' "mainnet-gateway: $*" >&2
}

cleanup() {
  code=$?
  trap - INT TERM EXIT
  if [ -n "$TAIL_PID" ] && kill -0 "$TAIL_PID" 2>/dev/null; then
    kill "$TAIL_PID" 2>/dev/null || true
  fi
  if [ -n "$GATEWAY_PID" ] && kill -0 "$GATEWAY_PID" 2>/dev/null; then
    kill "$GATEWAY_PID" 2>/dev/null || true
  fi
  if [ -n "$NODE_PID" ] && kill -0 "$NODE_PID" 2>/dev/null; then
    kill "$NODE_PID" 2>/dev/null || true
  fi
  if [ -n "$TOR_PID" ] && kill -0 "$TOR_PID" 2>/dev/null; then
    kill "$TOR_PID" 2>/dev/null || true
  fi
  wait 2>/dev/null || true
  exit "$code"
}

trap cleanup INT TERM EXIT

# ── C tor sidecar ────────────────────────────────────────────────────
install -d -m 700 "$TOR_DATA"
cat > "$TOR_DATA/torrc" <<EOF
SocksPort 127.0.0.1:9050 IsolateSOCKSAuth
ControlPort 127.0.0.1:9051
CookieAuthentication 1
DataDirectory $TOR_DATA
SafeLogging 1
Log err stderr
ClientOnly 1
EOF

log "starting C tor"
tor -f "$TOR_DATA/torrc" --quiet &
TOR_PID=$!

waited=0
while [ "$waited" -lt 60 ]; do
  if [ -f "$TOR_DATA/control_auth_cookie" ]; then
    break
  fi
  if ! kill -0 "$TOR_PID" 2>/dev/null; then
    log "tor exited before the control cookie appeared"
    exit 1
  fi
  sleep 1
  waited=$((waited + 1))
done
if [ ! -f "$TOR_DATA/control_auth_cookie" ]; then
  log "timed out waiting for tor control cookie"
  exit 1
fi
log "tor control port ready"

# ── origin for OG / absolute links ───────────────────────────────────
if [ -z "${OB_GATEWAY_ORIGIN:-}" ]; then
  if [ -n "${RAILWAY_PUBLIC_DOMAIN:-}" ]; then
    OB_GATEWAY_ORIGIN="https://${RAILWAY_PUBLIC_DOMAIN}"
  else
    OB_GATEWAY_ORIGIN="https://shop.openbazaar.org"
  fi
fi
export OB_GATEWAY_ORIGIN

# ── ob-node (mainnet seed / discovery replica) ───────────────────────
# Clearnet shop is ob-gateway on $PORT. The node stays on loopback; peers
# reach it over its Tor store onion (--remote). That same store onion is the
# shipped mainnet introduction: it serves the public catalog and answers
# directory queries (seed document, admissions, discovery). It does not
# publish the admin onion, wallet, or pairing. C tor replaces embedded --tor.
# Do not add --onion here: that publishes a second onion, and clients would
# still dial the shipped store onion.
bootstrap_args=""
if [ -n "${OB_BOOTSTRAP_REPLICA:-}" ]; then
  # Comma or whitespace separated onion hostnames (with or without .onion).
  # shellcheck disable=SC2086
  for onion in $(printf '%s' "$OB_BOOTSTRAP_REPLICA" | tr ', \t' ' '); do
    [ -n "$onion" ] || continue
    bootstrap_args="$bootstrap_args --bootstrap-replica $onion"
  done
fi

# This service is a discovery replica and a browse gateway, not a store.
# Skip the mainnet default Monero, Zcash, and Lightning servers. Coin settings
# stay on, so guest checkout can still offer every rail a store accepts. The
# seller mints the payment target. An earlier entrypoint wrote coins.json with
# those rails off; remove only that file so a later start does not keep them off.
coins_file=/data/mainnet/coins.json
if [ -f "$coins_file" ] && [ "$(tr -d '[:space:]' < "$coins_file")" = '{"bitcoin":true,"lightning":false,"monero":false,"zcash":false}' ]; then
  rm -f "$coins_file"
fi

# OB_BLOCK_STORES is a comma-separated list of store ids. ob-node and
# ob-gateway both read it: listed stores are removed and refused from peers.
if [ -n "${OB_BLOCK_STORES:-}" ]; then
  log "blocking discovery stores from OB_BLOCK_STORES"
fi

# OB_FEATURED_STORES is a comma-separated list of store ids. ob-gateway shows
# these stores in a Featured row, in this order, without overriding blocks.
if [ -n "${OB_FEATURED_STORES:-}" ]; then
  log "featuring gateway stores from OB_FEATURED_STORES"
fi

# Optional payment rails (same env names as vendor / mainnet-merch).
rail_args=""
if [ -n "${OB_XMR_DAEMON:-}" ]; then
  rail_args="$rail_args --xmr-daemon $OB_XMR_DAEMON"
fi
if [ -n "${OB_ZEC_INDEXER:-}" ]; then
  rail_args="$rail_args --zec-indexer $OB_ZEC_INDEXER"
fi
case "${OB_LIGHTNING:-}" in
  1|true|TRUE|yes|YES|on|ON) rail_args="$rail_args --lightning" ;;
esac
if [ -n "${OB_LSP:-}" ]; then
  rail_args="$rail_args --lsp $OB_LSP"
fi
if [ -n "${OB_LSP_TOKEN:-}" ]; then
  rail_args="$rail_args --lsp-token $OB_LSP_TOKEN"
fi
case "${OB_NO_LSP:-}" in
  1|true|TRUE|yes|YES|on|ON) rail_args="$rail_args --no-lsp" ;;
esac

NODE_LOG=/data/ob-node.stderr.log
: > "$NODE_LOG"

log "starting ob-node on 127.0.0.1:${NODE_PORT} (mainnet, discovery-replica)"
# shellcheck disable=SC2086
ob-node serve "$NODE_PORT" \
  --remote \
  --network mainnet \
  --data-dir /data \
  --vault passphrase \
  --discovery-replica \
  --proxy socks5h://127.0.0.1:9050 \
  --no-mainnet-rail-defaults \
  --external-tor "$TOR_DATA" \
  $bootstrap_args \
  $rail_args \
  "$@" 2>>"$NODE_LOG" &
NODE_PID=$!
# Mirror node logs to Railway stdout/stderr so operators see onion lines.
tail -F "$NODE_LOG" &
TAIL_PID=$!

wait_http() {
  url=$1
  host_header=$2
  label=$3
  max=${4:-120}
  waited=0
  while [ "$waited" -lt "$max" ]; do
    if ! kill -0 "$NODE_PID" 2>/dev/null; then
      log "ob-node exited while waiting for ${label}"
      exit 1
    fi
    if [ -n "$host_header" ]; then
      if curl -fsS -m 3 -H "Host: ${host_header}" "$url" >/dev/null 2>&1; then
        return 0
      fi
    else
      if curl -fsS -m 3 "$url" >/dev/null 2>&1; then
        return 0
      fi
    fi
    sleep 1
    waited=$((waited + 1))
  done
  log "timed out waiting for ${label} (${url})"
  return 1
}

# Node refuses non-loopback Host headers with 421; force Host: 127.0.0.1.
wait_http "${NODE_URL}/public/catalog" "127.0.0.1" "ob-node /public/catalog" 180
log "ob-node is answering ${NODE_URL}/public/catalog"

# Surface the live store onion. This hostname is MAINNET_INTRODUCTIONS.
# --remote prints: "ob-node: store at http://….onion/ (C tor; …)"
# A redeploy keeps the store onion key in /data; it does not mint a new introduction.
onion=""
onion_file=/data/mainnet/onion.address
waited=0
while [ "$waited" -lt 180 ]; do
  if ! kill -0 "$NODE_PID" 2>/dev/null; then
    log "ob-node exited before its store onion was published"
    exit 1
  fi
  if [ -f "$onion_file" ]; then
    onion=$(tr -d '[:space:]' < "$onion_file")
  fi
  if [ -z "$onion" ] && [ -f "$NODE_LOG" ]; then
    onion=$(sed -n 's/.*store at http:\/\/\([a-z2-7]\{56\}\.onion\)\/.*/\1/p' "$NODE_LOG" | tail -n 1)
  fi
  if [ -n "$onion" ]; then
    log "============================================================"
    log "MAINNET STORE ONION: ${onion}"
    log "This is the shipped introduction. Directory queries use this onion."
    log "Keep crates/node/src/seeds.rs MAINNET_INTRODUCTIONS on this hostname."
    log "============================================================"
    break
  fi
  sleep 1
  waited=$((waited + 1))
done
if [ -z "$onion" ]; then
  log "store onion not seen yet; watch Railway logs for 'ob-node: store at http://….onion/'"
fi

# Stop mirroring once gateway is up (node keeps writing the file; cleanup kills tail).
# Keep TAIL_PID so onion republish lines still stream.

# ── ob-gateway (clearnet marketplace on Railway HTTPS) ───────────────
export OB_NODE_URL="$NODE_URL"
export OB_GATEWAY_LISTEN="0.0.0.0:${GATEWAY_PORT}"
export OB_GATEWAY_NETWORK="${OB_GATEWAY_NETWORK:-mainnet}"
export OB_GATEWAY_REFRESH_SECS="${OB_GATEWAY_REFRESH_SECS:-60}"
export OB_GATEWAY_MEDIA_DIR="${OB_GATEWAY_MEDIA_DIR:-/data/gateway-media}"

log "starting ob-gateway on ${OB_GATEWAY_LISTEN} (origin ${OB_GATEWAY_ORIGIN})"
ob-gateway &
GATEWAY_PID=$!

wait_http "http://127.0.0.1:${GATEWAY_PORT}/health" "" "ob-gateway /health" 60
log "ob-gateway is up — marketplace at ${OB_GATEWAY_ORIGIN}/"

# Exit non-zero when either child dies so Railway restarts the service.
while kill -0 "$NODE_PID" 2>/dev/null && kill -0 "$GATEWAY_PID" 2>/dev/null; do
  sleep 2
done

if ! kill -0 "$NODE_PID" 2>/dev/null; then
  log "ob-node exited; shutting down"
  exit 1
fi
log "ob-gateway exited; shutting down"
exit 1
