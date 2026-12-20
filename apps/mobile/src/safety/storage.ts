import { DEFAULT_SAFETY, parseSafety, type SafetySettings } from "./filter.ts";

// Kept in this device's storage only. It is never sent to the node.
const KEY = "ob-content-safety";

let memory: SafetySettings | null = null;

function hasLocalStorage(): boolean {
  try {
    return typeof localStorage !== "undefined";
  } catch {
    return false;
  }
}

/** Sync read for web. Native returns the hydrated cache or defaults until loadSafety(). */
export function readSafety(): SafetySettings {
  if (memory) return memory;
  if (hasLocalStorage()) {
    try {
      memory = parseSafety(localStorage.getItem(KEY));
      return memory;
    } catch {
      return DEFAULT_SAFETY;
    }
  }
  return DEFAULT_SAFETY;
}

/** Load safety settings from localStorage (web) or native prefs (iOS/Android). */
export async function loadSafety(): Promise<SafetySettings> {
  if (hasLocalStorage()) {
    memory = readSafety();
    return memory;
  }
  try {
    const { readPref } = await import("../native/prefs.ts");
    memory = parseSafety(await readPref(KEY));
  } catch {
    memory = DEFAULT_SAFETY;
  }
  return memory;
}

export function writeSafety(settings: SafetySettings) {
  memory = settings;
  if (hasLocalStorage()) {
    try {
      localStorage.setItem(KEY, JSON.stringify(settings));
    } catch {
      // The page still keeps the setting for this visit.
    }
    return;
  }
  void import("../native/prefs.ts").then(({ writePref }) => writePref(KEY, JSON.stringify(settings)));
}
