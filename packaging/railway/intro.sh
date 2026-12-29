#!/bin/sh
# Start C tor and a Testnet4 introduction node.
# The compiled introduction addresses are the existing ob-orders identities.
# --onion republishes that key through C tor. --network testnet4 is pinned so
# an upgrade cannot follow the mainnet default.
set -eu

if [ "$(id -u)" = 0 ]; then
  install -d -m 700 -o openbazaar -g openbazaar /data /data/tor-c
  chown -R openbazaar:openbazaar /data
  exec setpriv --reuid openbazaar --regid openbazaar --init-groups "$0" "$@"
fi

TOR_DATA=/data/tor-c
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

tor -f "$TOR_DATA/torrc" --quiet &

waited=0
while [ "$waited" -lt 60 ]; do
  if [ -f "$TOR_DATA/control_auth_cookie" ]; then
    break
  fi
  sleep 1
  waited=$((waited + 1))
done
if [ ! -f "$TOR_DATA/control_auth_cookie" ]; then
  echo "intro: timed out waiting for the tor control cookie" >&2
  exit 1
fi

exec ob-node serve 8787 --remote --onion --network testnet4 \
  --discovery-replica \
  --web-dir /usr/share/openbazaar/web \
  --data-dir /data --vault passphrase \
  --xmr-daemon default --lightning \
  --proxy socks5h://127.0.0.1:9050 \
  --external-tor "$TOR_DATA"
