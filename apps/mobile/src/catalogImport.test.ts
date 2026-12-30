import test from "node:test";
import assert from "node:assert/strict";
import { formatImportPrice, parseMinorAmount, publishableSelected, type ImportSession } from "./catalogImport.ts";

test("formatImportPrice formats fiat, JPY, and sats", () => {
  assert.equal(formatImportPrice(2550, "USD"), "$25.50");
  assert.equal(formatImportPrice(1500, "JPY"), "¥1,500");
  assert.equal(formatImportPrice(45000, "SAT"), "45,000 sats");
});

test("parseMinorAmount converts decimal inputs into minor units", () => {
  assert.equal(parseMinorAmount("12.99", "USD"), 1299);
  assert.equal(parseMinorAmount("$5.50", "USD"), 550);
  assert.equal(parseMinorAmount("500", "JPY"), 500);
  assert.equal(parseMinorAmount("25000", "SAT"), 25000);
  assert.equal(parseMinorAmount("", "USD"), 0);
});

test("publishableSelected only returns selected, valid, unpublished items", () => {
  const baseItem = {
    handle: "a", title: "Item A", description: "", category: "Other", taxonomy: 15,
    kind: "physical" as const, condition: "new", vendor: "", specifics: {},
    price: 1000, compareAt: null, stock: 2, weightG: 100, axes: [], variants: [],
    imageUrls: ["https://cdn.shopify.com/a.jpg"], uploadedHashes: [], giftCard: false,
    stockUnknown: false, stockConfirmed: true, digitalNeedsConfirmation: false, digitalConfirmed: true,
    errors: [], warnings: [], dropped: [], diffKind: "new" as const, diffChanges: [],
    existingListingId: null, selected: true, status: "pending" as const,
    publishedListingId: null, draftId: null, lastError: null, canPublish: true,
  };
  const session: ImportSession = {
    sessionId: "s1", source: "csv:shopify", sourceKind: "shopify-csv", allowedHosts: [],
    consentConfirmed: false,
    defaults: { shipFrom: "United States", currency: "USD", shipping: 500, returnsKind: "store", returnsDays: 30, returnsSellerPays: false, category: "Other", taxonomy: 15 },
    hasRemoteImages: true,
    progress: { total: 3, published: 1, drafts: 0, failed: 0, pending: 2, ready: 1, withErrors: 1 },
    items: [
      baseItem,
      { ...baseItem, handle: "b", status: "published" },
      { ...baseItem, handle: "c", canPublish: false, errors: ["No image"] },
    ],
  };
  assert.deepEqual(publishableSelected(session).map(i => i.handle), ["a"]);
});
