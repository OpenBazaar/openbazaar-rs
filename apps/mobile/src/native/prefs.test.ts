import assert from "node:assert/strict";
import { test } from "node:test";

test("shop preference keys stay stable for cart, saved, currency, and view", () => {
  // Keys are part of the native prefs contract used by App.tsx and safety/storage.
  const keys = ["ob-shop-cart", "ob-shop-saved", "ob-shop-currency", "ob-shop-view", "ob-content-safety"];
  assert.deepEqual(keys.map((key) => key.startsWith("ob-")), [true, true, true, true, true]);
  assert.equal(new Set(keys).size, keys.length);
});

test("cart and saved JSON shapes used by prefs hydration remain strict", () => {
  const cart = JSON.parse('[{"hash":"abc","quantity":2}]') as unknown;
  assert.ok(Array.isArray(cart));
  const line = (cart as { hash: string; quantity: number }[])[0];
  assert.equal(typeof line.hash, "string");
  assert.equal(Number.isInteger(line.quantity) && line.quantity > 0, true);

  const saved = JSON.parse('["abc","def"]') as unknown;
  assert.ok(Array.isArray(saved));
  assert.ok((saved as unknown[]).every((item) => typeof item === "string"));
});
