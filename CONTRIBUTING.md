# Contributing

Small, well-scoped pull requests with tests are welcome.

## Finding something to work on

- **Implementation map:** [`docs/STATUS.md`](docs/STATUS.md) tracks each mechanism against the design paper in [`docs/paper/`](docs/paper/) (`tested`, `demo`, `specified`, `future`).
- **Issue labels:** Check the [issue tracker](https://github.com/OpenBazaar/openbazaar-rs/issues) for:
  - `good first issue` and `help wanted` — scoped tasks ready to pick up
  - `ui-crawl` — failures found by the nightly browser UI crawl (see [#188](https://github.com/OpenBazaar/openbazaar-rs/issues/188))
  - `bug`, `enhancement`, `documentation` — general backlog items
- **Crypto and formal verification:** The densest cryptographic surfaces are the escrow and sealed-order paths in `crates/protocol`, `crates/escrow`, and `crates/node` (see [`docs/escrow-review-packet.md`](docs/escrow-review-packet.md)).

For larger protocol or architecture changes, open an issue or comment on an existing design issue before writing code.

## Running checks locally

CI runs on every pull request. Run the relevant checks before opening a PR:

### Rust crates

```bash
cargo test --locked
```

The Lightning regtest tests require `bitcoind` on `PATH`. Do not pass `--ignored` unless you intend to run live network tests.

### Web and mobile client (`apps/mobile`)

```bash
cd apps/mobile
npm ci
npm run typecheck
npm test
npm run build
```

To replay a nightly UI crawl finding from `#188`:

```bash
cd apps/mobile
OB_CRAWL_SEED=<seed> npm run test:crawl
```

### Version and packaging checks

If your change touches release versions or Umbrel packaging:

```bash
node scripts/version.mjs check
python packaging/umbrel/check.py
```

## Pull requests

- Branch from `main` and keep each PR focused on one change.
- Include unit or e2e tests covering the behavior you added or fixed.
- Reference the issue your PR addresses (for example, `Fixes #123`).

## Security vulnerabilities

Do not open a public issue or pull request for security vulnerabilities. Follow [`SECURITY.md`](SECURITY.md) to report them privately.
