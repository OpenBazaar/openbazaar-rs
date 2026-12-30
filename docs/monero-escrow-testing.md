# Testing Monero 2-of-3 Moderated Escrow

OpenBazaar implements offline-moderator 2-of-3 FROSTLASS multisig escrow for Monero (issue #288, `crates/xmr-escrow`).

> **Mainnet gate:** Moderated escrow (Bitcoin and Monero) remains **off on mainnet** by default pending external cryptographic and protocol review. Attempting to create a Monero escrow order on mainnet returns `403` (`ESCROW_MAINNET_REFUSAL`). Testers should run on **testnet4 / Monero stagenet** (or an isolated local stagenet regtest daemon).

## Known Security Limitations

1. **No automatic timeout refund:** Monero has no Bitcoin-style relative timelock (CSV/CLTV) refund path. If **both** the seller and the moderator disappear permanently after funding, the escrowed Monero remains locked until 2 of the 3 parties return. The checkout screen and order detail view disclose this explicitly before funding.
2. **Offline moderator, online 2-of-3 signing:** The moderator does not participate in DKG or normal cooperative release, and only comes online to rule on a dispute and co-sign the winning spend.
3. **Single-ruling enforcement:** Each moderator node persists an atomic, vault-sealed ruling record (`.xmr-ruling`) per escrow ID and refuses any second ruling with `409 Conflict`, surviving restarts.
4. **FROST nonces are memory-only:** Signing nonces are never written to disk; only long-term session snapshots are persisted across restarts.
5. **Pre-audit / test-only status:** Use only stagenet or local regtest coins. Do not risk real funds.

## Prerequisites

- `ob-node` built from this branch (`cargo build -p ob-node`)
- `apps/mobile` built or running via Vite (`npm run build` or `npm run dev`)
- A Monero **stagenet** daemon RPC endpoint (public stagenet node or local `monerod --stagenet`), **or** an isolated local regtest `monerod` (recommended for fast deterministic testing):

```bash
monerod --stagenet --regtest --offline --fixed-difficulty 1 \
  --data-dir /tmp/xmr-regtest \
  --rpc-bind-ip 127.0.0.1 --rpc-bind-port 38081 \
  --p2p-bind-ip 127.0.0.1 --p2p-bind-port 38080 \
  --non-interactive --no-igd --confirm-external-bind
```

## Quick Start: Three Isolated Test Nodes

Always use isolated `--data` directories and `--no-introductions` so test nodes never contact the live discovery network.

When testing against a local regtest `monerod`, set `OB_XMR_ESCROW_FAST=1` on all three nodes to shorten the escrow funding and delivery windows (12 / 24 blocks instead of mainnet-like stagenet windows). On public stagenet, omit `OB_XMR_ESCROW_FAST`.

### 1. Start the Moderator Node

```bash
OB_XMR_ESCROW_FAST=1 ob-node --network testnet4 --no-introductions \
  --data /tmp/ob-xmr-mod \
  --bind 127.0.0.1:4101 --web-bind 127.0.0.1:4102 \
  --moderate --xmr-daemon http://127.0.0.1:38081
```

Unlock the moderator wallet and publish its profile (`PUT /moderator/profile`). The node automatically derives and publishes its FROSTLASS Monero escrow keys (`xmrEscrow: true` on `GET /public/moderator`).

### 2. Start the Seller Node

```bash
OB_XMR_ESCROW_FAST=1 ob-node --network testnet4 --no-introductions \
  --data /tmp/ob-xmr-seller \
  --bind 127.0.0.1:4111 --web-bind 127.0.0.1:4112 \
  --xmr-daemon http://127.0.0.1:38081
```

1. Unlock the wallet, create a store and listing, and enable Monero (`PUT /xmr/stores` with `{ "seller": "<store>", "accept": true }`).
2. Add and accept the moderator (`POST /moderators` with `{ "address": "<moderator-url>" }`).

### 3. Start the Buyer Node

```bash
OB_XMR_ESCROW_FAST=1 ob-node --network testnet4 --no-introductions \
  --data /tmp/ob-xmr-buyer \
  --bind 127.0.0.1:4121 --web-bind 127.0.0.1:4122 \
  --xmr-daemon http://127.0.0.1:38081
```

1. Unlock the wallet and fund the buyer's Monero stagenet wallet (on local regtest, mine blocks to the buyer's primary address from `GET /xmr/wallet` using `generateblocks`).
2. Connect to the seller store and moderator.

## Walkthrough in the App UI

### Checkout & Funding
1. Add an item from the Monero-enabled moderated store to your bag and go to **Checkout**.
2. Select **Escrow with Monero**.
3. Review the **no automatic timeout refund** disclosure and choose a moderator displaying the **Monero escrow** badge.
4. Click **Place order**. The buyer and seller nodes automatically exchange the 2-of-3 FROSTLASS DKG letters (`XmrRequest` -> `XmrOffer` -> `XmrReply` -> `XmrConfirm`) and derive the shared 2-of-3 escrow address.
5. On the order screen, click **Pay with Monero** (or scan the `monero:` QR code from an external stagenet wallet) to fund the escrow address.
6. After 10 confirmations (Monero's coinbase/spend lock), the order transitions to **Funded**.

### Path A: Cooperative Release (No Moderator Needed)
1. On the buyer's **Funded** order screen, click **Release funds to seller** (`POST /orders/:id/release`).
2. Buyer and seller exchange FROSTLASS signing rounds directly (`XmrBuyerSpendPropose` -> `XmrVendorSpendReply` -> `XmrBuyerSpendShare`).
3. The seller broadcasts the Monero release transaction, and the order transitions to **Released** with the settlement txid displayed.

### Path B: Dispute & Moderator Ruling
1. On a **Funded** order, the buyer clicks **Open dispute** (`POST /orders/:id/dispute`) or the seller disputes the sale (`POST /escrow/sales/:id/dispute`).
2. On the moderator node's **Moderator Desk**, open the **Monero escrow dispute** case and click **Review ruling for buyer** or **Review ruling for seller** (`POST /moderator/disputes/:id/rule` with `{ "favor": "buyer" | "vendor" }`).
3. The moderator writes its durable `.xmr-ruling` record, sends the signed ruling letter, and co-signs the 2-of-3 FROSTLASS spend with the winning party.
4. The winning party broadcasts the settlement transaction and the order moves to **Resolved**.

## Automated Tests

```bash
# Monero FROSTLASS escrow library + snapshot persistence tests
cargo test -p openbazaar-xmr-escrow

# Node Monero direct-pay + 3-node Monero escrow integration tests
cargo test -p ob-node --lib xmr

# Mobile UI typecheck + unit tests
cd apps/mobile && npm run typecheck && npm test
```


## Local end-to-end notes

The three-node release and dispute flows are covered by cargo test -p ob-node --lib xmr_escrow. Those tests use the in-process Monero MockChain (stagenet addresses, RingCT spends), with three ob-node HTTP servers for the buyer, seller, and moderator.

A local offline monerod --stagenet --regtest --offline started from genesis is still on the early hard-fork rules, before RingCT. The node wallet does not see spendable funds there, so that daemon can take a checkout through 2-of-3 key exchange to Awaiting funding, but it cannot complete funding, cooperative release, or a dispute ruling. Use public stagenet, or the MockChain integration tests, for the funded paths.

The seller opens a dispute with POST /escrow/sales/:id/dispute. The seller Sales page lists Monero escrow sales and offers Open dispute while the sale is funded.

Cooperative release is shown as Released to the seller. A moderator ruling for the buyer is shown as Refunded to the buyer, and a ruling for the seller is shown as Paid to the seller by moderator ruling. The settlement txid is the release txid or the dispute settlement txid.

Mainnet still refuses moderated Monero escrow (ESCROW_MAINNET_REFUSAL).
