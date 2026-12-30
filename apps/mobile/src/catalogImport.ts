// Catalog import and export client for the paired seller node.
import { paired, pairedResponse } from "./catalog.ts";
import type { PriceCurrency } from "./seller.ts";

export type ImportDefaults = {
  shipFrom: string;
  currency: PriceCurrency;
  shipping: number;
  returnsKind: "store" | "none" | "days";
  returnsDays: number;
  returnsSellerPays: boolean;
  category: string;
  taxonomy: number;
};

export type ColumnMapping = {
  handle?: string;
  title?: string;
  description?: string;
  price?: string;
  stock?: string;
  sku?: string;
  category?: string;
  condition?: string;
  brand?: string;
  image?: string;
};

export type CsvHeadersResult = {
  format: "shopify-new" | "shopify-old" | "tcgplayer" | "ebay" | "generic";
  headers: string[];
  rowCount: number;
  sampleRows: string[][];
  suggestedMapping: ColumnMapping;
};

export type ImportVariant = {
  options: string[];
  sku: string;
  price: number;
  compareAt: number | null;
  stock: number;
  weightG: number;
  imageUrl: string | null;
  requiresShipping: boolean;
  existingVariantId: string | null;
};

export type ImportItem = {
  handle: string;
  title: string;
  description: string;
  category: string;
  taxonomy: number;
  kind: "physical" | "digital";
  condition: string;
  vendor: string;
  specifics: Record<string, string>;
  price: number;
  compareAt: number | null;
  stock: number;
  weightG: number;
  axes: { name: string; values: string[] }[];
  variants: ImportVariant[];
  imageUrls: string[];
  uploadedHashes: string[];
  giftCard: boolean;
  stockUnknown: boolean;
  stockConfirmed: boolean;
  digitalNeedsConfirmation: boolean;
  digitalConfirmed: boolean;
  errors: string[];
  warnings: string[];
  dropped: string[];
  diffKind: "new" | "updated" | "unchanged";
  diffChanges: string[];
  existingListingId: string | null;
  selected: boolean;
  status: "pending" | "draft" | "published" | "failed";
  publishedListingId: string | null;
  draftId: string | null;
  lastError: string | null;
  canPublish: boolean;
};

export type ImportProgress = {
  total: number;
  published: number;
  drafts: number;
  failed: number;
  pending: number;
  ready: number;
  withErrors: number;
};

export type ImportCapacity = {
  listingsUsed: number;
  listingsMax: number;
  draftsUsed: number;
  draftsMax: number;
};

export type ImportSession = {
  sessionId: string;
  source: string;
  sourceKind: "shopify-csv" | "shopify-url" | "generic-csv";
  allowedHosts: string[];
  consentConfirmed: boolean;
  defaults: ImportDefaults;
  hasRemoteImages: boolean;
  progress: ImportProgress;
  capacity?: ImportCapacity;
  items: ImportItem[];
};

export function formatImportPrice(minor: number, currency: PriceCurrency): string {
  if (currency === "SAT") return `${minor.toLocaleString("en-US")} sats`;
  if (currency === "JPY") return `¥${minor.toLocaleString("en-US")}`;
  const amount = minor / 100;
  try {
    return new Intl.NumberFormat("en-US", { style: "currency", currency }).format(amount);
  } catch {
    return `${amount.toFixed(2)} ${currency}`;
  }
}

export function parseMinorAmount(raw: string, currency: PriceCurrency): number {
  const cleaned = raw.trim().replace(/[^0-9.]/g, "");
  if (!cleaned) return 0;
  if (currency === "SAT" || currency === "JPY") {
    const n = Math.floor(Number(cleaned));
    return Number.isFinite(n) && n >= 0 ? n : 0;
  }
  const n = Math.round(Number(cleaned) * 100);
  return Number.isFinite(n) && n >= 0 ? n : 0;
}

export function publishableSelected(session: ImportSession): ImportItem[] {
  return session.items.filter(item => item.selected && item.canPublish && item.status !== "published");
}

export async function inspectCsvHeaders(csv: string): Promise<CsvHeadersResult> {
  return (await paired("/store/import/headers", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ csv }),
  })) as CsvHeadersResult;
}

export async function previewCsvImport(input: {
  kind: "shopify" | "generic";
  source?: string;
  csv: string;
  inventoryCsv?: string;
  mapping?: ColumnMapping;
  defaults: ImportDefaults;
}): Promise<ImportSession> {
  return (await paired("/store/import/csv", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(input),
  })) as ImportSession;
}

export async function previewShopifyUrlImport(input: {
  storeUrl: string;
  defaults: ImportDefaults;
  consentConfirmed: boolean;
}): Promise<ImportSession> {
  return (await paired("/store/import/shopify-url", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(input),
  })) as ImportSession;
}

export async function fetchImportSession(): Promise<ImportSession | null> {
  const res = (await paired("/store/import/session")) as { session: ImportSession | null };
  return res.session ?? null;
}

export async function clearImportSession(): Promise<void> {
  await paired("/store/import/session", { method: "DELETE" });
}

export async function confirmImportItem(input: {
  handle: string;
  selected?: boolean;
  stock?: number;
  variantStocks?: number[];
  stockConfirmed?: boolean;
  digitalConfirmed?: boolean;
  title?: string;
  description?: string;
  price?: number;
}): Promise<ImportItem> {
  const res = (await paired("/store/import/confirm-item", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(input),
  })) as { item: ImportItem };
  return res.item;
}

export async function saveImportDraft(
  handle: string,
  options?: { fetchImages?: boolean; consentImageFetch?: boolean }
): Promise<{ draft: unknown; progress: ImportProgress }> {
  return (await paired("/store/import/save-draft", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      handle,
      fetchImages: options?.fetchImages ?? false,
      consentImageFetch: options?.consentImageFetch ?? false,
    }),
  })) as { draft: unknown; progress: ImportProgress };
}

export async function publishImportItem(
  handle: string,
  consentImageFetch: boolean
): Promise<{ item: ImportItem; listing: unknown; progress: ImportProgress }> {
  return (await paired("/store/import/publish-one", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ handle, consentImageFetch }),
  })) as { item: ImportItem; listing: unknown; progress: ImportProgress };
}

export async function exportListingsCsv(): Promise<string> {
  const response = await pairedResponse("/store/export/csv");
  if (!response.ok) {
    throw new Error("Could not export your listings.");
  }
  return await response.text();
}
