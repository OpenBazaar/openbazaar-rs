import assert from "node:assert/strict";
import test from "node:test";
import { coinOn, parseCoins, railOn } from "./coins.ts";

test("missing coin settings keep every coin on", () => {
  const coins = parseCoins({});
  assert.deepEqual(
    [coins.bitcoin, coins.lightning, coins.monero, coins.zcash, coins.restartRequired],
    [true, true, true, true, false],
  );
  assert.equal(coinOn(undefined, "bitcoin"), true);
});

test("Monero-only settings turn the other coins off", () => {
  const coins = parseCoins({
    bitcoin: false,
    lightning: false,
    monero: true,
    zcash: false,
    started: { bitcoin: true, lightning: true, monero: true, zcash: true },
    restartRequired: true,
    network: { bitcoin: true, lightning: true, monero: true, zcash: true },
  });
  assert.equal(coins.bitcoin, false);
  assert.equal(coins.monero, true);
  assert.equal(coins.restartRequired, true);
  assert.equal(coinOn(coins, "bitcoin"), false);
  assert.equal(coinOn(coins, "monero"), true);
});

test("guest checkout rail names follow the same coin switches", () => {
  const all = parseCoins({});
  for (const rail of ["btc", "ln", "xmr", "zec", "fiat", "card"]) {
    assert.equal(railOn(all, rail), true, rail);
  }
  const moneroOnly = parseCoins({ bitcoin: false, lightning: false, monero: true, zcash: false });
  assert.equal(railOn(moneroOnly, "xmr"), true);
  assert.equal(railOn(moneroOnly, "btc"), false);
  assert.equal(railOn(moneroOnly, "ln"), false);
  assert.equal(railOn(moneroOnly, "fiat"), false);
  assert.equal(railOn(moneroOnly, "card"), false);
  assert.equal(railOn(all, "doge"), false);
});
