// Which payment coins this node uses. Missing settings keep every coin on.
import { paired } from "./catalog.ts";

export type CoinFlags = {
  bitcoin: boolean;
  lightning: boolean;
  monero: boolean;
  zcash: boolean;
};

export type CoinSettings = CoinFlags & {
  started: CoinFlags;
  restartRequired: boolean;
  network: CoinFlags;
};

const allOn: CoinFlags = { bitcoin: true, lightning: true, monero: true, zcash: true };

function flags(value: unknown, fallback: CoinFlags): CoinFlags {
  const record = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  return {
    bitcoin: record.bitcoin !== false && (record.bitcoin === true || fallback.bitcoin),
    lightning: record.lightning !== false && (record.lightning === true || fallback.lightning),
    monero: record.monero !== false && (record.monero === true || fallback.monero),
    zcash: record.zcash !== false && (record.zcash === true || fallback.zcash),
  };
}

/** Coins from `GET /coins` or `GET /network`. A missing field keeps that coin on. */
export function parseCoins(value: unknown): CoinSettings {
  const record = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  const current = flags(record, allOn);
  const started = flags(record.started, current);
  const network = flags(record.network, started);
  return {
    ...current,
    started,
    restartRequired: record.restartRequired === true,
    network,
  };
}

export async function fetchCoins(): Promise<CoinSettings> {
  return parseCoins(await paired("/coins"));
}

export async function saveCoins(next: CoinFlags): Promise<CoinSettings> {
  return parseCoins(
    await paired("/coins", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(next),
    }),
  );
}

export async function setStoreAcceptsBitcoin(accept: boolean): Promise<void> {
  await paired("/coins/store", {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ accept }),
  });
}

/** True when this node still uses the coin. Unknown settings keep it on. */
export function coinOn(coins: CoinFlags | null | undefined, coin: keyof CoinFlags): boolean {
  return coins?.[coin] !== false;
}

/**
 * Guest checkout and the shop share these rail names.
 * Card / Apple Pay (`fiat`, `card`) settle as Bitcoin.
 */
export function railOn(coins: CoinFlags | null | undefined, rail: string): boolean {
  const name = rail.trim().toLowerCase();
  if (name === "" || name === "btc" || name === "bitcoin" || name === "onchain" || name === "on-chain" || name === "fiat" || name === "card") {
    return coinOn(coins, "bitcoin");
  }
  if (name === "ln" || name === "lightning") return coinOn(coins, "bitcoin") && coinOn(coins, "lightning");
  if (name === "xmr" || name === "monero") return coinOn(coins, "monero");
  if (name === "zec" || name === "zcash") return coinOn(coins, "zcash");
  return false;
}
