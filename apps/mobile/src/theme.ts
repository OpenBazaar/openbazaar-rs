/** Appearance preference stored in localStorage under `ob-theme`. */
export type ThemePreference = "auto" | "light" | "dark";
/** Resolved color scheme applied to `document.documentElement.dataset.obTheme`. */
export type ResolvedTheme = "light" | "dark";

const KEY = "ob-theme";

export function readThemePreference(): ThemePreference {
  try {
    const value = localStorage.getItem(KEY);
    if (value === "light" || value === "dark" || value === "auto") return value;
  } catch {
    /* ignore */
  }
  return "auto";
}

export function resolveTheme(preference: ThemePreference, darkQuery = prefersDark): ResolvedTheme {
  if (preference === "light" || preference === "dark") return preference;
  return darkQuery() ? "dark" : "light";
}

function prefersDark(): boolean {
  return typeof window !== "undefined" && window.matchMedia("(prefers-color-scheme: dark)").matches;
}

export function applyResolvedTheme(resolved: ResolvedTheme): void {
  document.documentElement.dataset.obTheme = resolved;
}

export function persistThemePreference(preference: ThemePreference): void {
  try {
    localStorage.setItem(KEY, preference);
  } catch {
    /* ignore */
  }
}

/** Ask the desktop shell to match native window chrome to the active theme. No-op on web. */
export function syncDesktopWindowTheme(preference: ThemePreference): void {
  const internals = (globalThis as { __TAURI_INTERNALS__?: { invoke?: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> } }).__TAURI_INTERNALS__;
  if (typeof internals?.invoke !== "function") return;
  const theme = preference === "auto" ? null : preference;
  void Promise.resolve(internals.invoke("set_theme", { theme })).catch(() => {});
}
