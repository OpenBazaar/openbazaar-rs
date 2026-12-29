# Fuzzing

Opt-in `cargo-fuzz` targets for the binary record decoders in `crates/protocol`
and `crates/escrow`. The `fuzz/` crate is listed in `exclude` in the root
`Cargo.toml`, so it does not affect `cargo test` or the stable toolchain build.

## Prerequisites

`cargo-fuzz` requires a nightly Rust toolchain:

```bash
rustup toolchain install nightly
cargo install cargo-fuzz
```

## Targets

- `protocol_decoders` — exercises `Store::decode`, `Listing::decode`,
  `OrderEnvelope::decode`, `DisputeEnvelope::decode`, `LabelSet::decode` /
  `decode_all`, `CatalogIndex::decode`, `AdmissionIndex::decode`,
  `Admission::decode`, `SeedDocument::decode`, `PublishingLease::decode`,
  `Bid::decode`, and `Signed::<T>::decode` (+ `verify`) for all `Terms` types.
- `escrow_decoders` — exercises `read_profile`, `ModeratorRecord::from_bytes`,
  `EscrowTerms::decode`, `SignedTerms::decode`, `BuyerOpen::from_bytes`,
  `VendorReply::from_bytes`, `BuyerSignatures::from_bytes`,
  `ReleaseSignature::from_bytes`, `SignedRefund::from_bytes`,
  `SignedClaim::from_bytes`, and `ModeratorRuling::from_bytes`.

## Running

From the repository root:

```bash
cargo +nightly fuzz run protocol_decoders -- -max_total_time=60
cargo +nightly fuzz run escrow_decoders -- -max_total_time=60
```

If you find a security-relevant crash or unbounded allocation, report it
privately following [`SECURITY.md`](../SECURITY.md).
