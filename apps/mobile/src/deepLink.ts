/** Parse and build `openbazaar://` store / listing deep links. Pairing links stay in homeNode/protocol. */

export type StoreDeepLink =
  | { kind: "store"; storeId: string }
  | { kind: "listing"; storeId: string; listing: string };

const STORE_ID = /^[0-9a-f]{64}$/i;

/** `openbazaar://store/<store-id>` */
export function deepLinkStore(storeId: string): string {
  return `openbazaar://store/${storeId.trim().toLowerCase()}`;
}

/** `openbazaar://store/<store-id>/listing/<slug-or-id>` */
export function deepLinkListing(storeId: string, listing: string): string {
  return `openbazaar://store/${storeId.trim().toLowerCase()}/listing/${listing.trim()}`;
}

/** Default clearnet gateway origin for shareable storefront links. */
export const DEFAULT_GATEWAY_ORIGIN = "https://shop.openbazaar.org";

/** Configurable gateway base (localStorage override for power users / self-hosters). */
export function gatewayOrigin(): string {
  try {
    const saved = localStorage.getItem("ob-gateway-origin");
    if (saved && /^https?:\/\//i.test(saved)) return saved.replace(/\/$/, "");
  } catch {
    /* ignore */
  }
  return DEFAULT_GATEWAY_ORIGIN;
}

export function storefrontUrl(storeId: string, origin = gatewayOrigin()): string {
  return `${origin.replace(/\/$/, "")}/store/${storeId.trim().toLowerCase()}`;
}

export function listingStorefrontUrl(storeId: string, listing: string, origin = gatewayOrigin()): string {
  return `${origin.replace(/\/$/, "")}/store/${storeId.trim().toLowerCase()}/listing/${listing.trim()}`;
}

/** Parse store/listing deep links. Returns null for pairing or unknown schemes. */
export function parseStoreDeepLink(text: string): StoreDeepLink | null {
  const trimmed = text.trim();
  const rest = trimmed.replace(/^openbazaar:\/\//i, "").replace(/^openbazaar:/i, "").replace(/^\/+/, "");
  const parts = rest.split("/").filter(Boolean);
  if (parts.length < 2 || parts[0].toLowerCase() !== "store") return null;
  const storeId = parts[1].toLowerCase();
  if (!STORE_ID.test(storeId)) return null;
  if (parts.length === 2) return { kind: "store", storeId };
  if (parts.length >= 4 && parts[2].toLowerCase() === "listing" && parts[3]) {
    const listing = parts[3];
    if (listing.length > 160) return null;
    return { kind: "listing", storeId, listing };
  }
  return null;
}

/** Map a deep link onto the shop hash route used by shopHistory. */
export function deepLinkToHash(link: StoreDeepLink): string {
  if (link.kind === "store") return `#/store/${encodeURIComponent(link.storeId)}`;
  return `#/store/${encodeURIComponent(link.storeId)}/listing/${encodeURIComponent(link.listing)}`;
}
