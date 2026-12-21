#!/bin/sh
# StartOS entrypoint for the OpenBazaar home node (see README.md).
#
# Reads /data/start9/config.yaml (written by the setConfig procedure), keeps
# the vault passphrase in /data/start9/vault-passphrase, writes
# /data/start9/stats.yaml for the Properties page, and runs ob-node as the
# openbazaar user with the same flags as packaging/systemd/ob-node.service.
set -eu

STATE=/data/start9
CONFIG=$STATE/config.yaml
PASSFILE=$STATE/vault-passphrase

# A string value from the config, or "" when it or the file is missing.
config() {
  yq e ".[\"$1\"] // \"\"" "$CONFIG" 2>/dev/null || true
}

install -d -m 700 -o root -g root "$STATE"
chown openbazaar:openbazaar /data
chmod 700 /data
# start9/ stays root's: it holds the passphrase, and ob-node never reads it.
find /data -path "$STATE" -prune -o ! -user openbazaar -exec chown -h openbazaar:openbazaar {} +

# The vault is sealed with the passphrase of its first start. Changing it
# later would lock the node out of its own keys, so the saved one wins.
configured=$(config vault-passphrase)
if [ -s "$PASSFILE" ]; then
  if [ -n "$configured" ] && [ "$configured" != "$(cat "$PASSFILE")" ]; then
    echo "openbazaar: the vault passphrase in Config is not the one this vault was sealed with; keeping the original (see Properties)." >&2
  fi
else
  (
    umask 077
    if [ -n "$configured" ]; then
      printf '%s' "$configured" >"$PASSFILE.tmp"
    else
      head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' >"$PASSFILE.tmp"
    fi
    mv "$PASSFILE.tmp" "$PASSFILE"
  )
fi
OB_VAULT_PASSPHRASE=$(cat "$PASSFILE")
export OB_VAULT_PASSPHRASE

TOR_ADDRESS=$(config tor-address)
LAN_ADDRESS=$(config lan-address)
# YAML double-quoted scalar.
quote() {
  printf '"%s"' "$(printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g')"
}
(
  umask 077
  cat >"$STATE/stats.yaml.tmp" <<EOF
version: 2
data:
  Setup page (LAN):
    type: string
    value: $(quote "http://$LAN_ADDRESS")
    description: Open on a computer or phone on your home network while no device is paired. Shows a QR code and eight words to pair the OpenBazaar app, and Approve/Reject buttons.
    copyable: true
    qr: false
    masked: false
  Setup page (Tor):
    type: string
    value: $(quote "http://$TOR_ADDRESS")
    description: The same setup page in Tor Browser, from anywhere.
    copyable: true
    qr: false
    masked: false
  How to pair:
    type: string
    value: In the OpenBazaar app choose Connect to my home node, then scan the QR code or type the eight words from the setup page. Approve only if the four emoji match on both screens. After the first device, pair more from the app (Settings, Home node, Pair a new device).
    copyable: false
    qr: false
    masked: false
  Vault passphrase:
    type: string
    value: $(quote "$OB_VAULT_PASSPHRASE")
    description: Seals the node's keys, orders, and paired devices on disk. It is in StartOS backups. It is not the wallet passphrase or the 12-word backup phrase.
    copyable: true
    qr: false
    masked: true
EOF
  mv "$STATE/stats.yaml.tmp" "$STATE/stats.yaml"
)

# --lan opens 8790 for the Setup page interface. Devices reach the node over
# its own onion service (--remote, Tor inside the node with --tor), so nothing
# else is exposed. Flags match packaging/systemd/ob-node.service.
exec setpriv --reuid openbazaar --regid openbazaar --init-groups \
  ob-node serve 8787 --remote --lan \
  --web-dir /usr/share/openbazaar/web --data-dir /data --vault passphrase \
  --tor --xmr-daemon default --lightning
