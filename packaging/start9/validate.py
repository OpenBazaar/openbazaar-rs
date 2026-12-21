#!/usr/bin/env python3
"""Check the StartOS package for consistency without building it.

    python3 packaging/start9/validate.py      (or `make validate` here)

Checks manifest.yaml against the Dockerfile, docker_entrypoint.sh, the
procedures in scripts/, and packaging/systemd/ob-node.service; then runs
`bash -n`, and `shellcheck` and `deno check` when they are installed.
Needs PyYAML.
"""

import re
import shutil
import shlex
import subprocess
import sys
from pathlib import Path

try:
    import yaml
except ImportError:
    sys.exit("validate.py needs PyYAML: pip install pyyaml")

HERE = Path(__file__).resolve().parent
REPO = HERE.parent.parent
SHELL_SCRIPTS = ["docker_entrypoint.sh", "check-api.sh"]
REQUIRED = [
    "id", "title", "version", "release-notes", "license", "wrapper-repo",
    "upstream-repo", "support-site", "marketing-site", "build", "description",
    "assets", "main", "health-checks", "config", "properties", "volumes",
    "interfaces", "backup", "migrations",
]
# Procedure kind in the manifest -> name scripts/embassy.ts must export.
EXPORTS = {"config": ["getConfig", "setConfig"], "properties": ["properties"],
           "migrations": ["migration"], "health-checks": ["health"]}

errors = []


def check(ok, message):
    if not ok:
        errors.append(message)


def read(name):
    return (HERE / name).read_text()


def flags(command):
    return {token for token in shlex.split(command) if token.startswith("--")}


manifest = yaml.safe_load(read("manifest.yaml"))
pkg = manifest.get("id")
for key in REQUIRED:
    check(key in manifest, f"manifest.yaml: missing {key}")
check(pkg == "openbazaar", f"manifest.yaml: id is {pkg!r}, not 'openbazaar'")

# Version: emver, and the same ob-node release as the Dockerfile and migrations.
version = str(manifest.get("version"))
check(re.fullmatch(r"\d+(\.\d+){2,3}", version), f"manifest.yaml: version {version!r} is not emver (x.y.z or x.y.z.w)")
dockerfile = read("Dockerfile")
tag = re.search(r"^ARG OB_NODE_TAG=(\S+)$", dockerfile, re.M)
check(tag, "Dockerfile: no ARG OB_NODE_TAG=<release>")
if tag:
    alpha = re.fullmatch(r"(\d+)\.(\d+)\.(\d+)-alpha\.(\d+)", tag[1])
    expected = f"0.0.{alpha[4]}" if alpha and alpha.groups()[:3] == ("0", "1", "0") else tag[1].split("-")[0]
    check(re.fullmatch(re.escape(expected) + r"(\.\d+)?", version),
          f"manifest.yaml: version {version} does not match OB_NODE_TAG {tag[1]} (expected {expected}[.revision])")
migrations_ts = read("scripts/procedures/migrations.ts")
check(f'"{version}"' in migrations_ts, f"migrations.ts: fromMapping must end at {version}")

# Assets.
for kind, name in manifest.get("assets", {}).items():
    path = HERE / name
    check(path.is_file(), f"assets.{kind}: {name} is missing")
icon = HERE / manifest.get("assets", {}).get("icon", "icon.png")
check(icon.is_file() and icon.read_bytes()[:8] == b"\x89PNG\r\n\x1a\n", "icon.png is not a PNG")

# Volumes and mounts. The compat procedures read and write volume "main".
volumes = manifest.get("volumes", {})
check("main" in volumes and volumes["main"].get("type") == "data", "volumes: compat procedures need a data volume named main")
main = manifest.get("main", {})
check(main.get("mounts", {}).get("main") == "/data", "main.mounts: volume main must be mounted at /data")
for vol in main.get("mounts", {}):
    check(vol in volumes, f"main.mounts: unknown volume {vol}")
for step in ("create", "restore"):
    backup = manifest.get("backup", {}).get(step, {})
    mounts = backup.get("mounts", {})
    check(backup.get("image") == "compat" and backup.get("args", [None])[0] == "duplicity", f"backup.{step}: must use compat duplicity")
    check(mounts.get("main") == "/data" and "/data" in backup.get("args", []), f"backup.{step}: must back up volume main at /data")
    for vol in mounts:
        check(vol == "BACKUP" or vol in volumes, f"backup.{step}: unknown volume {vol}")

# Image entrypoint and docker health checks.
entrypoint = read("docker_entrypoint.sh")
check(main.get("entrypoint") == "tini" and "docker_entrypoint.sh" in main.get("args", []), "main: must run tini -- docker_entrypoint.sh")
for name in SHELL_SCRIPTS:
    check(name in dockerfile, f"Dockerfile: does not copy {name}")
    check(name in read(".dockerignore"), f".dockerignore: does not let {name} into the build context")

# Interfaces: every port lands on the LAN listener, which needs --lan.
lan_port = 8790
check("--lan" in flags(entrypoint), "docker_entrypoint.sh: ob-node needs --lan for the Setup page interface")
for iid, iface in manifest.get("interfaces", {}).items():
    for ext, internal in iface.get("tor-config", {}).get("port-mapping", {}).items():
        check(int(internal) == lan_port, f"interfaces.{iid}: tor port {ext} maps to {internal}, not {lan_port}")
    for ext, lan in iface.get("lan-config", {}).items():
        check(lan.get("internal") == lan_port, f"interfaces.{iid}: lan port {ext} maps to {lan.get('internal')}, not {lan_port}")
        check(lan.get("ssl") is False, f"interfaces.{iid}: lan port {ext} must be plain HTTP (the Approve form checks Origin == http://Host)")

# Procedures exported for every script-type entry, and health ids in step.
def entries(kind):
    section = manifest.get(kind) or {}
    if kind == "properties":
        return [section]
    if kind == "migrations":
        return [entry for direction in section.values() for entry in direction.values()]
    return list(section.values())


embassy = read("scripts/embassy.ts")
for kind, names in EXPORTS.items():
    if any(entry.get("type") == "script" for entry in entries(kind)):
        for name in names:
            check(re.search(rf"export {{ {name} }}", embassy), f"scripts/embassy.ts: {kind} needs export {name}")
health_ts = read("scripts/procedures/healthChecks.ts")
for hid, hc in manifest.get("health-checks", {}).items():
    if hc.get("type") == "script":
        check(f'"{hid}"' in health_ts, f"healthChecks.ts: no handler for health check {hid}")
    elif hc.get("type") == "docker":
        check(hc.get("image") == "main" and hc.get("entrypoint") in SHELL_SCRIPTS, f"health-checks.{hid}: entrypoint must be a script in the main image")
check(f"http://{pkg}.embassy:{lan_port}/" in health_ts, f"healthChecks.ts: must probe http://{pkg}.embassy:{lan_port}/")

# Config pointers name this package and an existing interface.
get_config = read("scripts/procedures/getConfig.ts")
for match in re.finditer(r'"package-id": "([^"]+)",\s*target: "[^"]+",\s*interface: "([^"]+)"', get_config):
    check(match[1] == pkg, f"getConfig.ts: pointer to package {match[1]}, not {pkg}")
    check(match[2] in manifest.get("interfaces", {}), f"getConfig.ts: pointer to unknown interface {match[2]}")
for key in re.findall(r'config ([a-z-]+)\)', entrypoint):
    check(f'"{key}"' in get_config, f"docker_entrypoint.sh: reads config key {key} that getConfig.ts does not define")

# Same ob-node flags as the systemd unit, so the Start9 node behaves the same.
unit = (REPO / "packaging/systemd/ob-node.service").read_text()
exec_start = re.search(r"^ExecStart=(.+)$", unit, re.M)[1]
serve = re.search(r"ob-node serve (.+?)$", entrypoint.replace("\\\n", " "), re.M)
check(serve, "docker_entrypoint.sh: no `ob-node serve` line")
if serve:
    check(flags(serve[1]) == flags(exec_start),
          f"docker_entrypoint.sh: ob-node flags {sorted(flags(serve[1]))} differ from ob-node.service {sorted(flags(exec_start))}")


def run(cmd, label):
    result = subprocess.run(cmd, cwd=HERE, capture_output=True, text=True)
    check(result.returncode == 0, f"{label} failed:\n{result.stdout}{result.stderr}")
    return result.returncode == 0


for name in SHELL_SCRIPTS:
    run(["bash", "-n", name], f"bash -n {name}")
skipped = []
for tool, cmd in (("shellcheck", ["shellcheck", *SHELL_SCRIPTS]), ("deno", ["deno", "check", "scripts/embassy.ts"])):
    if shutil.which(tool):
        run(cmd, tool)
    else:
        skipped.append(tool)

if errors:
    print("\n".join(f"error: {e}" for e in errors), file=sys.stderr)
    sys.exit(1)
note = f"; skipped {', '.join(skipped)} (not installed)" if skipped else ""
print(f"start9 package OK ({pkg} {version}, ob-node {tag[1]}){note}")
