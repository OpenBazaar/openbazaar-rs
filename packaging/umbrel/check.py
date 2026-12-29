#!/usr/bin/env python3
"""Check the Umbrel package in packaging/umbrel/openbazaar against the Umbrel
App Store rules it relies on and against the rest of this repo's packaging.

    python3 packaging/umbrel/check.py      # needs PyYAML

It does not replace Umbrel's own linter (see packaging/umbrel/README.md).
"""

import re
import shlex
import sys
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
APP = HERE / "openbazaar"
REPO = HERE.parent.parent
SERVICE = "ob-node"
IMAGE = re.compile(r"^ghcr\.io/openbazaar/ob-node:(?P<tag>[^@:]+)@sha256:[0-9a-f]{64}$")
REQUIRED = [
    "manifestVersion", "id", "category", "name", "version", "tagline", "description",
    "developer", "website", "dependencies", "repo", "support", "port", "gallery", "path",
    "submitter", "submission",
]
CATEGORIES = {"ai", "automation", "bitcoin", "crypto", "developer", "files", "finance", "media", "networking", "social"}
# Paths in the systemd unit and their counterparts in the image.
SYSTEMD_TO_IMAGE = {
    "/opt/openbazaar/ob-node": "ob-node",
    "/opt/openbazaar/web": "/usr/share/openbazaar/web",
    "/var/lib/openbazaar": "/data",
}


def systemd_args():
    unit = (REPO / "packaging/systemd/ob-node.service").read_text()
    line = next(l for l in unit.splitlines() if l.startswith("ExecStart="))
    return [SYSTEMD_TO_IMAGE.get(arg, arg) for arg in shlex.split(line.removeprefix("ExecStart="))]


def check_manifest(manifest, problems):
    for field in REQUIRED:
        if field not in manifest:
            problems.append(f"umbrel-app.yml: missing {field}")
    expect = {
        "id": APP.name,
        "website": "https://openbazaar.org",
        "repo": "https://github.com/OpenBazaar/openbazaar-rs",
        "support": "https://github.com/OpenBazaar/openbazaar-rs/issues",
        "path": "",
        "releaseNotes": "",
        "gallery": [],
        "dependencies": [],
        "storage": {"dataRoot": "data"},
    }
    for field, value in expect.items():
        if manifest.get(field) != value:
            problems.append(f"umbrel-app.yml: {field} should be {value!r}, not {manifest.get(field)!r}")
    if not isinstance(manifest.get("manifestVersion"), (int, float)):
        problems.append("umbrel-app.yml: manifestVersion must be a number")
    if manifest.get("category") not in CATEGORIES:
        problems.append(f"umbrel-app.yml: unknown category {manifest.get('category')!r}")
    if not isinstance(manifest.get("version"), str):
        problems.append("umbrel-app.yml: version must be a quoted string")
    if "icon" in manifest:
        problems.append("umbrel-app.yml: omit icon; Umbrel hosts App Store icons")
    if not re.match(r"^https://github\.com/[^/]+/[^/]+/pull/\d+$", str(manifest.get("submission"))):
        problems.append("umbrel-app.yml: submission must be a pull request URL")
    for field in ("description", "tagline", "name", "developer", "submitter"):
        if not str(manifest.get(field, "")).strip():
            problems.append(f"umbrel-app.yml: {field} is empty")


def check_compose(compose, manifest, problems):
    services = compose.get("services", {})
    if "volumes" in compose or "networks" in compose:
        problems.append("docker-compose.yml: no top-level volumes or networks; Umbrel injects the network")
    proxy = services.get("app_proxy", {}).get("environment", {})
    if proxy.get("APP_HOST") != f"{manifest.get('id')}_{SERVICE}_1":
        problems.append(f"docker-compose.yml: app_proxy APP_HOST should be {manifest.get('id')}_{SERVICE}_1")
    if proxy.get("APP_PORT") != 8790:
        problems.append("docker-compose.yml: app_proxy APP_PORT should be the setup page port 8790")
    if str(proxy.get("PROXY_AUTH_ADD", "true")).lower() == "false":
        problems.append("docker-compose.yml: keep Umbrel auth in front of the setup page")

    node = services.get(SERVICE)
    if node is None:
        problems.append(f"docker-compose.yml: no {SERVICE} service")
        return
    match = IMAGE.match(str(node.get("image", "")))
    if not match:
        problems.append("docker-compose.yml: image must be ghcr.io/openbazaar/ob-node:<tag>@sha256:<digest>")
    elif match["tag"] != manifest.get("version"):
        problems.append(f"docker-compose.yml: image tag {match['tag']} differs from manifest version {manifest.get('version')}")
    for key in ("build", "ports", "network_mode", "container_name", "privileged"):
        if key in node:
            problems.append(f"docker-compose.yml: {SERVICE} must not set {key}")
    if node.get("entrypoint") != ["ob-node"]:
        problems.append("docker-compose.yml: entrypoint must be [ob-node] so --tor is not replaced by vendor.sh")
    if ["ob-node", *node.get("command", [])] != systemd_args():
        problems.append("docker-compose.yml: command differs from packaging/systemd/ob-node.service ExecStart")
    if node.get("restart") != "on-failure":
        problems.append("docker-compose.yml: restart should be on-failure")
    if node.get("user") != "1000:1000":
        problems.append("docker-compose.yml: user should be 1000:1000, the owner of Umbrel app data")
    if node.get("volumes") != ["${APP_DATA_DIR}/data:/data"]:
        problems.append("docker-compose.yml: volumes should be exactly ${APP_DATA_DIR}/data:/data")
    if not (APP / "data/.gitkeep").is_file():
        problems.append("data/.gitkeep is missing; Umbrel needs the bind mount source committed")
    passphrase = str(node.get("environment", {}).get("OB_VAULT_PASSPHRASE", ""))
    if not passphrase.startswith("${APP_OPENBAZAAR_VAULT_PASSPHRASE:?"):
        problems.append("docker-compose.yml: OB_VAULT_PASSPHRASE must be ${APP_OPENBAZAAR_VAULT_PASSPHRASE:?...}")
    if "test" not in node.get("healthcheck", {}):
        problems.append(f"docker-compose.yml: {SERVICE} needs a healthcheck")


def check_exports(problems):
    exports = (APP / "exports.sh").read_text()
    if 'export APP_OPENBAZAAR_VAULT_PASSPHRASE="$(derive_entropy "${app_entropy_identifier}-' not in exports:
        problems.append("exports.sh: must derive APP_OPENBAZAAR_VAULT_PASSPHRASE with derive_entropy")
    for pattern, why in ((r"^\s*exit\b", "exit"), (r"^\s*cd\b", "cd"), (r"^\s*set\s", "set"), (r"^#!", "a shebang")):
        if re.search(pattern, exports, re.M):
            problems.append(f"exports.sh: is sourced by Umbrel and must not use {why}")


def main():
    problems = []
    manifest = yaml.safe_load((APP / "umbrel-app.yml").read_text())
    compose = yaml.safe_load((APP / "docker-compose.yml").read_text())
    check_manifest(manifest, problems)
    check_compose(compose, manifest, problems)
    check_exports(problems)
    for problem in problems:
        print(f"packaging/umbrel: {problem}", file=sys.stderr)
    if problems:
        return 1
    print("packaging/umbrel: ok")
    return 0


if __name__ == "__main__":
    sys.exit(main())
