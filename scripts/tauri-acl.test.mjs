import assert from "node:assert/strict";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";

import {
  aclProblems,
  capabilities,
  invokedCommands,
  manifestCommands,
  registeredCommands,
  repoRoot,
} from "./tauri-acl.mjs";

test("the shop UI invokes the desktop commands the shell registers", () => {
  assert.deepEqual(invokedCommands(), [
    "cancel_update_download",
    "check_for_updates",
    "desktop_bitcoin",
    "home_node_mode",
    "install_available_update",
    "open_external_url",
    "plugin:event|listen",
    "plugin:event|unlisten",
    "restart_desktop_node",
    "set_automatic_updates",
    "set_desktop_esplora",
    "set_desktop_network",
    "set_home_node_mode",
    "set_theme",
    "update_status",
  ]);
  assert.deepEqual(registeredCommands().sort(), [
    "cancel_update_download",
    "check_for_updates",
    "desktop_bitcoin",
    "home_node_mode",
    "install_available_update",
    "open_external_url",
    "restart_desktop_node",
    "set_automatic_updates",
    "set_desktop_esplora",
    "set_desktop_network",
    "set_home_node_mode",
    "set_theme",
    "update_status",
  ]);
  assert.deepEqual(manifestCommands().sort(), registeredCommands().sort());
});

test("every command the shop UI invokes is allowed for the main window", () => {
  assert.deepEqual(aclProblems(), []);
  const main = capabilities().find((capability) => capability.windows?.includes("main"));
  assert.ok(main, "the shop window needs a capability");
  assert.ok(
    (main.remote?.urls ?? []).some((url) => url.includes("127.0.0.1")),
    "the shop is served from loopback, so the capability must allow that remote origin",
  );
  assert.equal(
    capabilities().some((capability) => capability.windows?.includes("pair")),
    false,
    "the pair window does not invoke shop commands",
  );
});

test("CI fails when an invoked command has no capability permission", () => {
  const dir = mkdtempSync(join(tmpdir(), "ob-tauri-acl-"));
  try {
    for (const file of [
      "apps/desktop/src-tauri/src/lib.rs",
      "apps/desktop/src-tauri/build.rs",
      "apps/desktop/src-tauri/capabilities/default.json",
    ]) {
      mkdirSync(dirname(join(dir, file)), { recursive: true });
      cpSync(join(repoRoot, file), join(dir, file));
    }
    cpSync(join(repoRoot, "apps/mobile/src"), join(dir, "apps/mobile/src"), { recursive: true });
    const capabilityPath = join(dir, "apps/desktop/src-tauri/capabilities/default.json");
    const capability = JSON.parse(readFileSync(capabilityPath, "utf8"));
    capability.permissions = capability.permissions.filter((permission) => permission !== "allow-install-available-update");
    writeFileSync(capabilityPath, JSON.stringify(capability, null, 2));
    const problems = aclProblems(dir);
    assert.ok(
      problems.some((problem) => problem.includes("install_available_update") && problem.includes("allow-install-available-update")),
      problems.join("\n"),
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
