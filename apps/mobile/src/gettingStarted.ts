// First-run tester guide: persistence, confirmed testnet4 faucets, and step copy.
// Faucet URLs were checked on 2026-12-29. Do not add a faucet that was not confirmed.

export const GETTING_STARTED_KEY = "ob-getting-started-done";

export type FaucetLink = {
  name: string;
  href: string;
  note: string;
};

/** Working testnet4 faucets confirmed to exist. Coins from these have no value. */
export const TESTNET4_FAUCETS: readonly FaucetLink[] = [
  {
    name: "Mempool testnet4 faucet",
    href: "https://mempool.space/testnet4/faucet",
    note: "Sign in with GitHub, then paste your receive address.",
  },
  {
    name: "testnet4.info faucet",
    href: "https://testnet4.info/",
    note: "Log in, then paste your receive address.",
  },
  {
    name: "uo1 testnet4 faucet",
    href: "https://bitcoinfaucet.uo1.net/",
    note: "Paste a receive address that starts with tb1 and complete the check.",
  },
];

export const GETTING_STARTED_STEPS = [
  "practice",
  "wallet",
  "fund",
  "order",
  "shop",
  "bugs",
] as const;

export type GettingStartedStep = (typeof GETTING_STARTED_STEPS)[number];

export function gettingStartedDone(storage: Pick<Storage, "getItem"> | null = defaultStorage()): boolean {
  try {
    return storage?.getItem(GETTING_STARTED_KEY) === "1";
  } catch {
    return false;
  }
}

export function markGettingStartedDone(storage: Pick<Storage, "setItem"> | null = defaultStorage()): void {
  try {
    storage?.setItem(GETTING_STARTED_KEY, "1");
  } catch {
    /* private mode */
  }
}

export function faucetHosts(): string[] {
  return TESTNET4_FAUCETS.map((faucet) => new URL(faucet.href).host);
}

function defaultStorage(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}
