import { Directory, File, Paths } from "expo-file-system";
import { Platform } from "react-native";

// Small shop preferences (cart, saved, currency, filters). On native these live
// in a document-directory JSON file; on web they use localStorage. Secrets stay
// in SecureStore via storage.ts.

const FILE = "shop-prefs.json";

type PrefMap = Record<string, string>;

function webStore(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

function prefsDir(): Directory {
  const home = new Directory(Paths.document, "shop");
  if (!home.exists) home.create({ intermediates: true, idempotent: true });
  return home;
}

function prefsFile(): File {
  return new File(prefsDir(), FILE);
}

let cache: PrefMap | null = null;
let writeChain: Promise<void> = Promise.resolve();

async function loadNative(): Promise<PrefMap> {
  if (cache) return cache;
  const file = prefsFile();
  if (!file.exists) {
    cache = {};
    return cache;
  }
  try {
    const raw = await file.text();
    const parsed = JSON.parse(raw) as unknown;
    cache = parsed && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as PrefMap) : {};
  } catch {
    cache = {};
  }
  return cache;
}

async function saveNative(next: PrefMap): Promise<void> {
  cache = next;
  const file = prefsFile();
  file.write(JSON.stringify(next));
}

/** Read a preference string, or null when missing/unreadable. */
export async function readPref(key: string): Promise<string | null> {
  if (Platform.OS === "web") {
    try {
      return webStore()?.getItem(key) ?? null;
    } catch {
      return null;
    }
  }
  const map = await loadNative();
  return map[key] ?? null;
}

/** Write a preference string. Native writes are serialized. */
export async function writePref(key: string, value: string): Promise<void> {
  if (Platform.OS === "web") {
    try {
      webStore()?.setItem(key, value);
    } catch {
      // Session still keeps the in-memory value.
    }
    return;
  }
  writeChain = writeChain.then(async () => {
    const map = { ...(await loadNative()), [key]: value };
    await saveNative(map);
  });
  await writeChain;
}

export async function readJsonPref<T>(key: string, fallback: T): Promise<T> {
  const raw = await readPref(key);
  if (!raw) return fallback;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

export async function writeJsonPref(key: string, value: unknown): Promise<void> {
  await writePref(key, JSON.stringify(value));
}
