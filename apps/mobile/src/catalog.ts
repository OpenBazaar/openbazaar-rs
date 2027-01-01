import { verifiedListings, verifiedStore, type StoreSummary } from "./records.ts";
import { configureRestoreProbe, fetchDuringRestore, restoreRestartState } from "./restoreRestart.ts";
import type { LabelerLabel } from "./safety/filter";
import { hasSession, homeFetch, servedByHomeNode, servedByLocalShop, signedFetch, targetPrefix } from "./homeNode/transport.ts";
import { lnBlockedReason, lnCatalogNetwork, lnStoreKeys, parseLnInvoice, type LnInvoice, type LnNetwork } from "./lightning.ts";
import { xmrCatalogEscrow, xmrCatalogNetwork, type XmrNetwork } from "./xmr.ts";
import { parseCoins } from "./coins.ts";
import { parseShipmentTracking, type ShipmentTracking } from "./shipment.ts";
import { parseMessages, type OrderMessage } from "./messages.ts";
import { parseReturnCase, parseReturnPolicy, type ReturnCase } from "./returnCase.ts";
import { parseDisputeFee, parseFeeKind, type DisputeFee, type FeeKind } from "./disputeFee.ts";

// The shop dials only this origin. A query parameter, settings field, seed,
// peer, or vendor address cannot point it anywhere else. Paired requests send
// the node's pairing token as X-Ob-Pair. The desktop app starts its own node
// on a free loopback port and sets __OB_NODE_ORIGIN__ and __OB_PAIR_TOKEN__
// before this script runs; only a 127.0.0.1 origin is taken. In a browser the
// node gives the token for a one-time code, or a loopback local-shop page
// signs in with a cookie from POST /browser-session.
// A page served by a home node to a remote browser talks only to that origin
// and signs each request with its device key (src/homeNode/transport.ts).
// A page served by this machine's node (`ob-local-shop`), or from the
// node's configured shop origin by another server on this machine, relies
// on the short-lived localhost cookie the node mints for loopback pages.
// It does not receive the pairing token.
const DESKTOP_NODE_ORIGIN = (globalThis as { __OB_NODE_ORIGIN__?: unknown }).__OB_NODE_ORIGIN__;
export const NODE_ORIGIN = servedByHomeNode()
  ? location.origin
  : typeof DESKTOP_NODE_ORIGIN === "string" && /^http:\/\/127\.0\.0\.1:\d{1,5}$/.test(DESKTOP_NODE_ORIGIN)
    ? DESKTOP_NODE_ORIGIN
    : servedByLocalShop()
      ? location.origin
      : "http://127.0.0.1:8787";

export const OFFLINE_MESSAGE =
  "The shop cannot be reached because your node is offline.";

const PAIR_HEADER = "X-Ob-Pair";
const TOKEN_PATTERN = /^[0-9a-fA-F]{64}$/;
const DESKTOP_TOKEN = (globalThis as { __OB_PAIR_TOKEN__?: unknown }).__OB_PAIR_TOKEN__;
const TOKEN_KEY = `ob-pair:${NODE_ORIGIN}`;

export class NodeOfflineError extends Error {
  constructor() {
    super(OFFLINE_MESSAGE);
    this.name = "NodeOfflineError";
  }
}

export type ListingKind = "physical" | "digital";

/** The vendor's signed self-label. "unrated" means the record predates labels. */
export type ContentRating = "general" | "sensitive" | "adult" | "unrated";

export type ListingHeader = {
  hash: string;
  storeId: string;
  title: string;
  category: string;
  priceSats: number;
  shipFrom: string;
  kind: ListingKind;
  acceptsModerator: boolean;
  /** Monero is on at this node and the store's signed record takes it. */
  acceptsXmr: boolean;
  /** Lightning runs at this node and the store's signed record takes it. */
  acceptsLightning: boolean;
  /** Zcash is on at this node and the store's signed record takes it. */
  acceptsZec: boolean;
  /** Bitcoin is on at this node and the store's signed record takes it. Missing means yes. */
  acceptsBtc?: boolean;
  description?: string;
  seller: string;
  stock: number;
  listedOn: number;
  product: string;
  shippingSats: number;
  freeOverSats: number;
  contentRating: ContentRating;
  contentTags: string[];
  /** True when the seller is one of the built-in sample stores. */
  sample?: boolean;
  /** Set on listings a seller made in the app (signed version 6). */
  listingId: string | null;
  /** SHA-256 hashes of the listing's images, served at `/media/{hash}`. */
  images: string[];
  /** The seller's fiat price; `priceSats` is that price at the rate the day it was signed. */
  price: import("./records.ts").FiatPrice | null;
  /** Version 7 terms; absent or null on older listings. */
  commerce?: import("./commerce.ts").Commerce | null;
};

export type Moderator = {
  name: string;
  id: string;
};

export type ShopCatalog = {
  /** The first store, with the strictest rating of all stores. */
  store: {
    id: string;
    name: string;
    region: string;
    contentRating: ContentRating;
  };
  /** Every store whose signed record verified. */
  stores: StoreSummary[];
  moderator: Moderator | null;
  /** Only listings whose signed record verified and whose store is in `stores`. */
  listings: ListingHeader[];
  /** Listings dropped because their record was missing, did not verify, or named an unknown store. */
  rejected: number;
  /** Why this node refuses Lightning (mainnet), or `null`. No listing takes it then. */
  lightningBlocked: string | null;
  /** The network this node's Lightning runs on (Mutinynet `signet` on test builds). */
  lightningNetwork?: LnNetwork | null;
  /** The Monero network this node pays on (`stagenet` on test builds). */
  xmrNetwork?: XmrNetwork | null;
  /** Whether Monero 2-of-3 moderated escrow is enabled on this node (stagenet/testnet4 only). */
  xmrEscrow?: boolean;
  /** Coins this node uses. Missing means every coin stays on. */
  coins?: import("./coins.ts").CoinFlags;
};

export type ShipTo = {
  name: string;
  street: string;
  city: string;
  region: string;
  postalCode: string;
};

export type CheckoutLine = {
  listingHash: string;
  quantity: number;
  /** A version 7 listing's variant id. */
  variant?: string;
};

export type CheckoutRequest = {
  listingHash?: string;
  quantity?: number;
  lines?: CheckoutLine[];
  settlement: "direct" | "escrow";
  shipTo?: ShipTo & { street2?: string; country?: string };
  deliveryNote?: string;
  addressId?: string;
  addressLabel?: string;
};

export type SavedAddress = {
  id: string;
  label: string;
  name: string;
  street: string;
  street2: string;
  city: string;
  region: string;
  postalCode: string;
  country: string;
  default: boolean;
};

export type AddressInput = {
  label: string;
  name: string;
  street: string;
  street2?: string;
  city: string;
  region: string;
  postalCode: string;
  country: string;
  default?: boolean;
};

export type BuyerLine = {
  listingHash: string;
  title: string;
  quantity: number;
  priceSats: number;
  /** "Navy / M" for a variant. */
  variantLabel?: string;
};

export type NetworkName = "testnet4" | "mainnet";
export type OrderTracking = {
  network: NetworkName | null;
  receivedSats: number;
  confirmations: number;
  txids: string[];
  payTxid: string | null;
  paying: boolean;
  payError: string | null;
};

export type BuyerOrder = OrderTracking & {
  id: string;
  checkoutId: string;
  created: number;
  seller: string;
  storeId: string;
  lines: BuyerLine[];
  itemsSats: number;
  shippingSats: number;
  totalSats: number;
  settlement: "direct" | "escrow";
  addressLabel: string;
  status: string;
  payment: DirectPayment | null;
  escrow: EscrowReceipt | null;
  /** An order to a store on another node: delivery and the seller's replies. */
  remote: RemoteOrder | null;
};

export type Fulfillment = { carrier: string; tracking: string; note: string; content: string };

export type RemoteOrder = {
  delivered: boolean;
  error: string | null;
  reason: string | null;
  sellerSawPayment: boolean;
  sellerCompleted: boolean;
  fulfillment: Fulfillment | null;
  tracking: ShipmentTracking | null;
  messages: OrderMessage[];
  /** The return policy this order was sold under, when a return is allowed. */
  returnPolicy: string;
  returnCase: ReturnCase | null;
  /** The seller sold out before this order was paid, and owes a refund. */
  oversold: boolean;
  /** Signed receipts kept for reviewing this order. */
  receipts: number;
  /** The buyer's review of this order, waiting to publish or published. */
  review: OrderReview | null;
};

export type OrderReview = { rating: number; text: string; published: boolean; sendAfter: number; writtenOn: number | null };

export type MoneroPaymentFields = {
  network: "stagenet" | "mainnet";
  subaddress: string;
  uri: string;
  amountPiconero: string;
  receivedPiconero: string;
  overpaidPiconero: string;
  confirmationsNeeded: number;
};

/** A Zcash order: a shielded address whose payment lands in Ironwood. */
export type ZcashPaymentFields = {
  network: "testnet" | "mainnet";
  address: string;
  uri: string;
  amountZatoshi: string;
  receivedZatoshi: string;
  overpaidZatoshi: string;
  confirmationsNeeded: number;
  /** Unix seconds when the quote lapses. `null` on an order placed before quotes expired. */
  expiresAt: number | null;
  /** The node let the quote lapse. It records what arrives but does not mark the order paid. */
  expired: boolean;
  /** The node saw the full amount before the quote lapsed. Such an order never lapses, even if a reorg drops the payment. */
  seenInTime: boolean;
  /** The price of 1 ZEC in sats that fixed the amount: the seller's node's rate for a store on another node. */
  satsPerZec: number | null;
};

export type DirectPayment = {
  rail: "btc" | "xmr" | "zec";
  address: string;
  amountSats: number | null;
  network: NetworkName | null;
  silentPaymentCode: string;
  lightning: string;
  onchain: string;
  /** The order's BOLT 11 invoice when it is paid over Lightning. */
  ln: LnInvoice | null;
  monero: MoneroPaymentFields | null;
  zcash: ZcashPaymentFields | null;
};

export type EscrowReceipt = {
  rail?: "btc" | "xmr";
  stage?: string;
  fundingSats: number;
  fundingPiconero?: string;
  fundingXmr?: string;
  timeoutHeight: number;
  address: string;
  outpoint: string;
  signaturesRequired: number;
  warning?: string;
  winner?: "buyer" | "vendor";
  fundingTxid?: string;
  releaseTxid?: string;
  settlementTxid?: string;
  /** The fee in the chosen moderator's signed record, in sats. */
  moderatorFeeSats?: number;
  /** `filing`: paid by whoever opens a dispute. `ruling`: out of the escrow, on escrows from before filing fees. */
  feeKind?: FeeKind;
  /** This buyer's own filing fee, once it has opened a dispute. */
  disputeFee?: DisputeFee | null;
  /** The moderator the buyer chose. The key is who it is; the name is a label. Absent on older orders. */
  moderator?: { id: string; name: string; builtIn: boolean };
};

export type SellerOrder = OrderTracking & {
  orderId: string;
  seller: string;
  shipFrom: string;
  lines: BuyerLine[];
  itemsSats: number;
  shippingSats: number;
  totalSats: number;
  settlement: "direct" | "escrow";
  addressLabel: string;
  status: string;
  payment: DirectPayment | null;
  escrow: EscrowReceipt | null;
};

export type CheckoutReceipt = {
  checkoutId: string;
  itemsSats: number;
  shippingSats: number;
  totalSats: number;
  orders: SellerOrder[];
};

export type OrderReceipt = {
  letterId: string;
  title: string;
  quantity: number;
  priceSats: number;
  totalSats: number;
  settlement: "direct" | "escrow";
  sealed: boolean;
  storeName: string;
  orderId: string;
  seller: string;
  addressLabel: string;
  lines: BuyerLine[];
  payment: DirectPayment | null;
  escrow: EscrowReceipt | null;
};

export async function fetchCatalog(): Promise<ShopCatalog> {
  const response = await request("/catalog");
  return parseCatalog(await readJson(response));
}

/** Lightweight fingerprint so the UI can refresh only when the catalog changes. */
export async function fetchCatalogRevision(): Promise<string> {
  const raw = await openJson("/catalog/revision");
  if (!raw || typeof raw !== "object") return "";
  const revision = (raw as { revision?: unknown }).revision;
  return typeof revision === "string" ? revision : "";
}

export async function paired(path: string, init?: RequestInit): Promise<unknown> {
  const response = await pairedResponse(path, init);
  if (init?.method === "DELETE") {
    return readJson(response);
  }
  return readJson(response);
}

/// A request only the paired client may make, as the raw response.
export async function pairedResponse(path: string, init?: RequestInit): Promise<Response> {
  const token = await pairingToken(fromClick(init));
  return request(path, {
    ...init,
    headers: {
      ...(init?.headers ?? {}),
      [PAIR_HEADER]: token,
    },
  });
}

/// JSON from a route that does not need a pairing cookie, such as `/network`.
export async function openJson(path: string): Promise<unknown> {
  return readJson(await request(path));
}

/// A paired request to this app's own node, even while a home node is the target.
export async function ownNodeJson(path: string, init?: RequestInit): Promise<unknown> {
  if (!hasNodeHost()) {
    throw new NodeOfflineError();
  }
  const token = await pairingToken(fromClick(init));
  let response: Response;
  try {
    response = await fetchDuringRestore(init ?? {}, () => fetch(`${NODE_ORIGIN}${path}`, { cache: "no-store", credentials: "include", ...init, headers: { ...(init?.headers ?? {}), [PAIR_HEADER]: token } }), !servedByHomeNode() && !homeFetch());
  } catch {
    throw new NodeOfflineError();
  }
  if (!response.ok) {
    const { message, code, retryAfterSecs } = await errorDetail(response);
    throw new NodeApiError(response.status, message, code, retryAfterSecs);
  }
  return readJson(response);
}

/// `GET` a paired JSON endpoint.
export async function pairedJson(path: string): Promise<unknown> {
  return paired(path);
}

export async function fetchAddresses(): Promise<SavedAddress[]> {
  const body = recordOf(await paired("/addresses"), "The address book could not be read.");
  if (!Array.isArray(body.addresses)) {
    return [];
  }
  return body.addresses.map(parseAddress);
}

export async function createAddress(input: AddressInput): Promise<SavedAddress> {
  return parseAddress(await paired("/addresses", { method: "POST", body: JSON.stringify(input), headers: { "Content-Type": "application/json" } }));
}

export async function updateAddress(id: string, input: AddressInput): Promise<SavedAddress> {
  return parseAddress(
    await paired(`/addresses/${id}`, {
      method: "PUT",
      body: JSON.stringify(input),
      headers: { "Content-Type": "application/json" },
    }),
  );
}

export async function deleteAddress(id: string): Promise<void> {
  await paired(`/addresses/${id}`, { method: "DELETE" });
}

export async function fetchOrders(): Promise<BuyerOrder[]> {
  const body = recordOf(await paired("/orders"), "The orders could not be read.");
  if (!Array.isArray(body.orders)) {
    return [];
  }
  return body.orders.map(parseBuyerOrder);
}

export async function fetchOrder(id: string): Promise<BuyerOrder> {
  return parseBuyerOrder(await paired(`/orders/${id}`));
}

export async function placeCheckout(order: {
  addressId?: string;
  addressLabel?: string;
  shipTo?: ShipTo & { street2?: string; country?: string };
  deliveryNote?: string;
  packages: { settlement: "direct" | "escrow"; moderator?: string; rail?: "btc" | "xmr" | "ln" | "zec"; lines: CheckoutLine[]; service?: number | "pickup"; coupon?: string }[];
}): Promise<CheckoutReceipt> {
  const token = await pairingToken(true);
  const response = await request("/checkout", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      [PAIR_HEADER]: token,
    },
    body: JSON.stringify(order),
  });
  return parseCheckout(await readJson(response));
}

export async function placeOrder(order: CheckoutRequest): Promise<OrderReceipt> {
  const token = await pairingToken(true);
  const response = await request("/orders", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      [PAIR_HEADER]: token,
    },
    body: JSON.stringify(order),
  });
  return parseReceipt(await readJson(response));
}

/// Sign a store or one of its listings again with a new self-label.
/// A listing gets a new hash; the returned catalog already carries it.
/// `storeKey` picks the store when `target` is "store"; without it, the first store.
export async function setContentLabel(label: {
  target: "store" | string;
  storeKey?: string;
  rating: Exclude<ContentRating, "unrated">;
  tags: string[];
}): Promise<{ hash: string | null; catalog: ShopCatalog }> {
  const body = recordOf(
    await paired("/content-labels", { method: "POST", body: JSON.stringify(label), headers: { "Content-Type": "application/json" } }),
    "The label could not be saved.",
  );
  return { hash: typeof body.hash === "string" ? body.hash : null, catalog: parseCatalog(body.catalog) };
}

export type FollowedLabeler = { key: string; url: string | null; name: string | null; sequence: number | null; error: string | null };
export type LabelerState = { labelers: FollowedLabeler[]; samples: { key: string; name: string }[]; labels: LabelerLabel[] };

/// Labelers this node follows and their verified labels. Only the paired client sees the list.
export async function fetchLabelers(): Promise<LabelerState> {
  return parseLabelers(await paired("/labelers"));
}

export async function setLabelers(labelers: { key: string; url?: string | null }[]): Promise<LabelerState> {
  return parseLabelers(
    await paired("/labelers", { method: "PUT", body: JSON.stringify({ labelers }), headers: { "Content-Type": "application/json" } }),
  );
}

function parseLabelers(value: unknown): LabelerState {
  const body = recordOf(value, "The labelers could not be read.");
  const list = (items: unknown) => (Array.isArray(items) ? items.filter((item): item is Record<string, unknown> => !!item && typeof item === "object") : []);
  const text = (item: unknown) => (typeof item === "string" ? item : null);
  return {
    labelers: list(body.labelers).map((item) => ({
      key: text(item.key) ?? "",
      url: text(item.url),
      name: text(item.name),
      sequence: typeof item.sequence === "number" ? item.sequence : null,
      error: text(item.error),
    })),
    samples: list(body.samples).map((item) => ({ key: text(item.key) ?? "", name: text(item.name) ?? "" })),
    labels: list(body.labels).flatMap((item): LabelerLabel[] => {
      const rating = item.rating;
      const targetKind = item.targetKind;
      if ((rating !== "general" && rating !== "sensitive" && rating !== "adult") || (targetKind !== "listing" && targetKind !== "store")) return [];
      return [{
        labeler: text(item.labeler) ?? "",
        labelerName: text(item.labelerName) ?? "a labeler",
        targetKind,
        target: text(item.target) ?? "",
        rating,
        tags: Array.isArray(item.tags) ? item.tags.filter((tag): tag is string => typeof tag === "string") : [],
        reason: text(item.reason) ?? "",
      }];
    }),
  };
}

let pairing: Promise<string> | null = null;

let localShopSession: Promise<boolean> | null = null;

/// The shop needs a pairing code and no dialog is open: a page load found no
/// token, or the user closed the dialog. Loading a page never opens the dialog;
/// a click that changes something does, and so does `pairShop`.
let awaitingCode = false;

const awaitingListeners = new Set<() => void>();

export function shopAwaitingCode(): boolean {
  return awaitingCode;
}

/// Runs when that changes, so the shop can offer the dialog.
export function onShopAwaitingCode(listener: () => void): () => void {
  awaitingListeners.add(listener);
  return () => awaitingListeners.delete(listener);
}

function setAwaitingCode(awaiting: boolean): void {
  if (awaitingCode === awaiting) return;
  awaitingCode = awaiting;
  for (const listener of awaitingListeners) listener();
}

/// A request that changes something comes from a click. A read may be a page loading or a poll.
function fromClick(init?: RequestInit): boolean {
  return !!init?.method && init.method.toUpperCase() !== "GET";
}

const NOT_PAIRED = "The shop is not paired with this node.";

/// The browser still needs a pairing code. This is the ask, not a finished failure.
export class ShopPairingNeeded extends Error {
  constructor() {
    super("Type the pairing code from your node.");
    this.name = "ShopPairingNeeded";
  }
}

const pairedListeners = new Set<() => void>();

/// Runs after a pairing code is accepted, so images can load.
export function afterShopPair(listener: () => void): () => void {
  pairedListeners.add(listener);
  return () => pairedListeners.delete(listener);
}

function notePaired(): void {
  for (const listener of pairedListeners) listener();
}

/// The page's dialog for the pairing code. It calls `trade` with what the user
/// typed; `trade` rejects with the node's reason so the dialog can ask again.
/// Resolves true once a code is accepted and false when the user closes it.
export type PairingAsk = (trade: (code: string) => Promise<void>) => Promise<boolean>;

let pairingAsk: PairingAsk | null = null;

/// The shop registers its dialog here. Without one there is nowhere to type a code.
export function showPairingWith(ask: PairingAsk): () => void {
  pairingAsk = ask;
  return () => {
    if (pairingAsk === ask) pairingAsk = null;
  };
}

/// A missing cookie or a dismissed prompt. The server uses the same sentence.
export function shopPairingMessage(message: string): boolean {
  return message === NOT_PAIRED || message === new ShopPairingNeeded().message;
}

const PAIR_CODE_PATTERN = /^[ABCDEFGHJKMNPQRSTVWXYZ23456789]{4}-[ABCDEFGHJKMNPQRSTVWXYZ23456789]{4}$/;

function isLoopbackHost(host: string): boolean {
  return host === "127.0.0.1" || host === "localhost" || host === "[::1]" || host === "::1";
}

/// This page was loaded from a loopback name, so it runs on the same machine
/// as the node it calls. The page may be served by the node itself
/// (`ob-local-shop`) or by another local server (the web dev server, a static
/// preview). Only the node decides what that is worth: it mints a session
/// solely for its configured shop origin on a loopback connection.
export function onLoopbackPage(): boolean {
  if (servedByHomeNode() || typeof location === "undefined") return false;
  if (location.protocol && location.protocol !== "http:") return false;
  return isLoopbackHost(location.hostname.toLowerCase());
}

/// True when this page has a local or signed-in node to dial. A bare remote
/// page (such as a store `.onion` or public `https:` page without a home-node
/// or local-shop marker) and a signed-out home-node page must never probe
/// `127.0.0.1:8787` (which trips Tor Browser NoScript `<LAN>` blocks) or ask
/// for a pairing code.
export function hasNodeHost(): boolean {
  if (homeFetch()) return true;
  if (typeof DESKTOP_NODE_ORIGIN === "string" && /^http:\/\/127\.0\.0\.1:\d{1,5}$/.test(DESKTOP_NODE_ORIGIN)) return true;
  if (servedByHomeNode()) return hasSession();
  if (servedByLocalShop()) return true;
  if (typeof location === "undefined" || !location.hostname) return true;
  return onLoopbackPage();
}

/// The shop page is this machine's node, opened at a loopback name.
export function onThisComputer(): boolean {
  if (typeof location === "undefined") return false;
  if (servedByLocalShop()) return isLoopbackHost(location.hostname.toLowerCase());
  return onLoopbackPage();
}

/// Same-origin `/browser/{ticket}` from a mint body. The node always names
/// `127.0.0.1`; the page keeps the host the user already opened.
export function browserTicketPath(body: string, origin: string): string | null {
  const ticket = body.trim().split("/browser/").pop() ?? "";
  if (ticket.length !== 64 || ![...ticket].every(ch => /[0-9a-fA-F]/.test(ch))) return null;
  return `${origin.replace(/\/$/, "")}/browser/${ticket}`;
}

/// A paired shop mints a one-time code for another browser. Never the pairing token.
export async function mintBrowserPairingCode(): Promise<string> {
  const value = recordOf(
    await paired("/pair", { method: "POST", body: "{}", headers: { "Content-Type": "application/json" } }),
    "A pairing code could not be made.",
  );
  if (typeof value.token === "string") {
    throw new Error("A pairing code could not be made.");
  }
  const code = value.code;
  if (typeof code !== "string" || !PAIR_CODE_PATTERN.test(code)) {
    throw new Error("A pairing code could not be made.");
  }
  return code;
}

/// The localhost cookie is enough. The pairing token stays out of this page
/// until that cookie is gone and the user types a new code.
function localShopSignedIn(): Promise<boolean> {
  if (!localShopSession) {
    localShopSession = fetch(`${NODE_ORIGIN}/browser-session`, { cache: "no-store", credentials: "include" })
      .then((response) => response.ok)
      .catch(() => false);
  }
  return localShopSession;
}

/// Sign this page in with the localhost cookie, minting one when the node
/// offers it to this page's origin. A localhost shop should not have to
/// pair, so this runs silently; it resolves false when the node refuses
/// (another origin, a forwarded connection) and the pairing code remains.
async function ensureLoopbackSession(): Promise<boolean> {
  if (await localShopSignedIn()) return true;
  try {
    const minted = await fetch(`${NODE_ORIGIN}/browser-session`, { method: "POST", cache: "no-store", credentials: "include" });
    if (!minted.ok) return false;
    const origin = servedByLocalShop() && typeof location !== "undefined" ? location.origin : NODE_ORIGIN;
    const path = browserTicketPath(await minted.text(), origin);
    if (!path) return false;
    // Opening the one-time path sets the cookie; there is no need to leave
    // this page, whose server is not the node when a preview serves it.
    await fetch(path, { cache: "no-store", credentials: "include" });
  } catch {
    return false;
  }
  resetLocalShopSession();
  return localShopSignedIn();
}

function resetLocalShopSession(): void {
  localShopSession = null;
}

/// `ask` opens the pairing dialog when there is no token. Without it the
/// request fails with `ShopPairingNeeded` and the shop shows its banner.
async function pairingToken(ask: boolean): Promise<string> {
  if (servedByHomeNode() || homeFetch()) {
    return "";
  }
  if (!hasNodeHost()) {
    throw new NodeOfflineError();
  }
  if (typeof DESKTOP_TOKEN === "string" && TOKEN_PATTERN.test(DESKTOP_TOKEN)) {
    return DESKTOP_TOKEN;
  }
  if ((servedByLocalShop() || onLoopbackPage()) && (await ensureLoopbackSession())) {
    return "";
  }
  const stored = tokenStore()?.getItem(TOKEN_KEY);
  if (stored && TOKEN_PATTERN.test(stored)) {
    return stored;
  }
  // A dialog that is already open answers for every request. A page with no
  // dialog (the phone app, a test) keeps the old path and its own message.
  if (!ask && !pairing && pairingAsk) {
    setAwaitingCode(true);
    throw new ShopPairingNeeded();
  }
  return pairOnce();
}

/// The dialog does not block the page the way `prompt()` did, so every request
/// that needs a code while it is open waits on the same ask.
function pairOnce(): Promise<string> {
  pairing ??= pairWithCode().finally(() => {
    pairing = null;
  });
  return pairing;
}

/// Open the pairing dialog. The banner and the pages' own buttons call this.
export async function pairShop(): Promise<void> {
  resetLocalShopSession();
  forgetToken();
  await pairOnce();
}

function tokenStore(): Storage | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

function forgetToken(): void {
  tokenStore()?.removeItem(TOKEN_KEY);
}

/// Ask the node to print a code, then trade the code the user types for the token.
/// On this machine's local shop, Continue mints the same one-time path `open-shop.sh` uses.
async function pairWithCode(): Promise<string> {
  return onThisComputer() ? pairHere() : pairByTypedCode();
}

async function pairHere(): Promise<string> {
  const ask = pairingAsk;
  if (!ask) {
    throw new Error("Open the shop in a browser to pair it with your node.");
  }
  let token = "";
  setAwaitingCode(false);
  const paired = await ask(async (code) => {
    if (code.trim()) {
      token = await tradeTypedCode(code);
      return;
    }
    await openLoopbackSession();
  });
  if (!paired) {
    setAwaitingCode(true);
    throw new ShopPairingNeeded();
  }
  if (token) tokenStore()?.setItem(TOKEN_KEY, token);
  resetLocalShopSession();
  notePaired();
  return token;
}

async function openLoopbackSession(): Promise<void> {
  // A page another local server serves signs in where it is; only a page
  // the node itself served follows the one-time path back to `/`.
  if (!servedByLocalShop()) {
    resetLocalShopSession();
    if (await ensureLoopbackSession()) return;
    throw new Error("Type the pairing code from your node.");
  }
  let response: Response;
  try {
    response = await fetch(`${NODE_ORIGIN}/browser-session`, { method: "POST", cache: "no-store" });
  } catch {
    throw new NodeOfflineError();
  }
  if (!response.ok) {
    throw new Error("Type the pairing code from your node.");
  }
  const origin = typeof location === "undefined" ? NODE_ORIGIN : location.origin;
  const path = browserTicketPath(await response.text(), origin);
  if (!path) {
    throw new Error("The shop could not start a session on this computer.");
  }
  if (typeof location !== "undefined" && typeof location.assign === "function") {
    location.assign(path);
  }
}

async function pairByTypedCode(): Promise<string> {
  const asked = await postPair({});
  if (asked.status === 403) {
    throw new Error(asked.error ?? "This node does not pair browser shops.");
  }
  const ask = pairingAsk;
  if (!ask) {
    throw new Error("Open the shop in a browser to pair it with your node.");
  }
  let token = "";
  setAwaitingCode(false);
  const paired = await ask(async (code) => {
    token = await tradeTypedCode(code);
  });
  if (!paired) {
    setAwaitingCode(true);
    throw new ShopPairingNeeded();
  }
  tokenStore()?.setItem(TOKEN_KEY, token);
  resetLocalShopSession();
  notePaired();
  return token;
}

async function tradeTypedCode(code: string): Promise<string> {
  const traded = await postPair({ code });
  if (typeof traded.token !== "string" || !TOKEN_PATTERN.test(traded.token)) {
    throw new Error(traded.error ?? "That pairing code is wrong or has expired.");
  }
  return traded.token;
}

async function postPair(body: { code?: string }): Promise<{ status: number; token?: unknown; error?: string }> {
  if (!hasNodeHost()) {
    throw new NodeOfflineError();
  }
  let response: Response;
  try {
    response = await fetch(`${NODE_ORIGIN}/pair`, {
      method: "POST",
      cache: "no-store",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
  } catch {
    throw new NodeOfflineError();
  }
  const value = recordOf(await readJson(response), OFFLINE_MESSAGE);
  return {
    status: response.status,
    token: value.token,
    error: typeof value.error === "string" ? value.error : undefined,
  };
}

export type CurrencyCode = "USD" | "EUR" | "GBP" | "JPY";

export type RateTable = Partial<Record<CurrencyCode, number>>;

const CURRENCIES: readonly CurrencyCode[] = ["USD", "EUR", "GBP", "JPY"];

/// Bitcoin prices for the estimate beside a listing. A failure here is not
/// the shop being offline: the bitcoin amount still stands on its own.
export async function fetchRates(): Promise<RateTable> {
  if (!hasNodeHost()) return {};
  try {
    const response = await nodeFetch("/rates", { cache: "no-store" });
    if (!response.ok) {
      return {};
    }
    return parseRates(await response.json());
  } catch {
    return {};
  }
}

function parseRates(value: unknown): RateTable {
  if (!value || typeof value !== "object") {
    return {};
  }
  const currencies = (value as { currencies?: unknown }).currencies;
  if (!currencies || typeof currencies !== "object") {
    return {};
  }
  const record = currencies as Record<string, unknown>;
  const rates: RateTable = {};
  for (const code of CURRENCIES) {
    const price = record[code];
    if (typeof price === "number" && Number.isFinite(price) && price > 0) {
      rates[code] = price;
    }
  }
  return rates;
}

export class NodeApiError extends Error {
  readonly status: number;
  readonly code?: string;
  readonly retryAfterSecs?: number;
  constructor(status: number, message: string, code?: string, retryAfterSecs?: number) {
    super(message);
    this.name = "NodeApiError";
    this.status = status;
    this.code = code;
    this.retryAfterSecs = retryAfterSecs;
  }
}

configureRestoreProbe(async () => {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), 5000);
  try {
    const token = await pairingToken(false);
    const get = (credential: string) => fetch(NODE_ORIGIN + "/wallet/restore", {
      cache: "no-store",
      credentials: "include",
      headers: { [PAIR_HEADER]: credential },
      signal: controller.signal,
    });
    let response = await get(token);
    // Restarting the node drops localhost cookie sessions. Re-establish ours
    // without asking the user for a code.
    if ((response.status === 401 || response.status === 403) && (servedByLocalShop() || onLoopbackPage())) {
      resetLocalShopSession();
      if (await ensureLoopbackSession()) response = await get("");
    }
    if (response.status === 401 || response.status === 403) {
      // The node answers again, but this page's session ended with the old
      // process. Reload so the page can sign in to the restored node.
      const state = restoreRestartState();
      if (state === "restarting" || state === "timedout") return { pending: false };
    }
    if (!response.ok) throw new Error("The restore status is not available.");
    const body = await response.json() as { pending?: unknown };
    if (typeof body.pending !== "boolean") throw new Error("The restore status is unreadable.");
    return { pending: body.pending };
  } finally {
    clearTimeout(timer);
  }
});

function ownNodeTarget(): boolean {
  return !servedByHomeNode() && !homeFetch() && !targetPrefix();
}

// The proxy to a home node is paired even for endpoints that are open locally.
function nodeFetch(path: string, init: RequestInit): Promise<Response> {
  if (!ownNodeTarget()) return rawNodeFetch(path, init);
  return fetchDuringRestore(init, () => rawNodeFetch(path, init), true);
}

async function rawNodeFetch(path: string, init: RequestInit): Promise<Response> {
  if (servedByHomeNode()) return signedFetch(path, init);
  const native = homeFetch();
  if (native) return native(path, init);
  if (!hasNodeHost()) throw new NodeOfflineError();
  const prefix = targetPrefix();
  // The localhost session cookie crosses ports (shop page to node), so it
  // must be asked for; same-origin and token requests are unaffected.
  if (!prefix) return fetch(`${NODE_ORIGIN}${path}`, { credentials: "include", ...init });
  const headers = new Headers(init.headers);
  headers.set(PAIR_HEADER, await pairingToken(fromClick(init)));
  return fetch(`${NODE_ORIGIN}${prefix}${path}`, { credentials: "include", ...init, headers });
}

async function request(path: string, init?: RequestInit, allowPair = true): Promise<Response> {
  let response: Response;
  try {
    response = await nodeFetch(path, { cache: "no-store", ...init });
  } catch (error) {
    if (error instanceof ShopPairingNeeded) throw error;
    throw new NodeOfflineError();
  }
  if (response.ok) return response;
  const { message, code, retryAfterSecs } = await errorDetail(response);
  if (response.status === 401 || response.status === 403) {
    forgetToken();
    resetLocalShopSession();
    // A restarted node drops the localhost cookie. A click asks for a code and
    // tries once more; a page that was only loading shows the banner.
    if (allowPair && (servedByLocalShop() || onLoopbackPage()) && message === NOT_PAIRED) {
      if (fromClick(init)) {
        const token = await pairOnce();
        const headers = new Headers(init?.headers);
        headers.set(PAIR_HEADER, token);
        return request(path, { ...init, headers }, false);
      }
      setAwaitingCode(!pairing);
    }
  }
  throw new NodeApiError(response.status, message, code, retryAfterSecs);
}

async function readJson(response: Response): Promise<unknown> {
  try {
    return await response.json();
  } catch {
    throw new Error("The shop sent a response the page could not read.");
  }
}

async function errorDetail(response: Response): Promise<{ message: string; code?: string; retryAfterSecs?: number }> {
  let body: { error?: unknown; code?: unknown; retryAfterSecs?: unknown } = {};
  try {
    body = (await response.json()) as typeof body;
  } catch {
    // The status line is enough when the body is not JSON.
  }
  const code = typeof body.code === "string" ? body.code : undefined;
  const retryAfterSecs =
    typeof body.retryAfterSecs === "number" && Number.isFinite(body.retryAfterSecs) ? body.retryAfterSecs : undefined;
  if (typeof body.error === "string" && body.error.trim()) {
    return { message: body.error, code, retryAfterSecs };
  }
  if (response.status === 404) {
    return { message: "That listing is not in this shop.", code };
  }
  return { message: "The shop can't be reached. The node returned an error.", code };
}

const RATING_RANK: Record<ContentRating, number> = { general: 0, unrated: 1, sensitive: 2, adult: 3 };

/// Every listing and store is checked against its signed record here; the
/// page never sees a header the store key did not sign.
export function parseCatalog(value: unknown): ShopCatalog {
  const record = recordOf(value, "The shop sent a catalog the page could not read.");
  if (!Array.isArray(record.listings)) {
    throw new Error("The shop sent a catalog the page could not read.");
  }
  const stores = (Array.isArray(record.stores) ? record.stores : [])
    .map(verifiedStore)
    .filter((store): store is StoreSummary => store !== null);
  const coins = record.coins ? parseCoins(record.coins) : undefined;
  const { listings, rejected } = verifiedListings(
    record.listings,
    new Set(stores.map((store) => store.key)),
    coins?.monero === false ? new Set() : new Set(stores.filter((store) => store.acceptsXmr).map((store) => store.key)),
    coins?.lightning === false ? new Set() : lnStoreKeys(stores, record.lightning),
    coins?.zcash === false ? new Set() : new Set(stores.filter((store) => store.acceptsZec).map((store) => store.key)),
    coins?.bitcoin === false ? new Set() : new Set(stores.filter((store) => store.acceptsBitcoin !== false).map((store) => store.key)),
  );
  const first = stores[0];
  const strictest = stores.reduce<ContentRating>(
    (rating, store) => (RATING_RANK[store.contentRating] > RATING_RANK[rating] ? store.contentRating : rating),
    "general",
  );
  return {
    store: {
      id: first?.key ?? "",
      name: first?.name ?? "",
      region: first?.region ?? "",
      contentRating: first ? strictest : "unrated",
    },
    stores,
    moderator: parseModerator(record.moderator),
    listings,
    rejected,
    lightningBlocked: lnBlockedReason(record.lightning),
    lightningNetwork: lnCatalogNetwork(record.lightning),
    xmrNetwork: xmrCatalogNetwork(record.xmr),
    xmrEscrow: xmrCatalogEscrow(record.xmr),
    coins,
  };
}

/// The signed rating of the store that sold `listing`.
export function storeRatingOf(catalog: ShopCatalog, listing: ListingHeader): ContentRating {
  return catalog.stores.find((store) => store.key === listing.storeId)?.contentRating ?? "unrated";
}

function parseAddress(value: unknown): SavedAddress {
  const address = recordOf(value, "The address book could not be read.");
  return {
    id: requiredString(address.id),
    label: requiredString(address.label),
    name: requiredString(address.name),
    street: requiredString(address.street),
    street2: typeof address.street2 === "string" ? address.street2 : "",
    city: requiredString(address.city),
    region: requiredString(address.region),
    postalCode: requiredString(address.postalCode),
    country: requiredString(address.country),
    default: address.default === true,
  };
}

export function parseBuyerOrder(value: unknown): BuyerOrder {
  const order = recordOf(value, "The orders could not be read.");
  const settlement = order.settlement;
  if (settlement !== "direct" && settlement !== "escrow") {
    throw new Error("The orders could not be read.");
  }
  return {
    id: requiredString(order.id),
    checkoutId: typeof order.checkoutId === "string" ? order.checkoutId : "",
    created: requiredNumber(order.created),
    seller: requiredString(order.seller),
    storeId: requiredString(order.storeId),
    itemsSats: typeof order.itemsSats === "number" ? order.itemsSats : 0,
    shippingSats: typeof order.shippingSats === "number" ? order.shippingSats : 0,
    lines: parseLines(order.lines, {
      listingHash: "unknown",
      title: "Item",
      quantity: 1,
      priceSats: requiredNumber(order.totalSats),
    }),
    totalSats: requiredNumber(order.totalSats),
    settlement,
    addressLabel: typeof order.addressLabel === "string" ? order.addressLabel : "",
    ...parseTracking(order),
    status: typeof order.status === "string" && order.status.trim() ? order.status : "Awaiting payment",
    payment: settlement === "direct" && order.payment != null ? parsePayment(order.payment) : null,
    escrow: settlement === "escrow" ? parseEscrow(order.escrow) : null,
    remote: parseRemote(order.remote),
  };
}

function parseRemote(value: unknown): RemoteOrder | null {
  if (!value || typeof value !== "object") return null;
  const remote = value as Record<string, unknown>;
  const text = (v: unknown) => (typeof v === "string" ? v : "");
  const fulfillment = remote.fulfillment && typeof remote.fulfillment === "object" ? (remote.fulfillment as Record<string, unknown>) : null;
  return {
    delivered: remote.delivered === true,
    error: typeof remote.error === "string" ? remote.error : null,
    reason: typeof remote.reason === "string" ? remote.reason : null,
    sellerSawPayment: remote.sellerSawPayment === true,
    sellerCompleted: remote.sellerCompleted === true,
    fulfillment: fulfillment
      ? { carrier: text(fulfillment.carrier), tracking: text(fulfillment.tracking), note: text(fulfillment.note), content: text(fulfillment.content) }
      : null,
    tracking: parseShipmentTracking(remote.tracking),
    messages: parseMessages(remote.messages),
    returnPolicy: parseReturnPolicy(remote.returnPolicy),
    returnCase: parseReturnCase(remote.returnCase),
    oversold: Array.isArray(remote.oversold) && remote.oversold.length > 0,
    receipts: Array.isArray(remote.receipts) ? remote.receipts.length : 0,
    review: parseOrderReview(remote.review),
  };
}

function parseOrderReview(value: unknown): OrderReview | null {
  if (!value || typeof value !== "object") return null;
  const review = value as Record<string, unknown>;
  const number = (v: unknown) => (typeof v === "number" ? v : 0);
  return { rating: number(review.rating), text: typeof review.text === "string" ? review.text : "", published: review.published === true, sendAfter: number(review.sendAfter), writtenOn: typeof review.writtenOn === "number" ? review.writtenOn : null };
}

function parseModerator(value: unknown): Moderator | null {
  if (!value || typeof value !== "object") {
    return null;
  }
  const record = value as Record<string, unknown>;
  const name = record.name;
  const id = record.id;
  if (typeof name !== "string" || typeof id !== "string" || !name.trim() || !id.trim()) {
    return null;
  }
  return { name: name.trim(), id: id.trim() };
}

function parseCheckout(value: unknown): CheckoutReceipt {
  const receipt = recordOf(value, "The shop accepted the order but the page could not read the receipt.");
  if (receipt.sealed !== true || !Array.isArray(receipt.orders) || receipt.orders.length === 0) {
    throw new Error("The shop accepted the order but the page could not read the receipt.");
  }
  return {
    checkoutId: requiredString(receipt.checkoutId),
    itemsSats: requiredNumber(receipt.itemsSats),
    shippingSats: requiredNumber(receipt.shippingSats),
    totalSats: requiredNumber(receipt.totalSats),
    orders: receipt.orders.map(parseSellerOrder),
  };
}

function parseSellerOrder(value: unknown): SellerOrder {
  const order = recordOf(value, "The shop accepted the order but the page could not read the receipt.");
  const settlement = order.settlement;
  if (settlement !== "direct" && settlement !== "escrow") {
    throw new Error("The shop accepted the order but the page could not read the receipt.");
  }
  return {
    orderId: requiredString(order.orderId),
    seller: requiredString(order.seller),
    shipFrom: typeof order.shipFrom === "string" ? order.shipFrom : "",
    lines: parseLines(order.lines, {
      listingHash: "unknown",
      title: "Item",
      quantity: 1,
      priceSats: requiredNumber(order.totalSats),
    }),
    itemsSats: requiredNumber(order.itemsSats),
    shippingSats: requiredNumber(order.shippingSats),
    totalSats: requiredNumber(order.totalSats),
    settlement,
    addressLabel: typeof order.addressLabel === "string" ? order.addressLabel : "",
    ...parseTracking(order),
    status: typeof order.status === "string" && order.status.trim() ? order.status : "Awaiting payment",
    payment: settlement === "direct" && order.payment != null ? parsePayment(order.payment) : null,
    escrow: settlement === "escrow" ? parseEscrow(order.escrow) : null,
  };
}

function parseReceipt(value: unknown): OrderReceipt {
  const receipt = recordOf(value, "The shop accepted the order but the page could not read the receipt.");
  const settlement = receipt.settlement;
  if (settlement !== "direct" && settlement !== "escrow") {
    throw new Error("The shop accepted the order but the page could not read the receipt.");
  }
  const payment = settlement === "direct" ? parsePayment(receipt.payment) : null;
  const escrow = settlement === "escrow" ? parseEscrow(receipt.escrow) : null;
  if (receipt.sealed !== true) {
    throw new Error("The shop accepted the order but the page could not read the receipt.");
  }
  return {
    letterId: requiredString(receipt.letterId),
    title: requiredString(receipt.title),
    quantity: requiredNumber(receipt.quantity),
    priceSats: requiredNumber(receipt.priceSats),
    totalSats: requiredNumber(receipt.totalSats),
    settlement,
    sealed: true,
    storeName: requiredString(receipt.storeName),
    orderId: typeof receipt.orderId === "string" ? receipt.orderId : requiredString(receipt.letterId),
    seller: typeof receipt.seller === "string" ? receipt.seller : requiredString(receipt.storeName),
    addressLabel: typeof receipt.addressLabel === "string" ? receipt.addressLabel : "",
    lines: parseLines(receipt.lines, {
      listingHash: requiredString(receipt.listingHash),
      title: requiredString(receipt.title),
      quantity: requiredNumber(receipt.quantity),
      priceSats: requiredNumber(receipt.priceSats),
    }),
    payment,
    escrow,
  };
}

function parseLines(value: unknown, fallback: BuyerLine): BuyerLine[] {
  if (!Array.isArray(value) || value.length === 0) {
    return [fallback];
  }
  return value.map((item) => {
    const line = recordOf(item, "The shop accepted the order but the page could not read the receipt.");
    return {
      listingHash: requiredString(line.listingHash),
      title: requiredString(line.title),
      quantity: requiredNumber(line.quantity),
      priceSats: requiredNumber(line.priceSats),
      ...(typeof line.variantLabel === "string" ? { variantLabel: line.variantLabel } : {}),
    };
  });
}

/** An amount in a coin's smallest unit, sent as decimal digits. */
function amountDigits(value: unknown): string | null {
  return typeof value === "string" && /^\d{1,20}$/.test(value) ? value : null;
}

function parseMonero(payment: Record<string, unknown>): MoneroPaymentFields | null {
  const network = payment.network === "stagenet" || payment.network === "mainnet" ? payment.network : null;
  const subaddress = typeof payment.subaddress === "string" ? payment.subaddress : "";
  const uri = typeof payment.uri === "string" ? payment.uri : "";
  const amountPiconero = amountDigits(payment.amountPiconero);
  if (!network || !subaddress || !uri || !amountPiconero) return null;
  const needed = payment.confirmationsNeeded;
  return {
    network,
    subaddress,
    uri,
    amountPiconero,
    receivedPiconero: amountDigits(payment.receivedPiconero) ?? "0",
    overpaidPiconero: amountDigits(payment.overpaidPiconero) ?? "0",
    confirmationsNeeded: typeof needed === "number" && Number.isSafeInteger(needed) && needed > 0 ? needed : 10,
  };
}

function parseZcash(payment: Record<string, unknown>): ZcashPaymentFields | null {
  const network = payment.network === "testnet" || payment.network === "mainnet" ? payment.network : null;
  const address = typeof payment.zcashAddress === "string" ? payment.zcashAddress : "";
  const uri = typeof payment.uri === "string" && payment.uri.startsWith("zcash:") ? payment.uri : "";
  const amountZatoshi = amountDigits(payment.amountZatoshi);
  if (!network || !address || !uri || !amountZatoshi) return null;
  const needed = payment.confirmationsNeeded;
  return {
    network,
    address,
    uri,
    amountZatoshi,
    receivedZatoshi: amountDigits(payment.receivedZatoshi) ?? "0",
    overpaidZatoshi: amountDigits(payment.overpaidZatoshi) ?? "0",
    confirmationsNeeded: typeof needed === "number" && Number.isSafeInteger(needed) && needed > 0 ? needed : 30,
    expiresAt: typeof payment.expiresAt === "number" && Number.isSafeInteger(payment.expiresAt) ? payment.expiresAt : null,
    expired: payment.expired === true,
    seenInTime: payment.seenInTime === true,
    satsPerZec: typeof payment.satsPerZec === "number" && Number.isSafeInteger(payment.satsPerZec) && payment.satsPerZec > 0 ? payment.satsPerZec : null,
  };
}

function parsePayment(value: unknown): DirectPayment {
  const payment = recordOf(value, "The shop accepted the order but the page could not read the receipt.");
  const rail = payment.rail === "xmr" ? "xmr" : payment.rail === "zec" ? "zec" : "btc";
  return {
    rail,
    address: typeof payment.address === "string" ? payment.address : "",
    amountSats: typeof payment.amountSats === "number" ? requiredNumber(payment.amountSats) : null,
    network: parseNetworkName(payment.network),
    silentPaymentCode: typeof payment.silentPaymentCode === "string" ? payment.silentPaymentCode : "",
    lightning: typeof payment.lightning === "string" ? payment.lightning : "",
    onchain: typeof payment.onchain === "string" ? payment.onchain : "",
    ln: parseLnInvoice(payment),
    monero: rail === "xmr" ? parseMonero(payment) : null,
    zcash: rail === "zec" ? parseZcash(payment) : null,
  };
}

function parseEscrow(value: unknown): EscrowReceipt | null {
  if (value == null) return null;
  const escrow = recordOf(value, "The shop sent unreadable escrow terms.");
  const moderator = escrow.moderator && typeof escrow.moderator === "object" ? (escrow.moderator as Record<string, unknown>) : null;
  // Awaiting vendor terms has no funding address yet. Once terms arrive, the shop shows QR and pay-from-node.
  return {
    ...(escrow.rail === "xmr" || escrow.rail === "btc" ? { rail: escrow.rail } : {}),
    ...(typeof escrow.stage === "string" ? { stage: escrow.stage } : {}),
    ...(typeof escrow.fundingPiconero === "string" ? { fundingPiconero: escrow.fundingPiconero } : {}),
    ...(typeof escrow.fundingXmr === "string" ? { fundingXmr: escrow.fundingXmr } : {}),
    ...(typeof escrow.warning === "string" ? { warning: escrow.warning } : {}),
    ...(escrow.winner === "buyer" || escrow.winner === "vendor" ? { winner: escrow.winner } : {}),
    ...(typeof escrow.fundingTxid === "string" ? { fundingTxid: escrow.fundingTxid } : {}),
    ...(typeof escrow.releaseTxid === "string" ? { releaseTxid: escrow.releaseTxid } : {}),
    ...(typeof escrow.settlementTxid === "string" ? { settlementTxid: escrow.settlementTxid } : {}),
    ...(moderator && typeof moderator.id === "string" ? { moderator: { id: moderator.id, name: typeof moderator.name === "string" ? moderator.name : "", builtIn: moderator.builtIn === true } } : {}),
    fundingSats: typeof escrow.fundingSats === "number" ? requiredNumber(escrow.fundingSats) : 0,
    timeoutHeight: typeof escrow.timeoutHeight === "number" ? requiredNumber(escrow.timeoutHeight) : 0,
    address: typeof escrow.address === "string" ? escrow.address : "",
    outpoint: typeof escrow.outpoint === "string" ? escrow.outpoint : "",
    signaturesRequired: typeof escrow.signaturesRequired === "number" ? requiredNumber(escrow.signaturesRequired) : 0,
    ...(typeof escrow.moderatorFeeSats === "number" ? { moderatorFeeSats: requiredNumber(escrow.moderatorFeeSats) } : {}),
    ...(parseFeeKind(escrow.feeKind) ? { feeKind: parseFeeKind(escrow.feeKind) } : {}),
    ...(escrow.disputeFee !== undefined ? { disputeFee: parseDisputeFee(escrow.disputeFee) } : {}),
  };
}

function recordOf(value: unknown, message: string): Record<string, unknown> {
  if (!value || typeof value !== "object") {
    throw new Error(message);
  }
  return value as Record<string, unknown>;
}

function requiredString(value: unknown): string {
  if (typeof value !== "string" || value.trim() === "") {
    throw new Error("The shop sent a record the page could not read.");
  }
  return value;
}

function requiredNumber(value: unknown): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error("The shop sent a record the page could not read.");
  }
  return value;
}

export function parseNetworkName(value: unknown): NetworkName | null {
  return value === "testnet4" || value === "mainnet" ? value : null;
}
function parseTracking(order: Record<string, unknown>): OrderTracking {
  return {
    network: parseNetworkName(order.network),
    receivedSats: typeof order.receivedSats === "number" ? requiredNumber(order.receivedSats) : 0,
    confirmations: typeof order.confirmations === "number" ? requiredNumber(order.confirmations) : 0,
    txids: Array.isArray(order.txids) ? order.txids.filter((id): id is string => typeof id === "string" && /^[0-9a-f]{64}$/i.test(id)) : [],
    payTxid: typeof order.payTxid === "string" && /^[0-9a-f]{64}$/i.test(order.payTxid) ? order.payTxid : null,
    paying: order.paying === true,
    payError: typeof order.payError === "string" ? order.payError : null,
  };
}

/** Cooperatively release a funded escrow order to the seller. */
export async function releaseOrder(id: string): Promise<void> {
  await paired("/orders/" + encodeURIComponent(id) + "/release", { method: "POST" });
}
