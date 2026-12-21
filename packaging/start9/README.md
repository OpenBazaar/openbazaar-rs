# OpenBazaar for StartOS

This directory packages the OpenBazaar home node (`ob-node`) as a StartOS
service (`openbazaar.s9pk`) for StartOS 0.3.5. It wraps the released image
`ghcr.io/openbazaar/ob-node:<version>` and runs the node with the same flags
as `packaging/systemd/ob-node.service`:

```
ob-node serve 8787 --remote --lan --web-dir /usr/share/openbazaar/web \
  --data-dir /data --vault passphrase --tor --xmr-daemon default --lightning
```

[docs/home-node.md](../../docs/home-node.md) explains the home node, pairing,
and its threat model. [instructions.md](instructions.md) is what users see in
StartOS.

## What is in the package

| File | Purpose |
|---|---|
| `manifest.yaml` | Service manifest: volume, interface, health checks, backups, alerts. |
| `Dockerfile` | The ob-node image plus `tini`, `yq`, and the scripts below. |
| `docker_entrypoint.sh` | Reads `/data/start9/config.yaml`, keeps the vault passphrase, writes `/data/start9/stats.yaml`, and runs ob-node as `openbazaar`. |
| `check-api.sh` | Health check run in the container: the loopback API on 8787 accepts a connection. |
| `scripts/` | Procedures (Deno, `embassyd_sdk` compat): config, properties, health, migrations. `make` bundles them into `scripts/embassy.js`. |
| `instructions.md`, `icon.png`, `LICENSE` | Assets. `LICENSE` links to the repository's. |
| `validate.py` | Consistency checks; see [Validate](#validate). |

How it maps onto StartOS:

- **Volume `main` at `/data`**: the node's data directory. `/data/start9/`
  (config, properties, vault passphrase) is root's, mode 700; ob-node never
  reads it. StartOS backs up the whole volume with `compat` duplicity.
- **Interface `main` ("Setup page")**: port 80 on the service's Tor and LAN
  addresses goes to the node's LAN listener on 8790. Both are plain HTTP on
  purpose: the encrypted channel seals every request to the node key, and the
  setup page's Approve form accepts only its own `http://` origin, so an
  HTTPS front would answer 403.
- **Remote access**: ob-node publishes its own restricted onion service with
  Tor inside the node (`--tor`), as on every other platform. StartOS's Tor is
  used only for the setup page interface.
- **Vault passphrase**: `--vault passphrase` reads `OB_VAULT_PASSPHRASE`. On
  first start the entrypoint takes the Config value or, if it is empty,
  generates 32 random bytes (hex), saves it to `/data/start9/vault-passphrase`
  (mode 600), and uses the saved one from then on. A later Config change is
  logged and ignored, because the vault cannot be opened with a different
  passphrase. Properties shows it, masked.
- **Health checks**: `api` (8787 inside the container) and `setup-page`
  (`http://openbazaar.embassy:8790/` from StartOS).
- **Version**: StartOS versions have no pre-release part. ob-node
  `0.1.0-alpha.N` ships as `0.0.N`; a fourth number is a wrapper revision
  (`0.0.24.1`). From `0.1.0` on, the package version is ob-node's.

Limits inside StartOS: the container is on StartOS's bridge network, so mDNS
(`openbazaar.local`) and the app's direct LAN fast path do not reach the home
network. Devices find the node over Tor and pair with the eight words or the QR
from the setup page.

## Build

Requirements (Debian or Ubuntu; see Start9's
[packaging guide](https://docs.start9.com/0.3.5.x/developer-docs/packaging)):

- Docker with Buildx, and QEMU binfmt for the other architecture:
  `docker run --privileged --rm tonistiigi/binfmt --install all`
- `start-sdk` for StartOS 0.3.5:

  ```bash
  git clone https://github.com/Start9Labs/start-os.git
  cd start-os && git checkout v0.3.5.1 && git submodule update --init --recursive
  make sdk && start-sdk init
  ```

- [Deno](https://deno.land) to bundle the procedures.
- Python 3 with PyYAML for `make validate`.

Then, from this directory:

```bash
make validate   # consistency checks, bash -n, shellcheck, deno check
make            # openbazaar.s9pk for x86_64 and aarch64, then start-sdk verify
make x86        # x86_64 only (smaller, faster to build)
make arm        # aarch64 only (Raspberry Pi)
make clean
```

The image comes from `ghcr.io/openbazaar/ob-node:<OB_NODE_TAG>` (set in the
`Dockerfile`). To package your own build instead, push it to a registry
Buildx can pull from and pass it in:

```bash
docker buildx build --platform linux/amd64,linux/arm64 -t registry.example/ob-node:dev --push ../..
make OB_NODE_IMAGE=registry.example/ob-node:dev
```

### New ob-node release

1. Set `OB_NODE_TAG` in the `Dockerfile` to the release (`0.1.0-alpha.25`).
2. Set `version` in `manifest.yaml` (`0.0.25`) and `release-notes`.
3. Set the version at the end of `scripts/procedures/migrations.ts`, adding a
   migration if the config changed.
4. `make validate && make`.

## Sideload onto StartOS

- **Web UI**: System → Sideload Service, then drop `openbazaar.s9pk`.
- **CLI**: put `host: http://<server>.local` in `~/.embassy/config.yaml`,
  run `start-cli auth login`, then `make install`.

Then open the service, press **Configure → Save**, **Start**, and follow its
Instructions: open the Setup page interface and pair the first device right
away.

To test a release: install, configure, start, check both health checks and
Properties, pair a phone with the words over Tor, make a StartOS backup,
uninstall, restore, and confirm the phone still reaches the node.

## Submit to the Start9 Community Registry

Start9's [submission process](https://docs.start9.com/0.3.5.x/developer-docs/submission):

1. Make sure the wrapper and upstream source are public, the release image is
   public on GHCR, and `make` produces a working package on a clean Debian
   machine on the first try.
2. Email **submissions@start9.com** with a link to the wrapper repository and
   the release to review. Start9 builds it (`make`), installs it on StartOS,
   and checks install/uninstall, instructions, config, properties, health
   checks, interfaces, logs, and backup/restore on a low-resource device.
3. Once accepted, Start9 publishes it to the Community Beta Registry. Repeat
   for each new version.

Start9 builds from the root of the repository it is given. This package lives
in `packaging/start9/` of the main repository; if they ask for a standalone
wrapper, mirror this directory into an `openbazaar-startos` repository (with
`LICENSE` as a real file) and point `wrapper-repo` at it.

## Validate

`validate.py` checks, without Docker or `start-sdk`:

- `manifest.yaml` has every required field, a StartOS version that matches
  the Dockerfile's `OB_NODE_TAG` and `migrations.ts`, and existing assets;
- volume `main` is mounted at `/data` for the service and both backup steps;
- every interface port goes to 8790 over plain HTTP, and ob-node gets `--lan`;
- each script procedure is exported from `scripts/embassy.ts`, each health
  check has a handler or a script in the image, and config pointers name this
  package's interface;
- ob-node's flags are the same as in `packaging/systemd/ob-node.service`;
- `bash -n`, and `shellcheck` and `deno check` when installed.
