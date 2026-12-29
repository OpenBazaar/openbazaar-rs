// Check that every Tauri command the shop UI invokes is allowed for the
// desktop window that loads that UI. The shop is served from
// http://127.0.0.1, which Tauri treats as a remote origin, so custom
// commands need an AppManifest entry and an explicit capability grant.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

export const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..");

const SHOP_WINDOW = "main";
const SHOP_ORIGIN = "http://127.0.0.1";

const CORE_DEFAULT = [
  "core:app:default",
  "core:event:default",
  "core:image:default",
  "core:menu:default",
  "core:path:default",
  "core:resources:default",
  "core:tray:default",
  "core:webview:default",
  "core:window:default",
];

const CORE_EVENT_DEFAULT = [
  "core:event:allow-listen",
  "core:event:allow-unlisten",
  "core:event:allow-emit",
  "core:event:allow-emit-to",
];

function walk(dir, files = []) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) walk(path, files);
    else files.push(path);
  }
  return files;
}

function permissionIdForCommand(command) {
  return `allow-${command.replaceAll("_", "-")}`;
}

function permissionIdForPlugin(command) {
  const match = /^plugin:([^|]+)\|(.+)$/.exec(command);
  if (!match) return null;
  const [, plugin, name] = match;
  const allow = `allow-${name.replaceAll("_", "-")}`;
  if (["app", "event", "image", "menu", "path", "resources", "tray", "webview", "window"].includes(plugin)) {
    return `core:${plugin}:${allow}`;
  }
  return `${plugin}:${allow}`;
}

function expandPermission(id, into) {
  if (into.has(id)) return;
  into.add(id);
  if (id === "core:default") {
    for (const child of CORE_DEFAULT) expandPermission(child, into);
  } else if (id === "core:event:default") {
    for (const child of CORE_EVENT_DEFAULT) expandPermission(child, into);
  }
}

function remoteAllowsShop(capability) {
  const urls = capability.remote?.urls ?? [];
  return urls.some((pattern) => {
    const prefix = pattern.replace(/\*$/, "").replace(/\/\*$/, "");
    return SHOP_ORIGIN.startsWith(prefix.replace(/:\*$/, ":")) || pattern.includes("127.0.0.1");
  });
}

/** Commands the shop frontend invokes, excluding tests and e2e mocks. */
export function invokedCommands(root = repoRoot) {
  const src = join(root, "apps/mobile/src");
  const commands = new Set();
  const patterns = [
    /\binvoke(?:\?\.)?\(\s*["']([^"']+)["']/g,
    /\binvokeShell(?:<[^>]*>)?\(\s*["']([^"']+)["']/g,
    /\bask\(\s*["']([^"']+)["']/g,
    /shellInvoke\(\)\?\.\(\s*["']([^"']+)["']/g,
  ];
  for (const file of walk(src)) {
    if (!/\.(ts|tsx)$/.test(file) || file.endsWith(".test.ts") || file.endsWith(".test.tsx")) continue;
    const text = readFileSync(file, "utf8");
    if (
      !text.includes("__TAURI_INTERNALS__") &&
      !text.includes("invoke(") &&
      !text.includes("invokeShell(") &&
      !text.includes("ask(")
    ) {
      continue;
    }
    for (const pattern of patterns) {
      pattern.lastIndex = 0;
      for (const match of text.matchAll(pattern)) commands.add(match[1]);
    }
  }
  return [...commands].sort();
}

export function registeredCommands(root = repoRoot) {
  const text = readFileSync(join(root, "apps/desktop/src-tauri/src/lib.rs"), "utf8");
  const block = /invoke_handler\(tauri::generate_handler!\[([\s\S]*?)\]\)/.exec(text);
  if (!block) throw new Error("lib.rs has no invoke_handler command list");
  return block[1]
    .split(",")
    .map((name) => name.trim())
    .filter(Boolean);
}

export function manifestCommands(root = repoRoot) {
  const text = readFileSync(join(root, "apps/desktop/src-tauri/build.rs"), "utf8");
  const block = /AppManifest::new\(\)\.commands\(&\[([\s\S]*?)\]\)/.exec(text);
  if (!block) return [];
  return [...block[1].matchAll(/"([^"]+)"/g)].map((match) => match[1]);
}

export function capabilities(root = repoRoot) {
  const dir = join(root, "apps/desktop/src-tauri/capabilities");
  return readdirSync(dir)
    .filter((name) => name.endsWith(".json"))
    .map((name) => JSON.parse(readFileSync(join(dir, name), "utf8")));
}

function grantedPermissions(caps, window) {
  const granted = new Set();
  for (const capability of caps) {
    const windows = capability.windows ?? [];
    if (!windows.includes(window) && !windows.includes("*")) continue;
    if (!remoteAllowsShop(capability)) continue;
    for (const permission of capability.permissions ?? []) {
      const id = typeof permission === "string" ? permission : permission.identifier;
      if (id) expandPermission(id, granted);
    }
  }
  return granted;
}

/** Problems that would make a shop invoke fail ACL, or leave a command unregistered. */
export function aclProblems(root = repoRoot) {
  const problems = [];
  const invoked = invokedCommands(root);
  const registered = registeredCommands(root);
  const manifest = manifestCommands(root);
  const caps = capabilities(root);
  const granted = grantedPermissions(caps, SHOP_WINDOW);

  if (invoked.length === 0) problems.push("found no Tauri commands invoked by the shop UI");
  if (manifest.length === 0) {
    problems.push("build.rs does not declare AppManifest commands; remote shop pages cannot invoke custom commands");
  }

  for (const command of invoked) {
    if (command.startsWith("plugin:")) {
      const permission = permissionIdForPlugin(command);
      if (!permission) {
        problems.push(`cannot map plugin command ${command} to a permission`);
      } else if (!granted.has(permission)) {
        problems.push(`${command} is invoked by the shop UI but ${SHOP_WINDOW} lacks ${permission} for ${SHOP_ORIGIN}`);
      }
      continue;
    }
    if (!registered.includes(command)) {
      problems.push(`${command} is invoked by the shop UI but is not registered in invoke_handler`);
    }
    if (!manifest.includes(command)) {
      problems.push(`${command} is invoked by the shop UI but is missing from AppManifest::commands`);
    }
    const permission = permissionIdForCommand(command);
    if (!granted.has(permission)) {
      problems.push(`${command} is invoked by the shop UI but ${SHOP_WINDOW} lacks ${permission} for ${SHOP_ORIGIN}`);
    }
  }

  for (const command of registered) {
    if (!manifest.includes(command)) {
      problems.push(`${command} is registered in invoke_handler but missing from AppManifest::commands`);
    }
  }

  return problems;
}
