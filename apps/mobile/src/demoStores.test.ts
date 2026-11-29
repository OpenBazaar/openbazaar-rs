import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  DEMO_STORE_IDS,
  hasLiveAndDemoListings,
  isDemoListing,
  isDemoStore,
  isDemoStoreId,
  sortListingsLiveFirst,
  type SortableListing,
} from "./demoStores.ts";
import { DEFAULT_OPTIONS, filterAndSortStores, type DirectoryStoreFields } from "./storeDirectory.ts";

const MARLOW_ID = "2b489bf1506ec6e9fc3d968a519fcaf07ffe0394fdc313b513fc7d0ba4229056";
const HALE_ID = "a2a0eb3bb1161e5d93950cf8fd46c7e1d742416cb746d6fe02944cb3fc208dc6";
const NORTH_ID = "bd5bae884c86680bf9e54ae83137cc88679688a0d0b8c1c65e07419faa88ab84";
const LIVE_A = "aa".repeat(32);
const LIVE_B = "bb".repeat(32);

function listing(over: Partial<SortableListing> & { title: string; storeId: string }): SortableListing {
  return { priceSats: 10_000, listedOn: 20260501, ...over };
}

function dirStore(key: string, name: string, over: Partial<DirectoryStoreFields> = {}): DirectoryStoreFields {
  return {
    key,
    name,
    tagline: "",
    region: "",
    categories: [],
    listingCount: 1,
    reviewCount: 0,
    reviewAverage: null,
    acceptsLightning: false,
    acceptsXmr: false,
    acceptsZec: false,
    ...over,
  };
}

test("DEMO_STORE_IDS matches every built-in fixture store in catalog.json", () => {
  const catalog = JSON.parse(readFileSync(new URL("./catalog.json", import.meta.url), "utf8")) as {
    stores: { key: string; name: string }[];
  };
  assert.equal(catalog.stores.length, 3);
  for (const store of catalog.stores) {
    assert.equal(isDemoStoreId(store.key), true, `${store.name} should be recognized as a demo store`);
    assert.equal(isDemoStore(store), true);
  }
  assert.equal(DEMO_STORE_IDS.size, 3);
});

test("isDemoStoreId is case-insensitive and false for live store keys", () => {
  assert.equal(isDemoStoreId(MARLOW_ID.toUpperCase()), true);
  assert.equal(isDemoStoreId(HALE_ID), true);
  assert.equal(isDemoStoreId(NORTH_ID), true);
  assert.equal(isDemoStoreId(LIVE_A), false);
  assert.equal(isDemoStoreId(""), false);
});

test("isDemoListing detects demo items by storeId even when sample flag is absent", () => {
  assert.equal(isDemoListing({ storeId: MARLOW_ID }), true);
  assert.equal(isDemoListing({ storeId: HALE_ID, sample: false }), true);
  assert.equal(isDemoListing({ storeId: LIVE_A, sample: true }), true);
  assert.equal(isDemoListing({ storeId: LIVE_A, sample: false }), false);
  assert.equal(isDemoListing({ storeId: LIVE_A }), false);
});

test("sortListingsLiveFirst keeps live listings above demo fixtures for every sort mode", () => {
  const items: SortableListing[] = [
    listing({ title: "Alpha demo", storeId: MARLOW_ID, priceSats: 1_000, listedOn: 20261201 }),
    listing({ title: "Zebra live", storeId: LIVE_A, priceSats: 50_000, listedOn: 20260101 }),
    listing({ title: "Beta demo", storeId: HALE_ID, priceSats: 90_000, listedOn: 20261101 }),
    listing({ title: "Acorn live", storeId: LIVE_B, priceSats: 20_000, listedOn: 20260601 }),
  ];

  assert.deepEqual(
    sortListingsLiveFirst(items, "newest").map((l) => l.title),
    ["Acorn live", "Zebra live", "Alpha demo", "Beta demo"],
  );
  assert.deepEqual(
    sortListingsLiveFirst(items, "price-asc").map((l) => l.title),
    ["Acorn live", "Zebra live", "Alpha demo", "Beta demo"],
  );
  assert.deepEqual(
    sortListingsLiveFirst(items, "price-desc").map((l) => l.title),
    ["Zebra live", "Acorn live", "Beta demo", "Alpha demo"],
  );
  assert.deepEqual(
    sortListingsLiveFirst(items, "name").map((l) => l.title),
    ["Acorn live", "Zebra live", "Alpha demo", "Beta demo"],
  );
});

test("hasLiveAndDemoListings is true only when both live and demo listings exist", () => {
  assert.equal(hasLiveAndDemoListings([]), false);
  assert.equal(hasLiveAndDemoListings([{ storeId: MARLOW_ID }, { storeId: NORTH_ID }]), false);
  assert.equal(hasLiveAndDemoListings([{ storeId: LIVE_A }, { storeId: LIVE_B }]), false);
  assert.equal(hasLiveAndDemoListings([{ storeId: MARLOW_ID }, { storeId: LIVE_A }]), true);
});

test("filterAndSortStores sorts live stores above demo fixture stores in every sort mode", () => {
  const stores = [
    dirStore(MARLOW_ID, "Marlow Goods", { listingCount: 12, reviewCount: 10, reviewAverage: 4.9 }),
    dirStore(HALE_ID, "Hale Paper", { listingCount: 13, reviewCount: 5, reviewAverage: 4.7 }),
    dirStore(LIVE_A, "Railway Trial Ceramics", { listingCount: 1, reviewCount: 0, reviewAverage: null }),
    dirStore(LIVE_B, "Cedar Studio", { listingCount: 3, reviewCount: 2, reviewAverage: 4.5 }),
  ];
  const base = { ...DEFAULT_OPTIONS, followedIds: new Set<string>() };

  assert.deepEqual(
    filterAndSortStores(stores, { ...base, sort: "listings" }).map((s) => s.name),
    ["Cedar Studio", "Railway Trial Ceramics", "Hale Paper", "Marlow Goods"],
  );
  assert.deepEqual(
    filterAndSortStores(stores, { ...base, sort: "rating" }).map((s) => s.name),
    ["Cedar Studio", "Railway Trial Ceramics", "Marlow Goods", "Hale Paper"],
  );
  assert.deepEqual(
    filterAndSortStores(stores, { ...base, sort: "name" }).map((s) => s.name),
    ["Cedar Studio", "Railway Trial Ceramics", "Hale Paper", "Marlow Goods"],
  );
});
