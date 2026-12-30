import { useEffect, useMemo, useRef, useState, type ChangeEvent, type FormEvent, type KeyboardEvent } from "react";
import { CARRIER_OPTIONS } from "../shipment";
import type { Sale } from "../seller";
import {
  buildAccountingCsv,
  buildPackingSlipHtml,
  downloadTextFile,
  executeBulkFulfillment,
  MAX_ORDER_TAG_CHARS,
  MAX_ORDER_TAGS,
  MAX_PRIVATE_NOTE_CHARS,
  parseTagInput,
  parseTrackingCsv,
  planBulkFulfillment,
  saveSellerNote,
  type BulkFulfillOutcome,
  type PlannedFulfillment,
  type SellerNote,
  type SellerNotesMap,
  type TrackingCsvRow,
} from "../sellerReports";

// ── Packing Slip Preview & Print Modal ──────────────────────────────────────

export function PackingSlipModal({
  sales,
  storeName,
  onClose,
}: {
  sales: Sale[];
  storeName?: string;
  onClose: () => void;
}) {
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const html = useMemo(() => buildPackingSlipHtml(sales, { storeName }), [sales, storeName]);
  const title = sales.length === 1
    ? `Packing slip — #${sales[0].id.slice(0, 8)}`
    : `Packing slips (${sales.length} orders)`;

  function handlePrint() {
    const win = iframeRef.current?.contentWindow;
    if (win) {
      win.focus();
      win.print();
      return;
    }
    const popup = window.open("", "_blank", "noopener,noreferrer");
    if (popup) {
      popup.document.open();
      popup.document.write(html);
      popup.document.close();
      popup.focus();
      popup.print();
    }
  }

  function handleDownload() {
    const stamp = new Date().toISOString().slice(0, 10);
    const name = sales.length === 1
      ? `packing-slip-${sales[0].id.slice(0, 8)}.html`
      : `packing-slips-${sales.length}-${stamp}.html`;
    downloadTextFile(name, html, "text/html;charset=utf-8");
  }

  return (
    <div className="ob-wb-modal-backdrop" role="dialog" aria-modal="true" aria-label={title}>
      <div className="ob-wb-modal ob-wb-slip-modal">
        <header className="ob-wb-modal-header">
          <div>
            <h2>{title}</h2>
            <p className="ob-wb-muted">Escaped HTML · No external assets · Private notes excluded</p>
          </div>
          <div className="ob-wb-modal-actions">
            <button type="button" className="ob-primary" onClick={handlePrint}>Print</button>
            <button type="button" className="ob-secondary" onClick={handleDownload}>Download HTML</button>
            <button type="button" className="ob-secondary" onClick={onClose}>Close</button>
          </div>
        </header>
        <iframe
          ref={iframeRef}
          className="ob-wb-slip-frame"
          title="Packing slip preview"
          sandbox="allow-modals"
          srcDoc={html}
        />
      </div>
    </div>
  );
}

// ── Private Seller Notes & Tags Panel (Local Vault Only) ────────────────────

export function PrivateNotePanel({
  saleId,
  initial,
  onSaved,
}: {
  saleId: string;
  initial?: SellerNote;
  onSaved: (saleId: string, entry: SellerNote) => void;
}) {
  const [note, setNote] = useState(initial?.note ?? "");
  const [tags, setTags] = useState<string[]>(initial?.tags ?? []);
  const [tagDraft, setTagDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [savedAt, setSavedAt] = useState<number>(initial?.updatedAt ?? 0);

  useEffect(() => {
    setNote(initial?.note ?? "");
    setTags(initial?.tags ?? []);
    setSavedAt(initial?.updatedAt ?? 0);
    setError("");
  }, [saleId, initial?.note, initial?.updatedAt, initial?.tags?.join(",")]);

  function addTagsFromDraft() {
    if (!tagDraft.trim()) return;
    const merged = parseTagInput([...tags, ...parseTagInput(tagDraft)].join(","));
    setTags(merged);
    setTagDraft("");
  }

  function onTagKeyDown(e: KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Enter" || e.key === ",") {
      e.preventDefault();
      addTagsFromDraft();
    }
  }

  function removeTag(target: string) {
    setTags(prev => prev.filter(t => t !== target));
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    const nextTags = tagDraft.trim()
      ? parseTagInput([...tags, ...parseTagInput(tagDraft)].join(","))
      : tags;
    setTags(nextTags);
    setTagDraft("");
    setBusy(true);
    setError("");
    try {
      const saved = await saveSellerNote(saleId, note, nextTags);
      setNote(saved.note);
      setTags(saved.tags);
      setSavedAt(saved.updatedAt);
      onSaved(saleId, saved);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save private note.");
    } finally {
      setBusy(false);
    }
  }

  return (
    <form className="ob-wb-private-note" onSubmit={e => void submit(e)} aria-label="Private seller notes">
      <div className="ob-wb-private-head">
        <h3>Private seller notes</h3>
        <span className="ob-wb-private-badge">Local vault only · Never sent to buyer</span>
      </div>
      <div className="ob-wb-tag-editor">
        <div className="ob-wb-tag-list" aria-label="Order tags">
          {tags.map(tag => (
            <span className="ob-wb-tag-chip" key={tag}>
              <span>{tag}</span>
              <button
                type="button"
                aria-label={`Remove tag ${tag}`}
                onClick={() => removeTag(tag)}
              >
                ×
              </button>
            </span>
          ))}
        </div>
        <div className="ob-wb-tag-input-row">
          <input
            type="text"
            aria-label="Add order tag"
            placeholder="Add tag (e.g. VIP, fragile, graded) and press Enter"
            maxLength={MAX_ORDER_TAG_CHARS}
            disabled={tags.length >= MAX_ORDER_TAGS}
            value={tagDraft}
            onChange={e => setTagDraft(e.target.value)}
            onKeyDown={onTagKeyDown}
          />
          <button
            type="button"
            className="ob-secondary"
            disabled={!tagDraft.trim() || tags.length >= MAX_ORDER_TAGS}
            onClick={addTagsFromDraft}
          >
            Add tag
          </button>
        </div>
      </div>
      <label className="ob-field ob-field-wide">
        <span>Private note</span>
        <textarea
          aria-label="Private seller note"
          rows={3}
          maxLength={MAX_PRIVATE_NOTE_CHARS}
          placeholder="Internal packing instructions, provenance, or reminder (stored encrypted in seller_notes.obv)"
          value={note}
          onChange={e => setNote(e.target.value)}
        />
      </label>
      {error && <p className="ob-form-error" role="alert">{error}</p>}
      <div className="ob-wb-private-actions">
        <button type="submit" className="ob-primary" disabled={busy}>
          {busy ? "Saving…" : "Save private note"}
        </button>
        {savedAt > 0 && !busy && (
          <span className="ob-wb-muted" role="status">
            Saved to local vault
          </span>
        )}
      </div>
    </form>
  );
}

// ── Fulfillment Workbench Bar, Bulk Fulfill & Tracking CSV Import ───────────

type BulkDraft = { carrier: string; tracking: string; note: string };

export function FulfillmentWorkbench({
  allSales,
  selectedIds,
  notesBySale,
  storeName,
  onClearSelection,
  onSalesUpdated,
}: {
  allSales: Sale[];
  selectedIds: Set<string>;
  notesBySale: SellerNotesMap;
  storeName?: string;
  onClearSelection: () => void;
  onSalesUpdated: (updated: Sale[]) => void;
}) {
  const [mode, setMode] = useState<"none" | "bulk" | "csv">("none");
  const [slipSales, setSlipSales] = useState<Sale[] | null>(null);
  const [includePrivateInCsv, setIncludePrivateInCsv] = useState(true);

  // Bulk fulfill state
  const [defaultCarrier, setDefaultCarrier] = useState("USPS");
  const [bulkDrafts, setBulkDrafts] = useState<Record<string, BulkDraft>>({});
  const [bulkBusy, setBulkBusy] = useState(false);
  const [bulkResults, setBulkResults] = useState<BulkFulfillOutcome[] | null>(null);

  // CSV import state
  const [csvText, setCsvText] = useState("");
  const [csvCarrier, setCsvCarrier] = useState("USPS");
  const [csvBusy, setCsvBusy] = useState(false);
  const [csvResults, setCsvResults] = useState<BulkFulfillOutcome[] | null>(null);

  const selectedSales = useMemo(
    () => allSales.filter(sale => selectedIds.has(sale.id)),
    [allSales, selectedIds],
  );
  const selectedPaidCount = useMemo(
    () => selectedSales.filter(sale => sale.status === "Paid").length,
    [selectedSales],
  );

  // Build plan for manual bulk fulfill
  const bulkPlan: PlannedFulfillment[] = useMemo(() => {
    const rows: TrackingCsvRow[] = selectedSales.map((sale, idx) => {
      const draft = bulkDrafts[sale.id];
      return {
        lineNumber: idx + 1,
        rawOrderId: sale.id,
        carrier: draft?.carrier ?? defaultCarrier,
        tracking: draft?.tracking ?? "",
        note: draft?.note ?? "",
        content: "",
      };
    });
    return planBulkFulfillment(rows, allSales, defaultCarrier);
  }, [selectedSales, bulkDrafts, defaultCarrier, allSales]);

  // Build plan for tracking CSV import
  const csvParsed = useMemo(() => (csvText.trim() ? parseTrackingCsv(csvText) : { rows: [], errors: [] }), [csvText]);
  const csvPlan = useMemo(
    () => planBulkFulfillment(csvParsed.rows, allSales, csvCarrier),
    [csvParsed.rows, allSales, csvCarrier],
  );

  function updateDraft(id: string, patch: Partial<BulkDraft>) {
    setBulkDrafts(prev => ({
      ...prev,
      [id]: {
        carrier: prev[id]?.carrier ?? defaultCarrier,
        tracking: prev[id]?.tracking ?? "",
        note: prev[id]?.note ?? "",
        ...patch,
      },
    }));
  }

  function exportCsv(targetSales: Sale[], label: string) {
    const csv = buildAccountingCsv(targetSales, notesBySale, { includePrivateNotes: includePrivateInCsv });
    const stamp = new Date().toISOString().slice(0, 10);
    downloadTextFile(`openbazaar-${label}-${stamp}.csv`, csv, "text/csv;charset=utf-8");
  }

  async function runBulkFulfill() {
    if (bulkBusy) return;
    setBulkBusy(true);
    setBulkResults(null);
    try {
      const results = await executeBulkFulfillment(bulkPlan);
      setBulkResults(results);
      const updated = results.flatMap(r => (r.sale ? [r.sale] : []));
      if (updated.length > 0) onSalesUpdated(updated);
    } finally {
      setBulkBusy(false);
    }
  }

  async function runCsvImport() {
    if (csvBusy) return;
    setCsvBusy(true);
    setCsvResults(null);
    try {
      const results = await executeBulkFulfillment(csvPlan);
      setCsvResults(results);
      const updated = results.flatMap(r => (r.sale ? [r.sale] : []));
      if (updated.length > 0) onSalesUpdated(updated);
    } finally {
      setCsvBusy(false);
    }
  }

  function handleCsvFile(e: ChangeEvent<HTMLInputElement>) {
    const file = e.target.files?.[0];
    if (!file) return;
    void file.text().then(content => {
      setCsvText(content);
      setCsvResults(null);
    });
  }

  const readyBulkCount = bulkPlan.filter(p => p.status === "ready").length;
  const readyCsvCount = csvPlan.filter(p => p.status === "ready").length;

  return (
    <div className="ob-wb-container">
      <div className="ob-wb-bar" role="region" aria-label="Fulfillment tools">
        <div className="ob-wb-bar-actions">
          <button
            type="button"
            className="ob-secondary"
            aria-expanded={mode === "csv"}
            onClick={() => { setMode(mode === "csv" ? "none" : "csv"); setCsvResults(null); }}
          >
            Import tracking CSV
          </button>
          <button
            type="button"
            className="ob-secondary"
            disabled={allSales.length === 0}
            onClick={() => exportCsv(allSales, "accounting")}
          >
            Export accounting CSV
          </button>
          <label className="ob-wb-checkbox-inline">
            <input
              type="checkbox"
              checked={includePrivateInCsv}
              onChange={e => setIncludePrivateInCsv(e.target.checked)}
            />
            <span>Include private notes</span>
          </label>
        </div>
      </div>

      {selectedSales.length > 0 && (
        <div className="ob-wb-bulk-bar" role="region" aria-label="Selected order actions">
          <span className="ob-wb-bulk-count">
            <strong>{selectedSales.length}</strong> selected ({selectedPaidCount} paid ready to ship)
          </span>
          <div className="ob-wb-bulk-actions">
            <button
              type="button"
              className="ob-primary"
              onClick={() => { setMode(mode === "bulk" ? "none" : "bulk"); setBulkResults(null); }}
            >
              Bulk fulfill ({selectedPaidCount})
            </button>
            <button
              type="button"
              className="ob-secondary"
              onClick={() => setSlipSales(selectedSales)}
            >
              Packing slips ({selectedSales.length})
            </button>
            <button
              type="button"
              className="ob-secondary"
              onClick={() => exportCsv(selectedSales, "selected-orders")}
            >
              Export selected CSV
            </button>
            <button type="button" className="ob-text-link" onClick={() => { setMode("none"); onClearSelection(); }}>
              Clear
            </button>
          </div>
        </div>
      )}

      {mode === "bulk" && selectedSales.length > 0 && (
        <section className="ob-wb-panel" aria-label="Bulk fulfill selected orders">
          <header className="ob-wb-panel-header">
            <div>
              <h3>Bulk fulfill selected orders</h3>
              <p className="ob-wb-muted">
                Calls <code>POST /sales/&#123;id&#125;/fulfill</code> for each paid order. Unpaid orders are skipped; retrying is idempotent.
              </p>
            </div>
            <label className="ob-wb-inline-field">
              <span>Default carrier</span>
              <select value={defaultCarrier} onChange={e => setDefaultCarrier(e.target.value)}>
                {CARRIER_OPTIONS.map(opt => (
                  <option key={opt.value} value={opt.value}>{opt.label}</option>
                ))}
              </select>
            </label>
          </header>
          <div className="ob-wb-table-wrap">
            <table className="ob-wb-table">
              <thead>
                <tr>
                  <th>Order</th>
                  <th>Status</th>
                  <th>Carrier</th>
                  <th>Tracking number</th>
                  <th>Note to buyer</th>
                  <th>Plan</th>
                </tr>
              </thead>
              <tbody>
                {bulkPlan.map(item => {
                  const sale = item.sale!;
                  const draft = bulkDrafts[sale.id];
                  const editable = item.status === "ready";
                  return (
                    <tr key={sale.id}>
                      <td><strong>#{sale.id.slice(0, 8)}</strong><div className="ob-wb-muted">{sale.lines.map(l => l.title).join(", ")}</div></td>
                      <td>{sale.status}</td>
                      <td>
                        <input
                          type="text"
                          aria-label={`Carrier for ${sale.id.slice(0, 8)}`}
                          value={draft?.carrier ?? defaultCarrier}
                          disabled={!editable || bulkBusy}
                          maxLength={60}
                          onChange={e => updateDraft(sale.id, { carrier: e.target.value })}
                        />
                      </td>
                      <td>
                        <input
                          type="text"
                          aria-label={`Tracking for ${sale.id.slice(0, 8)}`}
                          placeholder="Tracking number"
                          value={draft?.tracking ?? ""}
                          disabled={!editable || bulkBusy}
                          maxLength={100}
                          onChange={e => updateDraft(sale.id, { tracking: e.target.value })}
                        />
                      </td>
                      <td>
                        <input
                          type="text"
                          aria-label={`Note for ${sale.id.slice(0, 8)}`}
                          placeholder="Optional"
                          value={draft?.note ?? ""}
                          disabled={!editable || bulkBusy}
                          maxLength={1000}
                          onChange={e => updateDraft(sale.id, { note: e.target.value })}
                        />
                      </td>
                      <td>
                        <span className={`ob-wb-pill is-${item.status}`}>{item.reason}</span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {bulkResults && (
            <div className="ob-wb-result-summary" role="status">
              Fulfilled: {bulkResults.filter(r => r.outcome === "fulfilled").length} ·
              Already fulfilled: {bulkResults.filter(r => r.outcome === "already_fulfilled").length} ·
              Skipped: {bulkResults.filter(r => r.outcome === "skipped").length} ·
              Failed: {bulkResults.filter(r => r.outcome === "failed").length}
            </div>
          )}
          <div className="ob-wb-panel-actions">
            <button
              type="button"
              className="ob-primary"
              disabled={bulkBusy || readyBulkCount === 0}
              onClick={() => void runBulkFulfill()}
            >
              {bulkBusy ? "Fulfilling…" : `Fulfill ${readyBulkCount} paid ${readyBulkCount === 1 ? "order" : "orders"}`}
            </button>
            <button type="button" className="ob-secondary" onClick={() => setMode("none")}>Close</button>
          </div>
        </section>
      )}

      {mode === "csv" && (
        <section className="ob-wb-panel" aria-label="Import tracking CSV">
          <header className="ob-wb-panel-header">
            <div>
              <h3>Import carrier &amp; tracking CSV</h3>
              <p className="ob-wb-muted">
                Columns: <code>order_id,carrier,tracking_number,note</code> (supports full order IDs or 8-char <code>#prefix</code>).
              </p>
            </div>
            <label className="ob-wb-inline-field">
              <span>Fallback carrier</span>
              <select value={csvCarrier} onChange={e => setCsvCarrier(e.target.value)}>
                {CARRIER_OPTIONS.map(opt => (
                  <option key={opt.value} value={opt.value}>{opt.label}</option>
                ))}
              </select>
            </label>
          </header>
          <div className="ob-wb-csv-inputs">
            <label className="ob-secondary ob-wb-file-btn">
              <span>Choose CSV file</span>
              <input type="file" accept=".csv,text/csv" onChange={handleCsvFile} />
            </label>
            <textarea
              aria-label="Tracking CSV content"
              rows={5}
              placeholder={"order_id,carrier,tracking_number,note\n#a1b2c3d4,USPS,9400111899223344556677,Packed safely"}
              value={csvText}
              onChange={e => { setCsvText(e.target.value); setCsvResults(null); }}
            />
          </div>
          {csvParsed.errors.length > 0 && (
            <ul className="ob-form-error" role="alert">
              {csvParsed.errors.map((err, i) => <li key={i}>{err}</li>)}
            </ul>
          )}
          {csvPlan.length > 0 && (
            <div className="ob-wb-table-wrap">
              <table className="ob-wb-table">
                <thead>
                  <tr>
                    <th>Row</th>
                    <th>Order ID</th>
                    <th>Order status</th>
                    <th>Carrier</th>
                    <th>Tracking</th>
                    <th>Validation</th>
                  </tr>
                </thead>
                <tbody>
                  {csvPlan.map(item => (
                    <tr key={`${item.lineNumber}-${item.rawOrderId}`}>
                      <td>{item.lineNumber}</td>
                      <td><code>{item.sale ? `#${item.sale.id.slice(0, 8)}` : item.rawOrderId}</code></td>
                      <td>{item.sale?.status ?? "—"}</td>
                      <td>{item.carrier || "—"}</td>
                      <td><code>{item.tracking || "—"}</code></td>
                      <td><span className={`ob-wb-pill is-${item.status}`}>{item.reason}</span></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
          {csvResults && (
            <div className="ob-wb-result-summary" role="status">
              Fulfilled: {csvResults.filter(r => r.outcome === "fulfilled").length} ·
              Already fulfilled: {csvResults.filter(r => r.outcome === "already_fulfilled").length} ·
              Skipped: {csvResults.filter(r => r.outcome === "skipped").length} ·
              Failed: {csvResults.filter(r => r.outcome === "failed").length}
            </div>
          )}
          <div className="ob-wb-panel-actions">
            <button
              type="button"
              className="ob-primary"
              disabled={csvBusy || readyCsvCount === 0}
              onClick={() => void runCsvImport()}
            >
              {csvBusy ? "Fulfilling…" : `Fulfill ${readyCsvCount} matched ${readyCsvCount === 1 ? "order" : "orders"}`}
            </button>
            <button type="button" className="ob-secondary" onClick={() => setMode("none")}>Close</button>
          </div>
        </section>
      )}

      {slipSales && (
        <PackingSlipModal
          sales={slipSales}
          storeName={storeName}
          onClose={() => setSlipSales(null)}
        />
      )}
    </div>
  );
}
