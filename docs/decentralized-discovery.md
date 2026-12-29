# Decentralized Catalog Replication Network

Status: **Phases 1–4 implemented** (free discovery + market merge; incremental INV/GET replication, journal cursors, immediate publish push; reusable Tor transport, warm replica mesh, bounded PEX; PoW publishing leases, quotas, curation overlay, ranking hooks).

This document is the technical specification for permissionless store and listing discovery in `openbazaar-rs`. Paths, structs, and behaviors are grounded in the current `main` tree unless marked as Phase 3+.

## Problem

A fresh node cannot see a new unpaid store or its listings without:

1. manually following the store (by key via `POST /follow` or by URL via `POST /follows`), or
2. the store paying a directory fee so an introduction + `OBAX` admission snapshot names it.

Directory fees and curated multi-directory support ([`docs/directories.md`](directories.md), design for PR #228) remain valuable as an optional curation layer. They must not be the only gate to discoverability.

A store is discoverable from its signed store record, catalog index, and listings, plus a renewable publishing lease. The signed directory head `document.obsd` and the directory fee are optional curation. They are not required for a fresh node to find the store, including a store that takes only Monero. The live mainnet introduction keeps `/data/mainnet/discovery/` and has no `document.obsd`, which matches that default path.

The compiled Testnet4 introductions are Railway services `intro-a` and `intro-b`. Those addresses are the nodes' Arti `ob-orders` identities, still stored under `/data/testnet4/tor/state/keystore/hss/ob-orders/`. The live processes publish `ob-home`, `ob-sale`, and `ob-ln` through C tor and do not publish `ob-orders`, so clients that dial the compiled addresses cannot reach them. The live `ob-sale` onions are a different pair of addresses. A rebuild with `--onion --external-tor --remote --network testnet4` republishes the existing `ob-orders` key on the sale gate. That gate answers directory and discovery frames and the public store routes, and it leaves the wallet and pairing closed. `packaging/railway/intro.sh` pins `--network testnet4` so an upgrade does not follow the mainnet default. Until those services are redeployed onto that build, a fresh Testnet4 install cannot rely on the compiled onions. The node keeps serving when an introduction does not answer, and it logs that outage once per introduction on each publish pass.

## Goals

- Nodes discover each other’s **verified store records and listing metadata** automatically and permissionlessly.
- Discovery is a property of a **catalog replication protocol**, not of directory admission.
- Optional curated directories (PR #228 design) stay a separate curation layer on top.
- Reputation / bonds remain trust and ranking only — never a discovery gate.
- Follow graphs stay private (sealed in `replicas.obv`; never gossiped).
- Metadata first; images and heavy assets stay lazy.
- No libp2p; reuse `crates/tormail` directory framing and existing `OBCX`.

## Non-goals

- Replacing or removing the directory / fee / `OBAX` path.
- Global server-side search (search stays on-device over held headers: `apps/mobile/src/search.ts`).
- Gossiping follow lists or `replicas.obv` contents.
- Eager full-store HTTP replication (including `/public/media/*`) for every discovered store.

## Core separation (three concerns)

| Concern | What it answers | Current code |
|---|---|---|
| **Discovery** | Which stores exist, and which listing hashes belong to their current catalog? | Phases 1–3: `discovery.rs` + INV/GET_* + journal/push/mesh; Phase 4: PoW leases + quotas in `discovery_quota.rs` |
| **Curation / directories** | Which operator-backed lists does the user trust for ranking / “listed by”? | `directory.rs`, `admission.rs`, `seeds.rs`, OBAX; optional overlay in `discovery_curation.rs` (+ multi-dir design in `docs/directories.md`) |
| **Reputation / bonds** | How should the UI rank or warn? | `discovery_rank.rs` + `reputation.rs` — ranking only |

These must not share a single gate. In particular, `Replica::show_store` (`crates/node/src/directory.rs`) feeds `Node::admitted_replica_urls`, which drives `replicas::replicate_once` → `GET /public/store` + `GET /public/media/{hash}`. **Free discovery must not widen `show_store`.**

## Existing building blocks (main)

### Signed catalog index (`OBCX`)

Implemented in `crates/protocol/src/catalog_index.rs`:

```text
CatalogIndex {
  store_id, sequence, signed_on, record_digest,
  listings: Vec<[u8; 32]>,  // sorted content hashes
  signature
}
```

Freshness is the store-signed **sequence**, not wall-clock time. A newer index for the same store retracts listings it no longer names (`Replica::keep_catalog_index` → `retract_absent`).

Tag: `ob/catalog-index/v1`. Cap: `MAX_INDEX_ENTRIES` (4096).

### Admission snapshot (`OBAX`)

Same module: directory-signer snapshot of admitted store ids bound to a head sequence. Used for curated “listed” discovery only.

### Directory replica

`crates/node/src/directory.rs` — on-disk under `data/directory/`:

- `stores/`, `listings/`, `admissions/`, `indexes/`, `outbox/`
- `followed`, `opened`, heads via `directory_head::Heads`
- Visibility: `show_store` = followed **or** live admission **or** current OBAX name
- Pull order (`pull_into`): head → admissions → OBAX → wanted stores → catalog indexes → wanted listings

### Private follows + admitted HTTP depth

`crates/node/src/replicas.rs` — sealed `replicas.obv`:

- `follows`: explicit URL follows
- `admitted`: directory-shown stores scheduled for full HTTP replication
- `replicate_once` fetches store JSON and missing images

### Free publish path (already partially present)

Sellers already queue store + listings + `OBCX` via `Node::queue_catalog_index` / `queue_outbox` without paying a fee. `Node::flush_outbox` submits them to introductions (`SUBMIT_STORE`, `SUBMIT_LISTING`, `SUBMIT_CATALOG_INDEX`). Introductions accept verified bytes into `Replica` regardless of fee.

**Gap on main before Phase 1:** peers only *want* stores that are admitted, followed, or OBAX-named (`wanted_stores` / `listing_ids`). An unpaid store sat on introductions but a fresh buyer’s market never saw it (`show_store` stayed false; catalog `apply` skipped it).

### Transport

`crates/tormail` `OBQR` / `OBSB` framing on the order onion port. Existing query kinds: seed, store, listings, inbox, admissions, head, catalog index, admission index. Phase 1 adds discovery INV. Phase 2 adds selective GET and journal catch-up (below). Phase 3 adds bounded peer exchange (`QUERY_PEX`).

---

## Architecture overview

```text
                    ┌─────────────────────────────┐
                    │  Optional curated dirs      │
                    │  (fee + OBAX, PR #228)      │
                    └──────────────┬──────────────┘
                                   │ curation only
┌──────────────┐   INV/GET_*    ┌──▼──────────────────┐   metadata    ┌─────────────┐
│ Seller node  │───────────────▶│ Catalog replication │──────────────▶│ Local market│
│ OBCX + store │  (Phase 1:     │ Discovery collection│               │ + on-device  │
│ + listings   │   intros;      │ (not replicas.obv)  │               │   search    │
└──────────────┘  Phase 2:      └─────────────────────┘               └─────────────┘
                  incremental;
                  Phase 3: warm mesh)
```

---

## Protocol messages

### Phase 1: `QUERY_DISCOVERY_INV` (kind `9`)

Compact inventory answered by any node that holds verified store records (introductions today; warm replicas later).

```text
INV body = entry*
entry    = store_id [32] | catalog_sequence u64 LE | catalog_index_hash [32]
```

- `catalog_sequence` / `catalog_index_hash` come from the highest verified `CatalogIndex` held for that store.
- If the store record is held but no index yet: `sequence = 0`, `hash = 32 zero bytes`.
- `catalog_index_hash` is SHA-256 of the encoded signed `OBCX` bytes (`CatalogIndex::encode`).
- Cap reply size with `tormail::MAX_QUERY_LEN` (truncate by whole entries).
- Phase 2: request `id` is an exclusive lower-bound cursor on `store_id` (zeros = start) for bounded pagination.

Wire constant: `tormail::QUERY_DISCOVERY_INV` in `crates/tormail/src/transport.rs`.

Phase 1 reused existing `QUERY_STORE`, `QUERY_CATALOG_INDEX`, and `QUERY_LISTINGS` for follow-up fetches. Phase 2 adds dedicated selective kinds; full listing blobs remain a fallback for older peers.

### Phase 2: incremental replication (implemented)

Wire constants in `crates/tormail/src/transport.rs`:

| Kind | Constant | Request | Reply |
|---|---|---|---|
| 9 | `QUERY_DISCOVERY_INV` | `id` = exclusive store_id cursor (zeros = start) | bounded INV page |
| 10 | `QUERY_GET_INDEX` | `id` = store_id; body = optional min sequence `u64` LE | signed `OBCX` if held ≥ sequence |
| 11 | `QUERY_GET_RECORDS` | body = `hash[32]*` | tagged length-prefixed records (listing / store / index) |
| 12 | `QUERY_JOURNAL_SINCE` | body = opaque cursor (empty = start) | changes since cursor, or expired → INV snapshot fallback |

Kinds 10–12 carry an OBQR request body (`u32` length + bytes) after the 32-byte id. Signatures are verified on every received record; newer matching `OBCX` sequences retract absent listings.

Local modules:

- `crates/node/src/discovery_journal.rs` — append-only change journal + opaque cursors (`OBCJ`) with bounded retention and expired-cursor snapshot fallback
- `crates/node/src/discovery_push.rs` — persisted immediate-publish retry queue (store + `OBCX` + changed listings) to ~3 introduction/replica peers without waiting on the 60s directory loop

### Phase 3: warm replica mesh (implemented)

Any node may opt in as a persistent replica with `--discovery-replica` (no operator gate):

- Reuse one Arti client (or configured external Tor SOCKS5) across discovery dials via `discovery_transport.rs`.
- Maintain ~4–8 warm peers (`--discovery-warm`, default 6) with backoff / health in `discovery_peers.rs`.
- Exchange INV / journal catch-up among mesh peers (Phase 2 messages) from `discovery_mesh.rs`.
- Bounded peer exchange (`QUERY_PEX` = 13) and independent `--bootstrap-replica` seeds (persisted peer table; eclipse-resistant ingest).
- Sellers push to up to 3 healthy peers from the peer table (fallback: capped introduction hosts).
- Inbound discovery answers share the onion listener but are capped (`ONION_DISCOVERY_BUDGET`) so they cannot starve letters/shop traffic.

Follow lists remain local and sealed; mesh messages never carry follow edges.

### Phase 4: abuse resistance and curation overlay (implemented)

Permissionless INV replication needs a Sybil cost that is **not** a directory fee and **not** per-record Hashcash. Each store mints a renewable **publishing lease** (`OBPW` in `crates/protocol/src/pow_lease.rs`): BIP-340 identity + epoch + proof-of-work + signature. Wire submit kind: `tormail::SUBMIT_POW_LEASE` (7). Selective fetch returns leases as `RECORD_LEASE` (4) when the requested hash equals the store id.

Local policy (`discovery_quota::AbusePolicy`, configured via `LocalConfig::discovery_abuse`; production in `ob-node serve`):

- `require_pow` — refuse new discovered stores without a live lease (permissive default for tests / headless tools).
- Per-store update budgets, listing caps, byte quotas, global byte budget.
- Deterministic eviction: expired / weak leases first (`pick_eviction_victim`).

`discovery_curation::CurationOverlay` is an **opt-in** multi-directory badge layer: subscribed directory keys annotate “listed by” labels via `discovery_rank` boosts. It never hides free-discovered stores. When the shipped document key (`DOCUMENT_KEY`) is subscribed, `refresh_market` mirrors `show_store` admissions into the overlay.

Sellers with `require_pow` queue `ensure_own_publishing_lease` before `flush_outbox` submits store bytes.

---

## Phase 1 — Free Discovery

### Module: `crates/node/src/discovery.rs`

Independent collection, on disk under `data/discovery/`:

```text
Discovery {
  stores: BTreeMap<store_id, DiscoveredStore>
}

DiscoveredStore {
  store: Store,                    // verified
  index: Option<CatalogIndex>,     // highest sequence
  listings: BTreeMap<hash, Listing>,
  lease: Option<PublishingLease>   // Phase 4: on-disk under leases/
}
```

Invariants:

- Every kept store / listing / index verifies under the store key.
- Listings absent from a matching-digest `OBCX` are dropped (same retraction rule as the directory replica).
- **Never** writes `replicas.obv`, `followed`, or admissions.
- Bound: `AbusePolicy::max_stores` (2048 production) with PoW-aware eviction when exceeded.

### Pull path

`Node::pull_directory`:

1. Existing `seed_replica` pull (`pull_into`) unchanged for admissions / follows / OBAX.
2. **`pull_discovery`**: ask each source for `QUERY_DISCOVERY_INV`; for each entry newer than the local discovery copy (by sequence, or missing store), fetch store → catalog index → listings into `Discovery`.
3. `refresh_market()`.

Introductions answer INV from **all verified stores they hold** (paid or not), so unpaid `SUBMIT_STORE` / `SUBMIT_CATALOG_INDEX` / `SUBMIT_LISTING` traffic becomes discoverable.

When an introduction accepts store / listing / catalog index locally (`directory_submit`), it also upserts into its own `Discovery` so its market can show free catalogs without waiting for a self-pull.

### Market merge

`Node::refresh_market`:

1. `replica.apply(...)` — admitted / followed / OBAX via `show_store` (unchanged).
2. `discovery.apply(&mut catalog)` — insert verified discovered stores + index-allowed listings **without** marking them followed or admitted.
3. HTTP admitted / followed overlays from `replicas.rs` (unchanged) — full-depth copies still win when present.

Discovered entries that the directory already shows are skipped or overwritten by the higher-trust path; discovery fills the free gap only.

### Publishing decoupling

- `flush_outbox` ensures the free catalog is queued (`queue_catalog_index` / store outbox) **before** optional `publish_admission`.
- Admission fee payment remains optional curation for OBAX listing; it is not required to submit store + `OBCX` + listings to introductions.
- A seller without a live fee still publishes freely when introductions are enabled.

### Listing reconciliation fix

Previously `pull_wanted_listings` skipped a store once `holds_listing` found **any** listing for that store id, leaving partial catalogs stuck.

Phase 1: if a catalog index is held for the store, pull again when any index hash is missing locally; only skip when every named hash is present (or when there is no index and at least one listing is held — legacy). Same reconciliation applies inside discovery pulls.

### Explicit non-changes

- `show_store` semantics unchanged.
- `admitted_replica_urls` unchanged → discovered stores do **not** enter `replicas.admitted` → no eager image downloads.
- `replicas.obv` follow lists unchanged and not exposed on the wire.

---

## Privacy and spam threat model

| Threat | Mitigation |
|---|---|
| Introduction / replica forges a listing | Signatures; verify before keep |
| Omission / stale catalog | `OBCX` sequence + multi-source INV; Phase 2 multi-replica |
| Eclipse via hostile introductions | Rotate among head introductions; pasted follow URL bypasses directory |
| Follow-graph leakage | Follows sealed in `replicas.obv`; never in INV/gossip |
| Interest leakage on image fetch | Images lazy; metadata-only discovery |
| Spam flood of fake stores (Phase 1) | Verify-only accept; `MAX_DISCOVERED_STORES`; directories fee still prices curated lists |
| Spam at scale (Phase 4) | Renewable per-store PoW publishing leases, update budgets, byte quotas, bounded retention; optional verified bonds for **ranking only** |

---

## Interaction with directories / PR #228

- Multi-directory design (`docs/directories.md`): each directory is optional curation; union in the shop; per-directory fees.
- Free discovery is orthogonal: a store listed by zero directories can still appear via INV replication.
- UI may label “listed by: …” for curated hits and show free-discovered stores without that badge.
- Removing a directory must not remove free-discovered copies of the same store.

---

## Performance targets

| Metric | Target |
|---|---|
| INV entry size | 72 bytes |
| INV reply | ≤ `MAX_QUERY_LEN`; prefer ≪ 64 KiB typical |
| Phase 1 discovery pull cadence | Same ~60 s introduction pass |
| Warm mesh (Phase 2–3) | 4–8 peers; push to ~3 on publish |
| On-device search | Unchanged; scales with held headers (see paper §discovery) |
| Image traffic for free-discovered stores | Zero until user opens / follows / admitted path |

---

## Phased rollout

| Phase | Deliverable |
|---|---|
| **1 — Free discovery** | Spec; `discovery` module; INV query; market merge; publish decoupling; listing reconciliation; tests |
| **2 — Incremental replication** (this PR) | Paginated INV; `GET_INDEX` / `GET_RECORDS`; journal + opaque cursors; immediate publish push + retry queue; tests |
| **3 — Warm replica mesh** (this PR) | Persistent warm Arti/SOCKS transport; peer set / PEX; mesh INV + cursor catch-up; push to ~3 peers |
| **4 — Abuse resistance** (implemented) | `pow_lease`, `discovery_quota`, PoW submit + `RECORD_LEASE`; curation overlay + ranking hooks; tests in `discovery_phase4_tests.rs` |

---

## Test plan (Phase 4)

1. `cargo test -p openbazaar-protocol --lib pow_lease` — mint/verify/renew, leading-zero PoW, cross-store binding.
2. `cargo test -p ob-node --lib discovery_ -- --test-threads=8` — Phase 1–4 regressions including lease submit, quotas, eviction, curation overlay.
3. `cargo test -p tormail --lib` — `SUBMIT_POW_LEASE` constant and discovery framing.

---

## Test plan (Phase 3)

1. `cargo test -p ob-node --lib discovery_phase3` — independent replica mesh without seed intros (Seller→A→B→Buyer), eclipse-bounded PEX, peer persistence, reusable Arti/SOCKS transport, push-target cap, Phase 1–2 privacy intact.
2. `cargo test -p tormail --lib` — framing for kinds 9–13 (`QUERY_PEX`) and discovery-kind helpers.
3. `cargo test -p ob-node --lib discovery_phase2` — Phase 2 regressions.

## Test plan (Phase 2)

1. `cargo test -p ob-node --lib discovery_phase2` — selective `GET_RECORDS`, INV pagination, incremental add/edit/remove via discovery pull, journal catch-up + expired cursor, push queue persistence, privacy preserved (no follows / admitted / eager images).
2. `cargo test -p tormail --lib` — transport framing for kinds 9–12 and `ask_directory_with_body`.

## Test plan (Phase 1)

1. Fresh buyer pulls an introduction holding an unpaid seller’s store + `OBCX` + listings → catalog shows them; `replicas.obv` follows empty; no admission required.
2. `show_store` still false for that id without follow/live fee/OBAX; `admitted_replica_urls` does not include it; media map unchanged (no image fetch).
3. Partial listing set + newer `OBCX` naming a missing hash → reconciliation pulls the missing listing.
4. Existing directory / admission / follow tests continue to pass.

## Test plan (Phase 2)

1. Listing add / edit / remove propagates via INV + selective fetch without downloading an entire unrelated store.
2. `GET_RECORDS` returns only requested hashes (not full listing blobs).
3. Opaque journal cursors catch up after disconnect; expired cursors force bounded INV snapshot fallback.
4. Immediate publish push journals + enqueues without waiting on the directory loop; transient failures retry from the persisted queue.
5. Private follows (`replicas.obv`) and lazy image fetch (`admitted_replica_urls` / media) stay untouched.

## File map

| Path | Role |
|---|---|
| `docs/decentralized-discovery.md` | This spec |
| `crates/tormail/src/transport.rs` | `QUERY_DISCOVERY_INV`, `QUERY_GET_INDEX`, `QUERY_GET_RECORDS`, `QUERY_JOURNAL_SINCE`, `QUERY_PEX` |
| `crates/node/src/discovery.rs` | Discovered-store collection; INV / record codecs |
| `crates/node/src/discovery_journal.rs` | Change journal + opaque cursors |
| `crates/node/src/discovery_push.rs` | Immediate publish retry queue |
| `crates/node/src/discovery_transport.rs` | Reusable Arti / SOCKS5 directory dialer |
| `crates/node/src/discovery_peers.rs` | Bounded peer table, PEX codec, eclipse bounds |
| `crates/node/src/discovery_mesh.rs` | Warm mesh worker + bootstrap seeding |
| `crates/protocol/src/pow_lease.rs` | `OBPW` publishing lease mint/verify |
| `crates/node/src/discovery_quota.rs` | Abuse policy, quotas, eviction order |
| `crates/node/src/discovery_curation.rs` | Opt-in directory curation overlay |
| `crates/node/src/discovery_rank.rs` | Local ranking boosts (never visibility) |
| `crates/node/src/discovery_phase4_tests.rs` | Phase 4 integration tests |
| `crates/node/src/directory.rs` | INV/GET answers; selective pull; submit → discovery; push hooks |
| `crates/tormail/src/transport.rs` | `SUBMIT_POW_LEASE` |
| `crates/node/src/admission.rs` | Fee path remains optional curation |
| `crates/node/src/replicas.rs` | Untouched privacy boundary for follows |
| `crates/protocol/src/catalog_index.rs` | `OBCX` / `OBAX` (unchanged format) |
| `apps/mobile/src/search.ts` | Consumes richer local catalog; no API change |
