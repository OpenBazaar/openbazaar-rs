# Umbrel

`openbazaar/` is the home node packaged for the
[Umbrel App Store](https://github.com/getumbrel/umbrel-apps), in the layout
that repository expects (one directory per app, named after the app id):

| File | What it is |
|---|---|
| `umbrel-app.yml` | The manifest: store copy, version, and the dashboard port (8790, the setup page). |
| `docker-compose.yml` | `ob-node` from `ghcr.io/openbazaar/ob-node`, pinned by tag and digest, behind Umbrel's `app_proxy`. |
| `exports.sh` | Derives the vault passphrase from the Umbrel device seed. |
| `data/.gitkeep` | The bind-mount source for `/data`; Umbrel removes the `.gitkeep`. |

`check.py` checks the package against the Umbrel rules it depends on and
against the systemd unit (same `serve` flags). CI runs it with
`docker compose config`.

## How it runs

- **Same node as the systemd unit.** The compose file runs
  `ob-node serve 8787 --remote --lan --tor --vault passphrase …` with the
  flags of `packaging/systemd/ob-node.service`. It overrides the image's
  entrypoint (`packaging/railway/vendor.sh`, which swaps `--tor` for a C tor
  sidecar on Railway) so Tor runs inside the node.
- **Setup page in the dashboard.** `app_proxy` forwards the app's port to the
  LAN listener on 8790, so clicking OpenBazaar on the Umbrel home screen opens
  the setup page with the QR code, the eight words, and Approve/Reject. The
  page is behind the Umbrel login. Open it over `http://` (Umbrel's default):
  the Approve form checks that its origin is `http://<host>`, so it answers
  `403` when the app is opened over `https://`. After the first device is
  paired the page shows only the last decision, and after a restart it answers
  `404`: pair more devices from a paired one.
- **Tor for devices; no LAN fast path.** The container is on Umbrel's bridge
  network, so the node cannot announce itself over mDNS on the home network,
  and the LAN addresses in its pairing links are container addresses. The
  app tries them for 1.5 s and then uses Tor. Host networking would bring the
  fast path back but cannot sit behind `app_proxy`, which would put the
  first-run setup page on the home network without the Umbrel login.
- **Data.** Everything is in `${APP_DATA_DIR}/data` (`/data` in the
  container), which Umbrel owns as UID 1000, so the node runs as `1000:1000`.
  `storage: dataRoot: data` lets users move it to another drive.
- **Vault passphrase.** `exports.sh` sets
  `APP_OPENBAZAAR_VAULT_PASSPHRASE` with `derive_entropy`, a stable value
  derived from the Umbrel device seed, and compose passes it as
  `OB_VAULT_PASSPHRASE`. Compose refuses to start without it, because
  `ob-node` would otherwise fall back to `--vault file`. Umbrel backups
  include the device seed, so a restored Umbrel opens the vault. To move the
  data to a machine that is not this Umbrel, read the passphrase first
  (**Settings → Advanced settings → Terminal → App**, pick OpenBazaar, then
  `printenv OB_VAULT_PASSPHRASE`). It is not the wallet passphrase.
- **Hardening.** Read-only root filesystem, `/tmp` on tmpfs, all
  capabilities dropped, `no-new-privileges` (the one `security_opt` the
  Umbrel linter asks to justify), `restart: on-failure`, and a healthcheck
  that opens TCP connections to 8787 (node API) and 8790 (setup page) with
  bash's `/dev/tcp`, since the image has no curl.
- **Terminal.** `ob-node pair --data-dir /data` and
  `ob-node devices --data-dir /data` work from the app's terminal in Umbrel
  (Settings → Advanced settings → Terminal → App), which runs as the
  container's user with its environment.

## Check it

```sh
pip install pyyaml
python3 packaging/umbrel/check.py
cd packaging/umbrel/openbazaar
printf 'services:\n  app_proxy:\n    image: getumbrel/app-proxy\n' > /tmp/app-proxy.yml
APP_DATA_DIR=/tmp/ob APP_OPENBAZAAR_VAULT_PASSPHRASE=x \
  docker compose -p openbazaar -f docker-compose.yml -f /tmp/app-proxy.yml config --quiet
```

(umbrelOS supplies `app_proxy`; the override only gives it an image so
`docker compose config` accepts the file.)

Umbrel's linter is the one that matters for submission:

```sh
git clone https://github.com/getumbrel/umbrel-apps && cd umbrel-apps
npm ci --ignore-scripts
cp -r ../openbazaar-rs/packaging/umbrel/openbazaar .
npm run lint:apps -- openbazaar --check-images
```

Expect one warning, `access.security_opt`, for `no-new-privileges`.
`--check-images` needs the image to be pullable without credentials: make the
`ob-node` package public under the organization's GitHub Packages settings
first (packages pushed to GHCR start private).

## Test on umbrelOS

Use an Umbrel device or a containerized umbrelOS (see the `umbrel-test-app`
skill in `getumbrel/umbrel-apps`, `.agents/skills/umbrel-test-app/SKILL.md`).
Apps install from an app store, so sync the package into the official store's
checkout on the device, then install it through Umbrel:

```sh
STORE=$(ssh umbrel@umbrel.local 'ls -d ~/umbrel/app-stores/getumbrel-umbrel-apps-github-*')
rsync -av --delete --exclude=.gitkeep packaging/umbrel/openbazaar/ "umbrel@umbrel.local:$STORE/openbazaar/"
ssh umbrel@umbrel.local
sudo umbreld client apps.install.mutate --appId openbazaar
sudo umbreld client apps.logs.query --appId openbazaar   # the onion address
```

1. Open OpenBazaar from the home screen. The setup page shows a QR code and
   eight words once the node is up (about a minute).
2. Pair a phone or the desktop app (**Connect to my home node**), compare the
   emoji, and click **Approve**. The device then creates the wallet.
3. Restart the app (`apps.restart.mutate`) and confirm the device still
   connects over Tor and the store data is still there.
4. `sudo docker ps` shows `openbazaar_ob-node_1` as `healthy`.
5. Test on both amd64 and arm64 (a Raspberry Pi) if you can.

For a quick install without the official store, publish the directory in a
[community app store](https://github.com/getumbrel/umbrel-community-app-store):
the app id and directory must then start with the store id
(`<store>-openbazaar`), and `APP_HOST` must change to match
(`<store>-openbazaar_ob-node_1`).

## New release

After the release workflow publishes `ghcr.io/openbazaar/ob-node:<version>`:

1. Read the multi-arch digest:
   `docker buildx imagetools inspect ghcr.io/openbazaar/ob-node:<version>`
   (or the `Digest` line of the release run's "home node image" job).
2. Set `version:` in `umbrel-app.yml` and the image in `docker-compose.yml`
   to that version and digest; `check.py` fails if they disagree.
3. Write user-facing `releaseNotes:` (empty only for the first submission).

## Submit to the Umbrel App Store

Umbrel accepts pull requests from an app's own developers. As maintainers:

1. Make the GHCR package public and run the linter above with
   `--check-images` until it reports no errors.
2. Fork `getumbrel/umbrel-apps`, copy `packaging/umbrel/openbazaar` to the
   fork's root as `openbazaar/`, and open a pull request titled
   `Add OpenBazaar`, filling in its template (amd64 and arm64 are both
   published by the release workflow).
3. Set `submission:` to that pull request's URL (here it points at the pull
   request that added this package) and push the change to both.
4. In the pull request body, justify `no-new-privileges`, mention that the
   node uses Tor and starts on Bitcoin mainnet, and attach screenshots of the setup
   page and the logo. Do not commit images to the package: Umbrel creates the
   icon and gallery and hosts them itself, which is why `gallery: []` and no
   `icon`. For the logo, attach
   `apps/mobile/public/brand/ob-market-logo.png` (the app's launcher artwork,
   square, 1254×1254).
