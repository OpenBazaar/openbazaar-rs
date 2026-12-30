// Seller fulfillment workbench utilities: private vault notes API, printable
// HTML packing slips, tracking CSV import & bulk fulfillment, accounting CSV
// export with formula neutralization, and local seller analytics.

import { paired, type CurrencyCode, type RateTable } from "./catalog.ts";
import { orderTime, type OrderRange } from "./orderList.ts";
import { fulfillSale, type Fulfill, type Sale, type SaleRail } from "./seller.ts";

// ── Private Seller Notes & Tags (local vault only) ──────────────────────────

export type SellerNote = {
  note: string;
  tags: string[];
  updatedAt: number;
};

export type SellerNotesMap = Record<string, SellerNote>;

export const MAX_PRIVATE_NOTE_CHARS = 4000;
export const MAX_ORDER_TAGS = 12;
export const MAX_ORDER_TAG_CHARS = 32;

const text = (v: unknown) => (typeof v === "string" ? v : "");
const count = (v: unknown) => (typeof v === "number" && Number.isFinite(v) && v >= 0 ? v : 0);

function parseNoteEntry(value: unknown): SellerNote {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return { note: "", tags: [], updatedAt: 0 };
  }
  const obj = value as Record<string, unknown>;
  const tags = Array.isArray(obj.tags)
    ? obj.tags.filter((t): t is string => typeof t === "string" && t.trim().length > 0).map(t => t.trim())
    : [];
  return {
    note: text(obj.note),
    tags,
    updatedAt: count(obj.updatedAt),
  };
}

export function parseTagInput(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(/[,\n]+/)) {
    const trimmed = part.trim().slice(0, MAX_ORDER_TAG_CHARS);
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(trimmed);
    if (out.length >= MAX_ORDER_TAGS) break;
  }
  return out;
}

export async function fetchSellerNotes(): Promise<SellerNotesMap> {
  const raw = await paired("/sales/notes");
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const notesObj = (raw as Record<string, unknown>).notes;
  if (!notesObj || typeof notesObj !== "object" || Array.isArray(notesObj)) return {};
  const map: SellerNotesMap = {};
  for (const [id, entry] of Object.entries(notesObj as Record<string, unknown>)) {
    const parsed = parseNoteEntry(entry);
    if (parsed.note || parsed.tags.length > 0) map[id] = parsed;
  }
  return map;
}

export async function saveSellerNote(saleId: string, note: string, tags: string[]): Promise<SellerNote> {
  const body = JSON.stringify({ note: note.trim(), tags });
  const raw = await paired(`/sales/${saleId}/notes`, {
    method: "PUT",
    headers: { "Content-Type": "application/json" },
    body,
  });
  return parseNoteEntry(raw);
}

export async function deleteSellerNote(saleId: string): Promise<void> {
  await paired(`/sales/${saleId}/notes`, { method: "DELETE" });
}

// ── Rail & Amount Formatting Helpers ────────────────────────────────────────

export function saleRail(sale: Sale): SaleRail {
  if (sale.rail) return sale.rail;
  if (sale.zcash) return "zec";
  if (sale.xmr) return "xmr";
  if (sale.lightning) return "ln";
  return "btc";
}

export function railDisplayName(rail: SaleRail): string {
  switch (rail) {
    case "btc": return "Bitcoin";
    case "ln": return "Lightning";
    case "xmr": return "Monero";
    case "zec": return "Zcash";
  }
}

export function railShortCode(rail: SaleRail): string {
  return rail.toUpperCase();
}

const MINOR_DECIMALS: Record<string, number> = {
  USD: 2,
  EUR: 2,
  GBP: 2,
  CAD: 2,
  AUD: 2,
  JPY: 0,
};

export function currencyDecimals(currency: string): number {
  return MINOR_DECIMALS[currency.toUpperCase()] ?? 2;
}

export function formatMinorFiat(minor: number, currency: string): string {
  const code = currency.toUpperCase();
  const digits = currencyDecimals(code);
  const major = minor / 10 ** digits;
  try {
    return new Intl.NumberFormat("en-US", {
      style: "currency",
      currency: code,
      minimumFractionDigits: digits,
      maximumFractionDigits: digits,
    }).format(major);
  } catch {
    return `${major.toFixed(digits)} ${code}`;
  }
}

export function minorToDecimalString(minor: number, currency: string): string {
  const digits = currencyDecimals(currency);
  return (minor / 10 ** digits).toFixed(digits);
}

export function formatPiconero(piconero: bigint): string {
  const whole = piconero / 1_000_000_000_000n;
  const frac = (piconero % 1_000_000_000_000n).toString().padStart(12, "0").replace(/0+$/, "");
  const shown = frac.length > 0 ? frac.slice(0, 6) : "0";
  return `${whole}.${shown.padEnd(Math.min(4, Math.max(2, shown.length)), "0")}`;
}

export function parseZecToZatoshi(zecStr: string): bigint {
  const cleaned = zecStr.trim();
  if (!/^\d+(\.\d+)?$/.test(cleaned)) return 0n;
  const [whole, frac = ""] = cleaned.split(".");
  const padded = (frac + "00000000").slice(0, 8);
  return BigInt(whole) * 100_000_000n + BigInt(padded);
}

export function formatZatoshi(zatoshi: bigint): string {
  const whole = zatoshi / 100_000_000n;
  const frac = (zatoshi % 100_000_000n).toString().padStart(8, "0").replace(/0+$/, "");
  return frac ? `${whole}.${frac.padEnd(Math.min(4, Math.max(2, frac.length)), "0")}` : `${whole}.00`;
}

export function formatMsatAsSats(msat: number): string {
  const sats = Math.round(msat / 1000);
  return `${sats.toLocaleString("en-US")} sats`;
}

// ── Printable HTML Packing Slips (escaped, zero external assets) ────────────

export function escapeHtml(input: string): string {
  return input
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function escapeMultiline(input: string): string {
  return escapeHtml(input).replace(/\r?\n/g, "<br>");
}

export function buildPackingSlipHtml(
  sales: Sale[],
  options: { storeName?: string; generatedAt?: Date } = {},
): string {
  const storeName = escapeHtml((options.storeName || "OpenBazaar Store").trim() || "OpenBazaar Store");
  const generated = (options.generatedAt ?? new Date()).toISOString().slice(0, 10);

  const slips = sales.map((sale, index) => {
    const rail = railDisplayName(saleRail(sale));
    const placed = new Date(orderTime(sale.created)).toISOString().replace("T", " ").slice(0, 16) + " UTC";
    const totalQty = sale.lines.reduce((sum, line) => sum + line.quantity, 0);
    const shortId = escapeHtml(sale.id.slice(0, 8));
    const fullId = escapeHtml(sale.id);
    const shipToHtml = sale.shipTo.trim()
      ? escapeMultiline(sale.shipTo.trim())
      : "<em>No shipping address provided (digital or pickup order)</em>";
    const buyerNoteHtml = sale.deliveryNote.trim()
      ? `<section class="note"><h2>Buyer Note</h2><p>${escapeMultiline(sale.deliveryNote.trim())}</p></section>`
      : "";
    const trackingHtml = sale.fulfillment && (sale.fulfillment.carrier || sale.fulfillment.tracking)
      ? `<div class="meta-row"><span>Shipment</span><strong>${escapeHtml([sale.fulfillment.carrier, sale.fulfillment.tracking].filter(Boolean).join(" · "))}</strong></div>`
      : "";

    const rowsHtml = sale.lines.map(line => {
      const title = escapeHtml(line.title);
      const kind = escapeHtml(line.kind === "digital" ? "Digital" : "Physical");
      const qty = escapeHtml(String(line.quantity));
      const unitSats = escapeHtml(`${line.priceSats.toLocaleString("en-US")} sats`);
      return `<tr><td>${title}</td><td>${kind}</td><td class="num">${qty}</td><td class="num">${unitSats}</td></tr>`;
    }).join("");

    const totalLine = sale.quote
      ? `${escapeHtml(formatMinorFiat(sale.quote.total, sale.quote.currency))} (${escapeHtml(sale.totalSats.toLocaleString("en-US"))} sats)`
      : sale.zcash
        ? `${escapeHtml(sale.zcash.amountZec)} ZEC`
        : sale.xmr
          ? `${escapeHtml(formatPiconero(BigInt(sale.xmr.amountPiconero)))} XMR`
          : `${escapeHtml(sale.totalSats.toLocaleString("en-US"))} sats`;

    const breakClass = index < sales.length - 1 ? " slip-break" : "";
    return `<article class="slip${breakClass}">
  <header class="slip-header">
    <div>
      <p class="eyebrow">Packing Slip</p>
      <h1>${storeName}</h1>
    </div>
    <div class="order-ref">
      <div class="order-num">Order #${shortId}</div>
      <div class="order-id">${fullId}</div>
    </div>
  </header>
  <section class="grid">
    <div class="card">
      <h2>Ship To</h2>
      <p class="address">${shipToHtml}</p>
    </div>
    <div class="card">
      <h2>Order Details</h2>
      <div class="meta-row"><span>Placed</span><strong>${escapeHtml(placed)}</strong></div>
      <div class="meta-row"><span>Status</span><strong>${escapeHtml(sale.status)}</strong></div>
      <div class="meta-row"><span>Payment</span><strong>${escapeHtml(rail)}</strong></div>
      <div class="meta-row"><span>Items</span><strong>${escapeHtml(String(totalQty))}</strong></div>
      ${trackingHtml}
    </div>
  </section>
  ${buyerNoteHtml}
  <table>
    <thead>
      <tr><th>Item</th><th>Delivery</th><th class="num">Qty</th><th class="num">Unit</th></tr>
    </thead>
    <tbody>${rowsHtml}</tbody>
    <tfoot>
      <tr><td colspan="2">Total (${escapeHtml(String(totalQty))} ${totalQty === 1 ? "item" : "items"})</td><td colspan="2" class="num">${totalLine}</td></tr>
    </tfoot>
  </table>
  <footer class="slip-footer">
    <span>Thank you for your order.</span>
    <span>Generated ${escapeHtml(generated)}</span>
  </footer>
</article>`;
  }).join("\n");

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Packing Slips — ${storeName}</title>
<style>
  * { box-sizing: border-box; }
  body { margin: 0; padding: 24px; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif; color: #111827; background: #ffffff; font-size: 14px; line-height: 1.5; }
  .slip { max-width: 760px; margin: 0 auto 32px; border: 1px solid #d1d5db; border-radius: 8px; padding: 28px; background: #ffffff; }
  .slip-break { page-break-after: always; break-after: page; }
  .slip-header { display: flex; justify-content: space-between; align-items: flex-start; gap: 16px; border-bottom: 2px solid #111827; padding-bottom: 14px; margin-bottom: 20px; }
  .eyebrow { margin: 0 0 4px; font-size: 11px; text-transform: uppercase; letter-spacing: 0.08em; color: #4b5563; font-weight: 600; }
  h1 { margin: 0; font-size: 22px; line-height: 1.2; }
  h2 { margin: 0 0 8px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.06em; color: #4b5563; }
  .order-ref { text-align: right; }
  .order-num { font-size: 16px; font-weight: 700; }
  .order-id { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; font-size: 11px; color: #6b7280; word-break: break-all; max-width: 240px; }
  .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; margin-bottom: 18px; }
  .card { border: 1px solid #e5e7eb; border-radius: 6px; padding: 14px; }
  .address { margin: 0; }
  .meta-row { display: flex; justify-content: space-between; gap: 12px; font-size: 13px; margin-bottom: 4px; }
  .meta-row span { color: #4b5563; }
  .note { border: 1px solid #e5e7eb; border-left: 3px solid #111827; border-radius: 4px; padding: 12px 14px; margin-bottom: 18px; }
  .note p { margin: 0; }
  table { width: 100%; border-collapse: collapse; margin-bottom: 18px; }
  th, td { text-align: left; padding: 10px 8px; border-bottom: 1px solid #e5e7eb; }
  thead th { font-size: 12px; text-transform: uppercase; letter-spacing: 0.05em; color: #4b5563; border-bottom: 2px solid #d1d5db; }
  tfoot td { font-weight: 700; border-top: 2px solid #111827; border-bottom: none; }
  .num { text-align: right; white-space: nowrap; }
  .slip-footer { display: flex; justify-content: space-between; font-size: 12px; color: #6b7280; border-top: 1px solid #e5e7eb; padding-top: 12px; }
  @media print {
    body { padding: 0; }
    .slip { border: none; border-radius: 0; margin: 0; max-width: none; padding: 12px 0; }
  }
</style>
</head>
<body>
${slips}
</body>
</html>`;
}

// ── RFC 4180 CSV Parser & Formula-Safe CSV Writer ───────────────────────────

export function parseCsv(input: string): string[][] {
  const cleaned = input.replace(/^\uFEFF/, "");
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let inQuotes = false;

  for (let i = 0; i < cleaned.length; i++) {
    const ch = cleaned[i];
    if (inQuotes) {
      if (ch === '"') {
        if (cleaned[i + 1] === '"') {
          cell += '"';
          i++;
        } else {
          inQuotes = false;
        }
      } else {
        cell += ch;
      }
    } else if (ch === '"') {
      inQuotes = true;
    } else if (ch === ",") {
      row.push(cell);
      cell = "";
    } else if (ch === "\r") {
      if (cleaned[i + 1] === "\n") i++;
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else if (ch === "\n") {
      row.push(cell);
      rows.push(row);
      row = [];
      cell = "";
    } else {
      cell += ch;
    }
  }
  if (cell.length > 0 || row.length > 0) {
    row.push(cell);
    rows.push(row);
  }
  return rows.filter(r => r.some(c => c.trim().length > 0));
}

const FORMULA_PREFIX = /^[=+\-@\t\r]/;

/** Neutralize spreadsheet formulas and apply RFC 4180 CSV quoting. */
export function escapeCsvCell(value: string | number | null | undefined): string {
  const raw = value === null || value === undefined ? "" : String(value);
  const safe = FORMULA_PREFIX.test(raw) || FORMULA_PREFIX.test(raw.trimStart()) ? `'${raw}` : raw;
  if (/[",\r\n]/.test(safe)) {
    return `"${safe.replace(/"/g, '""')}"`;
  }
  return safe;
}

// ── Tracking CSV Import & Bulk Fulfillment ──────────────────────────────────

export type TrackingCsvRow = {
  lineNumber: number;
  rawOrderId: string;
  carrier: string;
  tracking: string;
  note: string;
  content: string;
};

export type TrackingCsvParseResult = {
  rows: TrackingCsvRow[];
  errors: string[];
};

const ORDER_HEADERS = new Set(["order_id", "orderid", "order", "sale_id", "saleid", "id", "reference", "order_number"]);
const CARRIER_HEADERS = new Set(["carrier", "shipping_carrier", "courier", "service", "shipping_service"]);
const TRACKING_HEADERS = new Set(["tracking", "tracking_number", "trackingnumber", "tracking_no", "tracking_code", "code"]);
const NOTE_HEADERS = new Set(["note", "buyer_note", "message", "fulfillment_note"]);
const CONTENT_HEADERS = new Set(["content", "delivery", "download", "digital_content"]);

function normalizeHeader(header: string): string {
  return header.trim().toLowerCase().replace(/[\s-]+/g, "_");
}

export function parseTrackingCsv(csvText: string): TrackingCsvParseResult {
  const matrix = parseCsv(csvText);
  if (matrix.length === 0) return { rows: [], errors: ["The CSV is empty."] };
  const headers = matrix[0].map(normalizeHeader);
  const orderCol = headers.findIndex(h => ORDER_HEADERS.has(h));
  const carrierCol = headers.findIndex(h => CARRIER_HEADERS.has(h));
  const trackingCol = headers.findIndex(h => TRACKING_HEADERS.has(h));
  const noteCol = headers.findIndex(h => NOTE_HEADERS.has(h));
  const contentCol = headers.findIndex(h => CONTENT_HEADERS.has(h));

  if (orderCol === -1) {
    return { rows: [], errors: ["Missing required order_id column (expected order_id, order, sale_id, or id)."] };
  }
  if (trackingCol === -1 && contentCol === -1) {
    return { rows: [], errors: ["Missing tracking column (expected tracking or tracking_number)."] };
  }

  const rows: TrackingCsvRow[] = [];
  const errors: string[] = [];
  for (let i = 1; i < matrix.length; i++) {
    const r = matrix[i];
    const rawOrderId = (r[orderCol] ?? "").trim().replace(/^#/, "");
    if (!rawOrderId) {
      errors.push(`Row ${i + 1}: missing order ID.`);
      continue;
    }
    rows.push({
      lineNumber: i + 1,
      rawOrderId,
      carrier: carrierCol >= 0 ? (r[carrierCol] ?? "").trim().slice(0, 60) : "",
      tracking: trackingCol >= 0 ? (r[trackingCol] ?? "").trim().slice(0, 100) : "",
      note: noteCol >= 0 ? (r[noteCol] ?? "").trim().slice(0, 1000) : "",
      content: contentCol >= 0 ? (r[contentCol] ?? "").trim().slice(0, 4000) : "",
    });
  }
  return { rows, errors };
}

export type PlannedFulfillmentStatus = "ready" | "already_fulfilled" | "rejected" | "not_found" | "duplicate";

export type PlannedFulfillment = {
  lineNumber: number;
  rawOrderId: string;
  sale: Sale | null;
  carrier: string;
  tracking: string;
  note: string;
  content: string;
  status: PlannedFulfillmentStatus;
  reason: string;
};

export function matchSaleById(rawOrderId: string, sales: Sale[]): { sale: Sale | null; ambiguous: boolean } {
  const needle = rawOrderId.trim().replace(/^#/, "").toLowerCase();
  if (!needle) return { sale: null, ambiguous: false };
  const exact = sales.find(s => s.id.toLowerCase() === needle);
  if (exact) return { sale: exact, ambiguous: false };
  if (needle.length >= 6) {
    const prefixMatches = sales.filter(s => s.id.toLowerCase().startsWith(needle));
    if (prefixMatches.length === 1) return { sale: prefixMatches[0], ambiguous: false };
    if (prefixMatches.length > 1) return { sale: null, ambiguous: true };
  }
  return { sale: null, ambiguous: false };
}

export function planBulkFulfillment(
  rows: TrackingCsvRow[],
  sales: Sale[],
  defaultCarrier = "USPS",
): PlannedFulfillment[] {
  const seenIds = new Set<string>();
  return rows.map(row => {
    const { sale, ambiguous } = matchSaleById(row.rawOrderId, sales);
    const carrier = row.carrier || defaultCarrier;
    if (ambiguous) {
      return { ...row, sale: null, carrier, status: "not_found", reason: "Ambiguous short order ID; use more characters." };
    }
    if (!sale) {
      return { ...row, sale: null, carrier, status: "not_found", reason: "Order not found on this store." };
    }
    if (seenIds.has(sale.id)) {
      return { ...row, sale, carrier, status: "duplicate", reason: "Duplicate row for the same order." };
    }
    seenIds.add(sale.id);
    if (sale.status === "Shipped" || sale.status === "Completed") {
      return { ...row, sale, carrier, status: "already_fulfilled", reason: `Already ${sale.status.toLowerCase()} (will skip on retry).` };
    }
    if (sale.status !== "Paid") {
      return { ...row, sale, carrier, status: "rejected", reason: `Unpaid order (${sale.status}) cannot be fulfilled.` };
    }
    const physical = sale.lines.some(line => line.kind === "physical");
    if (!physical && !row.content.trim() && !row.note.trim()) {
      return { ...row, sale, carrier, status: "rejected", reason: "Digital order requires delivery content or a buyer note." };
    }
    return { ...row, sale, carrier, status: "ready", reason: "Ready to fulfill." };
  });
}

export type BulkFulfillOutcome = {
  id: string;
  outcome: "fulfilled" | "already_fulfilled" | "skipped" | "failed";
  sale?: Sale;
  error?: string;
};

export async function executeBulkFulfillment(
  plan: PlannedFulfillment[],
  fulfillFn: (id: string, body: Fulfill) => Promise<Sale> = fulfillSale,
): Promise<BulkFulfillOutcome[]> {
  const results: BulkFulfillOutcome[] = [];
  for (const item of plan) {
    const id = item.sale?.id ?? item.rawOrderId;
    if (item.status === "already_fulfilled") {
      results.push({ id, outcome: "already_fulfilled", sale: item.sale ?? undefined });
      continue;
    }
    if (item.status !== "ready" || !item.sale) {
      results.push({ id, outcome: "skipped", error: item.reason });
      continue;
    }
    try {
      const updated = await fulfillFn(item.sale.id, {
        carrier: item.carrier,
        tracking: item.tracking,
        note: item.note,
        content: item.content,
      });
      results.push({ id: item.sale.id, outcome: "fulfilled", sale: updated });
    } catch (err) {
      results.push({
        id: item.sale.id,
        outcome: "failed",
        error: err instanceof Error ? err.message : "Fulfillment failed.",
      });
    }
  }
  return results;
}

// ── Order & Accounting CSV Export ───────────────────────────────────────────

const ACCOUNTING_HEADERS = [
  "order_id",
  "created_iso",
  "status",
  "payment_rail",
  "items_sats",
  "shipping_sats",
  "total_sats",
  "received_sats",
  "native_amount",
  "native_unit",
  "fiat_currency",
  "fiat_items",
  "fiat_coupon_off",
  "fiat_shipping",
  "fiat_total",
  "item_count",
  "items_summary",
  "carrier",
  "tracking_number",
  "fulfilled_at_iso",
  "txids",
  "private_tags",
  "private_note",
] as const;

function nativeAmountFor(sale: Sale): { amount: string; unit: string } {
  const rail = saleRail(sale);
  if (rail === "zec" && sale.zcash) return { amount: sale.zcash.amountZec, unit: "ZEC" };
  if (rail === "xmr" && sale.xmr) return { amount: formatPiconero(BigInt(sale.xmr.amountPiconero)), unit: "XMR" };
  if (rail === "ln" && sale.lightning) return { amount: String(Math.round(sale.lightning.amountMsat / 1000)), unit: "SAT" };
  return { amount: String(sale.totalSats), unit: "SAT" };
}

export function buildAccountingCsv(
  sales: Sale[],
  notes: SellerNotesMap = {},
  options: { includePrivateNotes?: boolean } = {},
): string {
  const includePrivate = options.includePrivateNotes ?? true;
  const lines: string[] = [ACCOUNTING_HEADERS.map(escapeCsvCell).join(",")];
  for (const sale of sales) {
    const rail = saleRail(sale);
    const native = nativeAmountFor(sale);
    const itemCount = sale.lines.reduce((sum, l) => sum + l.quantity, 0);
    const itemsSummary = sale.lines.map(l => `${l.quantity} x ${l.title}`).join("; ");
    const fulfilledIso = sale.fulfillment?.at
      ? new Date(orderTime(sale.fulfillment.at)).toISOString()
      : "";
    const entry = includePrivate ? notes[sale.id] : undefined;
    const row = [
      sale.id,
      new Date(orderTime(sale.created)).toISOString(),
      sale.status,
      railShortCode(rail),
      sale.itemsSats,
      sale.shippingSats,
      sale.totalSats,
      sale.receivedSats,
      native.amount,
      native.unit,
      sale.quote ? sale.quote.currency : "",
      sale.quote ? minorToDecimalString(sale.quote.items, sale.quote.currency) : "",
      sale.quote ? minorToDecimalString(sale.quote.couponOff, sale.quote.currency) : "",
      sale.quote ? minorToDecimalString(sale.quote.shipping, sale.quote.currency) : "",
      sale.quote ? minorToDecimalString(sale.quote.total, sale.quote.currency) : "",
      itemCount,
      itemsSummary,
      sale.fulfillment?.carrier ?? "",
      sale.fulfillment?.tracking ?? "",
      fulfilledIso,
      sale.txids.join(" "),
      entry ? entry.tags.join("; ") : "",
      entry ? entry.note : "",
    ];
    lines.push(row.map(escapeCsvCell).join(","));
  }
  return lines.join("\r\n") + "\r\n";
}

// ── Local Seller Analytics ──────────────────────────────────────────────────

export type AnalyticsDateFilter = {
  range: OrderRange;
  from: string;
  to: string;
};

export type CoinGmv = {
  rail: SaleRail;
  label: string;
  count: number;
  totalSats: number;
  nativeDisplay: string;
  totalMsat: number;
  totalPiconero: bigint;
  totalZatoshi: bigint;
};

export type FiatGmv = {
  currency: string;
  count: number;
  totalMinor: number;
  aovMinor: number;
  formattedTotal: string;
  formattedAov: string;
};

export type TopListingRow = {
  key: string;
  title: string;
  unitsSold: number;
  orderCount: number;
  revenueSats: number;
};

export type SellerAnalytics = {
  totalOrders: number;
  confirmedOrders: number;
  awaitingPaymentOrders: number;
  unfulfilledOrders: number;
  shippedOrders: number;
  completedOrders: number;
  totalConfirmedSats: number;
  aovSats: number;
  byCoin: Record<SaleRail, CoinGmv>;
  byFiat: FiatGmv[];
  unquotedOrders: number;
  unquotedSats: number;
  topListings: TopListingRow[];
};

const CONFIRMED_STATUSES = new Set(["Paid", "Shipped", "Completed"]);

function calendarBoundary(value: string, followingDay = false): number {
  const [year, month, day] = value.split("-").map(Number);
  return new Date(year, month - 1, day + (followingDay ? 1 : 0)).getTime();
}

export function filterSalesByDate(sales: Sale[], filter: AnalyticsDateFilter, now = Date.now()): Sale[] {
  const from = filter.range === "custom"
    ? (filter.from ? calendarBoundary(filter.from) : -Infinity)
    : filter.range === "all"
      ? -Infinity
      : now - Number(filter.range) * 86_400_000;
  const to = filter.range === "custom" && filter.to ? calendarBoundary(filter.to, true) : Infinity;
  return sales.filter(sale => {
    const t = orderTime(sale.created);
    return t >= from && t < to;
  });
}

export function computeSellerAnalytics(
  sales: Sale[],
  filter: AnalyticsDateFilter = { range: "all", from: "", to: "" },
  now = Date.now(),
): SellerAnalytics {
  const filtered = filterSalesByDate(sales, filter, now);

  const byCoin: Record<SaleRail, CoinGmv> = {
    btc: { rail: "btc", label: "Bitcoin (BTC)", count: 0, totalSats: 0, nativeDisplay: "0 sats", totalMsat: 0, totalPiconero: 0n, totalZatoshi: 0n },
    ln: { rail: "ln", label: "Lightning (LN)", count: 0, totalSats: 0, nativeDisplay: "0 sats", totalMsat: 0, totalPiconero: 0n, totalZatoshi: 0n },
    xmr: { rail: "xmr", label: "Monero (XMR)", count: 0, totalSats: 0, nativeDisplay: "0.00 XMR", totalMsat: 0, totalPiconero: 0n, totalZatoshi: 0n },
    zec: { rail: "zec", label: "Zcash (ZEC)", count: 0, totalSats: 0, nativeDisplay: "0.00 ZEC", totalMsat: 0, totalPiconero: 0n, totalZatoshi: 0n },
  };

  const fiatAccum = new Map<string, { count: number; totalMinor: number }>();
  const listingAccum = new Map<string, { title: string; unitsSold: number; orders: Set<string>; revenueSats: number }>();

  let confirmedOrders = 0;
  let awaitingPaymentOrders = 0;
  let unfulfilledOrders = 0;
  let shippedOrders = 0;
  let completedOrders = 0;
  let totalConfirmedSats = 0;
  let unquotedOrders = 0;
  let unquotedSats = 0;

  for (const sale of filtered) {
    if (sale.status === "Awaiting payment" || sale.status === "Payment seen") {
      awaitingPaymentOrders++;
      continue;
    }
    if (!CONFIRMED_STATUSES.has(sale.status)) continue;

    confirmedOrders++;
    if (sale.status === "Paid") unfulfilledOrders++;
    else if (sale.status === "Shipped") shippedOrders++;
    else if (sale.status === "Completed") completedOrders++;

    totalConfirmedSats += sale.totalSats;
    const rail = saleRail(sale);
    const bucket = byCoin[rail];
    bucket.count++;
    bucket.totalSats += sale.totalSats;
    if (rail === "ln" && sale.lightning) {
      bucket.totalMsat += sale.lightning.amountMsat;
    } else if (rail === "xmr" && sale.xmr) {
      bucket.totalPiconero += BigInt(sale.xmr.amountPiconero);
    } else if (rail === "zec" && sale.zcash) {
      bucket.totalZatoshi += parseZecToZatoshi(sale.zcash.amountZec);
    }

    if (sale.quote && sale.quote.currency) {
      const code = sale.quote.currency.toUpperCase();
      const prev = fiatAccum.get(code) ?? { count: 0, totalMinor: 0 };
      prev.count++;
      prev.totalMinor += sale.quote.total;
      fiatAccum.set(code, prev);
    } else {
      unquotedOrders++;
      unquotedSats += sale.totalSats;
    }

    for (const line of sale.lines) {
      const key = line.listingId || line.listingHash || line.title;
      const existing = listingAccum.get(key) ?? {
        title: line.title,
        unitsSold: 0,
        orders: new Set<string>(),
        revenueSats: 0,
      };
      existing.unitsSold += line.quantity;
      existing.orders.add(sale.id);
      existing.revenueSats += line.priceSats * line.quantity;
      listingAccum.set(key, existing);
    }
  }

  byCoin.btc.nativeDisplay = `${byCoin.btc.totalSats.toLocaleString("en-US")} sats`;
  byCoin.ln.nativeDisplay = byCoin.ln.totalMsat > 0
    ? formatMsatAsSats(byCoin.ln.totalMsat)
    : `${byCoin.ln.totalSats.toLocaleString("en-US")} sats`;
  byCoin.xmr.nativeDisplay = `${formatPiconero(byCoin.xmr.totalPiconero)} XMR`;
  byCoin.zec.nativeDisplay = `${formatZatoshi(byCoin.zec.totalZatoshi)} ZEC`;

  const byFiat: FiatGmv[] = Array.from(fiatAccum.entries())
    .sort((a, b) => b[1].totalMinor - a[1].totalMinor || a[0].localeCompare(b[0]))
    .map(([currency, agg]) => {
      const aovMinor = agg.count > 0 ? Math.round(agg.totalMinor / agg.count) : 0;
      return {
        currency,
        count: agg.count,
        totalMinor: agg.totalMinor,
        aovMinor,
        formattedTotal: formatMinorFiat(agg.totalMinor, currency),
        formattedAov: formatMinorFiat(aovMinor, currency),
      };
    });

  const topListings: TopListingRow[] = Array.from(listingAccum.entries())
    .map(([key, agg]) => ({
      key,
      title: agg.title,
      unitsSold: agg.unitsSold,
      orderCount: agg.orders.size,
      revenueSats: agg.revenueSats,
    }))
    .sort((a, b) => b.revenueSats - a.revenueSats || b.unitsSold - a.unitsSold || a.title.localeCompare(b.title))
    .slice(0, 10);

  return {
    totalOrders: filtered.length,
    confirmedOrders,
    awaitingPaymentOrders,
    unfulfilledOrders,
    shippedOrders,
    completedOrders,
    totalConfirmedSats,
    aovSats: confirmedOrders > 0 ? Math.round(totalConfirmedSats / confirmedOrders) : 0,
    byCoin,
    byFiat,
    unquotedOrders,
    unquotedSats,
    topListings,
  };
}

// ── Browser Download / Print Helpers ────────────────────────────────────────

export function downloadTextFile(filename: string, content: string, mimeType: string): void {
  if (typeof document === "undefined" || typeof Blob === "undefined") return;
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function satsToDisplayFiat(sats: number, rates: RateTable, currency: CurrencyCode): string | null {
  const rate = rates[currency];
  if (!rate || rate <= 0) return null;
  const major = (sats / 100_000_000) * rate;
  const digits = currencyDecimals(currency);
  return formatMinorFiat(Math.round(major * 10 ** digits), currency);
}
