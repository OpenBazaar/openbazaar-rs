// Built-in testnet4 fixture demo stores and live-first marketplace ordering.
//
// The three demo stores in `crates/protocol/src/fixtures.rs` derive their
// store IDs (x-only secp256k1 public keys) from fixed public labels, so we
// can identify them reliably in both local-node and public/guest mode without
// altering any signed protocol structs.
import type { ListingHeader } from "./catalog.ts";
import type { StoreSummary } from "./records.ts";

/** X-only public keys (store IDs) of the three built-in testnet4 demo stores. */
export const DEMO_STORE_IDS: ReadonlySet<string> = new Set([
  // Marlow Goods ("openbazaar/phase0/fixture/store")
  "2b489bf1506ec6e9fc3d968a519fcaf07ffe0394fdc313b513fc7d0ba4229056",
  // Hale Paper ("openbazaar/testnet4/fixture/store/hale-paper")
  "a2a0eb3bb1161e5d93950cf8fd46c7e1d742416cb746d6fe02944cb3fc208dc6",
  // North Kitchen ("openbazaar/testnet4/fixture/store/north-kitchen")
  "bd5bae884c86680bf9e54ae83137cc88679688a0d0b8c1c65e07419faa88ab84",
]);

/** True when `storeId` is one of the built-in testnet4 demo fixture stores. */
export function isDemoStoreId(storeId: string): boolean {
  return DEMO_STORE_IDS.has(storeId.toLowerCase());
}

/** True when `store` is one of the built-in testnet4 demo fixture stores. */
export function isDemoStore(store: Pick<StoreSummary, "key">): boolean {
  return isDemoStoreId(store.key);
}

/** True when `listing` belongs to a built-in demo fixture store. */
export function isDemoListing(listing: Pick<ListingHeader, "storeId" | "sample">): boolean {
  return listing.sample === true || isDemoStoreId(listing.storeId);
}

/** Comparator putting live (non-demo) items before demo fixtures. */
export function compareLiveFirst(aIsDemo: boolean, bIsDemo: boolean): number {
  return (aIsDemo ? 1 : 0) - (bIsDemo ? 1 : 0);
}

export type SortableListing = Pick<ListingHeader, "storeId" | "sample" | "priceSats" | "listedOn" | "title">;

/** Sort listings with live sellers always above demo fixtures, then by the chosen sort. */
export function sortListingsLiveFirst<T extends SortableListing>(listings: readonly T[], sort: string): T[] {
  return [...listings].sort((a, b) => {
    const liveOrder = compareLiveFirst(isDemoListing(a), isDemoListing(b));
    if (liveOrder !== 0) return liveOrder;
    if (sort === "price-asc") return a.priceSats - b.priceSats;
    if (sort === "price-desc") return b.priceSats - a.priceSats;
    if (sort === "newest") return b.listedOn - a.listedOn;
    return a.title.localeCompare(b.title);
  });
}

/** True when the list contains at least one live listing and at least one demo listing. */
export function hasLiveAndDemoListings(listings: readonly Pick<ListingHeader, "storeId" | "sample">[]): boolean {
  let hasLive = false;
  let hasDemo = false;
  for (const listing of listings) {
    if (isDemoListing(listing)) hasDemo = true;
    else hasLive = true;
    if (hasLive && hasDemo) return true;
  }
  return false;
}
