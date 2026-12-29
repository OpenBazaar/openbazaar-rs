import assert from "node:assert/strict";
import test from "node:test";
import {
  deepLinkListing,
  deepLinkStore,
  deepLinkToHash,
  parseStoreDeepLink,
  storefrontUrl,
} from "./deepLink.ts";

const ID = "ab".repeat(32);

test("parses store and listing deep links", () => {
  assert.deepEqual(parseStoreDeepLink(deepLinkStore(ID)), { kind: "store", storeId: ID });
  assert.deepEqual(parseStoreDeepLink(deepLinkListing(ID, "wool-socks")), {
    kind: "listing",
    storeId: ID,
    listing: "wool-socks",
  });
  assert.equal(parseStoreDeepLink("openbazaar://pair?v=2&s=abc"), null);
  assert.equal(parseStoreDeepLink(`openbazaar://store/${"zz".repeat(32)}`), null);
});

test("maps deep links to shop hashes", () => {
  assert.equal(deepLinkToHash({ kind: "store", storeId: ID }), `#/store/${ID}`);
  assert.equal(
    deepLinkToHash({ kind: "listing", storeId: ID, listing: "mug" }),
    `#/store/${ID}/listing/mug`,
  );
});

test("builds clearnet storefront URLs", () => {
  assert.equal(storefrontUrl(ID), `https://shop.openbazaar.org/store/${ID}`);
});
