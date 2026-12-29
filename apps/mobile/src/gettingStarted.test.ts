import assert from "node:assert/strict";
import { test } from "node:test";

import {
  GETTING_STARTED_KEY,
  GETTING_STARTED_STEPS,
  TESTNET4_FAUCETS,
  faucetHosts,
  gettingStartedDone,
  markGettingStartedDone,
} from "./gettingStarted.ts";

function memoryStorage(initial: Record<string, string> = {}) {
  const data = { ...initial };
  return {
    getItem: (key: string) => (key in data ? data[key] : null),
    setItem: (key: string, value: string) => {
      data[key] = value;
    },
  };
}

test("the tester guide stays unfinished until it is marked done", () => {
  const storage = memoryStorage();
  assert.equal(gettingStartedDone(storage), false);
  markGettingStartedDone(storage);
  assert.equal(gettingStartedDone(storage), true);
  assert.equal(storage.getItem(GETTING_STARTED_KEY), "1");
});

test("only confirmed https faucet links are listed", () => {
  assert.ok(TESTNET4_FAUCETS.length >= 1);
  for (const faucet of TESTNET4_FAUCETS) {
    assert.match(faucet.href, /^https:\/\//);
    assert.ok(faucet.name.length > 0);
    assert.doesNotMatch(faucet.note, /—/);
  }
  assert.deepEqual(faucetHosts(), [
    "mempool.space",
    "testnet4.info",
    "bitcoinfaucet.uo1.net",
  ]);
});

test("the guide covers practice coins, funding, a test order, an optional shop, and bugs", () => {
  assert.deepEqual([...GETTING_STARTED_STEPS], [
    "practice",
    "wallet",
    "fund",
    "order",
    "shop",
    "bugs",
  ]);
});

test("getting started copy has no em dashes", async () => {
  const { readFile } = await import("node:fs/promises");
  const files = [
    new URL("./marketplace/GettingStarted.tsx", import.meta.url),
    new URL("../../../docs/getting-started.md", import.meta.url),
  ];
  for (const file of files) {
    const text = await readFile(file, "utf8");
    assert.doesNotMatch(text, /—/);
  }
});
