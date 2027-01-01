import { useEffect, useRef, useState } from "react";
import { COUNTRIES } from "../countries";
import { TAXONOMY } from "../commerceDraft";
import { PRICE_CURRENCIES, type PriceCurrency, type SellerProfile } from "../seller";
import {
  clearImportSession, confirmImportItem, fetchImportSession, formatImportPrice,
  inspectCsvHeaders, parseMinorAmount, previewCsvImport, previewShopifyUrlImport,
  publishableSelected, publishImportItem, saveImportDraft,
  type ColumnMapping, type CsvHeadersResult, type ImportDefaults, type ImportItem, type ImportSession,
} from "../catalogImport";
import { PageHeading } from "./PageHeading";
import { useLockedAction } from "./SellerKit";

type SourceTab = "shopify-csv" | "shopify-url" | "generic-csv";

const MAPPING_FIELDS: { key: keyof ColumnMapping; label: string; required?: boolean }[] = [
  { key: "title", label: "Title", required: true },
  { key: "price", label: "Price", required: true },
  { key: "stock", label: "Stock / quantity" },
  { key: "description", label: "Description" },
  { key: "sku", label: "SKU" },
  { key: "category", label: "Category" },
  { key: "condition", label: "Condition" },
  { key: "brand", label: "Brand / set" },
  { key: "image", label: "Image URL" },
  { key: "handle", label: "Unique ID / handle" },
];

const PRIVACY_DISCLOSURE = "Fetching products or images from your other shop tells that host someone is copying its catalog and can link your OpenBazaar store to your other shop. Requests go through your node's configured proxy if one is set.";

export function CatalogImport({ profile, onDone, onCancel }: { profile: SellerProfile; onDone: (message: string) => void; onCancel: () => void }) {
  const [tab, setTab] = useState<SourceTab>("shopify-csv");
  const [defaults, setDefaults] = useState<ImportDefaults>({
    shipFrom: profile.region || "United States",
    currency: "USD",
    shipping: 0,
    returnsKind: "store",
    returnsDays: 30,
    returnsSellerPays: false,
    category: "Other",
    taxonomy: 15,
  });
  const [shippingText, setShippingText] = useState("0");
  const [csvText, setCsvText] = useState("");
  const [csvName, setCsvName] = useState("");
  const [sourceName, setSourceName] = useState("");
  const [inventoryCsvText, setInventoryCsvText] = useState("");
  const [inventoryCsvName, setInventoryCsvName] = useState("");
  const [storeUrl, setStoreUrl] = useState("");
  const [urlConsent, setUrlConsent] = useState(false);
  const [imageConsent, setImageConsent] = useState(false);
  const [detected, setDetected] = useState<CsvHeadersResult | null>(null);
  const [mapping, setMapping] = useState<ColumnMapping>({});
  const [session, setSession] = useState<ImportSession | null>(null);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [publishing, setPublishing] = useState(false);
  const [publishNote, setPublishNote] = useState("");
  const [error, setError] = useState("");
  const [stockInputs, setStockInputs] = useState<Record<string, string>>({});
  const pauseRef = useRef(false);
  const { run, dialog } = useLockedAction(setError);

  useEffect(() => {
    let active = true;
    fetchImportSession().then(saved => {
      if (!active) return;
      if (saved) {
        setSession(saved);
        setImageConsent(saved.consentConfirmed);
      }
    }).catch(() => {}).finally(() => { if (active) setLoading(false); });
    return () => { active = false; };
  }, []);

  async function onPickCsv(file: File | null, isInventory = false) {
    if (!file) return;
    setError("");
    const text = await file.text();
    if (isInventory) { setInventoryCsvText(text); setInventoryCsvName(file.name); return; }
    setCsvText(text); setCsvName(file.name);
    if (tab === "generic-csv") {
      try {
        const res = await inspectCsvHeaders(text);
        setDetected(res); setMapping(res.suggestedMapping);
      } catch (err) {
        setError(err instanceof Error ? err.message : "Could not read CSV headers.");
      }
    }
  }

  async function startPreview() {
    setError("");
    const resolvedDefaults: ImportDefaults = { ...defaults, shipping: parseMinorAmount(shippingText, defaults.currency) };
    setBusy(true);
    try {
      let next: ImportSession;
      if (tab === "shopify-url") {
        if (!urlConsent) { setError("Confirm the privacy notice before fetching from your other store."); return; }
        next = await previewShopifyUrlImport({ storeUrl, defaults: resolvedDefaults, consentConfirmed: true });
        setImageConsent(true);
      } else if (tab === "shopify-csv") {
        if (!csvText.trim()) { setError("Choose a Shopify product CSV file first."); return; }
        next = await previewCsvImport({ kind: "shopify", source: "csv-store:" + (sourceName.trim() || "shopify").toLocaleLowerCase(), csv: csvText, inventoryCsv: inventoryCsvText || undefined, defaults: resolvedDefaults });
      } else {
        if (!csvText.trim()) { setError("Choose a CSV file first."); return; }
        next = await previewCsvImport({ kind: "generic", source: "csv-store:" + (sourceName.trim() || detected?.format || "generic").toLocaleLowerCase(), csv: csvText, mapping, defaults: resolvedDefaults });
      }
      setSession(next);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not parse the catalog.");
    } finally { setBusy(false); }
  }

  function updateItemInState(updated: ImportItem) {
    setSession(current => {
      if (!current) return current;
      const items = current.items.map(item => (item.handle === updated.handle ? updated : item));
      const ready = items.filter(i => i.canPublish && i.status !== "published").length;
      const withErrors = items.filter(i => i.errors.length > 0).length;
      const published = items.filter(i => i.status === "published").length;
      const drafts = items.filter(i => i.status === "draft").length;
      const failed = items.filter(i => i.status === "failed").length;
      const pending = items.filter(i => i.status === "pending").length;
      return { ...current, items, progress: { total: items.length, published, drafts, failed, pending, ready, withErrors } };
    });
  }

  async function toggleSelect(item: ImportItem) {
    setError("");
    try { updateItemInState(await confirmImportItem({ handle: item.handle, selected: !item.selected })); }
    catch (err) { setError(err instanceof Error ? err.message : "Could not update selection."); }
  }

  async function confirmStock(item: ImportItem) {
    const raw = (stockInputs[item.handle] ?? "").trim();
    if (!/^[0-9]+$/.test(raw)) { setError("Enter a whole number for stock."); return; }
    const qty = Math.max(0, Math.min(1000000, Math.floor(Number(raw))));
    if (!Number.isFinite(qty)) { setError("Enter a whole number for stock."); return; }
    setError("");
    try { updateItemInState(await confirmImportItem({ handle: item.handle, stock: qty, stockConfirmed: true })); }
    catch (err) { setError(err instanceof Error ? err.message : "Could not confirm stock."); }
  }

  async function confirmDigital(item: ImportItem) {
    setError("");
    try { updateItemInState(await confirmImportItem({ handle: item.handle, digitalConfirmed: !item.digitalConfirmed })); }
    catch (err) { setError(err instanceof Error ? err.message : "Could not update digital confirmation."); }
  }

  async function publishSelected() {
    if (!session) return;
    const queue = publishableSelected(session);
    if (!queue.length) { setError("Select at least one ready product to publish."); return; }
    if (session.hasRemoteImages && !imageConsent) { setError("Confirm the privacy notice before fetching images from your other store."); return; }
    setError(""); pauseRef.current = false; setPublishing(true);
    let publishedCount = 0;
    try {
      await run(async () => {
        for (let i = 0; i < queue.length; i++) {
          if (pauseRef.current) { setPublishNote("Paused after " + publishedCount + " published. You can resume anytime."); break; }
          const target = queue[i];
          setPublishNote("Publishing " + (i + 1) + " of " + queue.length + ": " + target.title);
          try {
            const res = await publishImportItem(target.handle, imageConsent);
            publishedCount++;
            if (res.item) updateItemInState(res.item);
          } catch (err) {
            const msg = err instanceof Error ? err.message : "Could not publish listing.";
            setSession(cur => cur ? { ...cur, items: cur.items.map(it => it.handle === target.handle ? { ...it, status: "failed", lastError: msg } : it) } : cur);
            if (msg.toLowerCase().includes("unlock")) throw err;
          }
        }
      });
      if (!pauseRef.current && publishedCount > 0) onDone("Published " + publishedCount + " imported " + (publishedCount === 1 ? "listing" : "listings"));
    } finally { setPublishing(false); }
  }

  async function saveSelectedDrafts() {
    if (!session) return;
    const queue = session.items.filter(i => i.selected && i.status !== "published");
    if (!queue.length) { setError("Select at least one product to save as a draft."); return; }
    setError(""); setBusy(true);
    let saved = 0;
    try {
      for (const item of queue) {
        await saveImportDraft(item.handle, { fetchImages: false, consentImageFetch: imageConsent });
        saved++;
        setSession(cur => cur ? { ...cur, items: cur.items.map(it => it.handle === item.handle ? { ...it, status: "draft", lastError: null } : it) } : cur);
      }
      onDone("Saved " + saved + " imported " + (saved === 1 ? "draft" : "drafts"));
    } catch (err) { setError(err instanceof Error ? err.message : "Could not save drafts."); }
    finally { setBusy(false); }
  }

  async function discardSession() {
    setError(""); await clearImportSession(); setSession(null); setPublishNote("");
  }

  const readyQueue = session ? publishableSelected(session) : [];

  return <section className="ob-store-listings ob-catalog-import">
    <PageHeading title="Import catalog" description="Bring products over from Shopify, eBay, or TCGplayer. Everything stays unpublished until you choose what to sign." action={<button className="ob-secondary" onClick={onCancel} disabled={publishing}>Back to listings</button>}/>
    {error && <p className="ob-form-error" role="alert">{error}</p>}
    {publishNote && <p className="ob-shipping-note" role="status">{publishNote}</p>}
    {loading ? <p role="status">Checking for an import in progress…</p> : !session ? <div className="ob-import-setup">
      <div className="ob-import-tabs" role="tablist" aria-label="Import source">
        <button role="tab" aria-selected={tab === "shopify-csv"} className={tab === "shopify-csv" ? "ob-primary" : "ob-secondary"} onClick={() => { setTab("shopify-csv"); setError(""); }}>Shopify CSV</button>
        <button role="tab" aria-selected={tab === "shopify-url"} className={tab === "shopify-url" ? "ob-primary" : "ob-secondary"} onClick={() => { setTab("shopify-url"); setError(""); }}>Shopify store URL</button>
        <button role="tab" aria-selected={tab === "generic-csv"} className={tab === "generic-csv" ? "ob-primary" : "ob-secondary"} onClick={() => { setTab("generic-csv"); setError(""); }}>Generic CSV (eBay / TCGplayer)</button>
      </div>
      <fieldset className="ob-import-fieldset">
        <legend>Import defaults (asked once for this batch)</legend>
        <div className="ob-import-grid">
          <label className="ob-field"><span>Ships from</span><select value={defaults.shipFrom} onChange={e => setDefaults({ ...defaults, shipFrom: e.target.value })}>{COUNTRIES.map(c => <option key={c.code} value={c.name}>{c.name}</option>)}</select></label>
          <label className="ob-field"><span>Currency</span><select value={defaults.currency} onChange={e => setDefaults({ ...defaults, currency: e.target.value as PriceCurrency })}>{PRICE_CURRENCIES.map(code => <option key={code} value={code}>{code === "SAT" ? "Sats (no variants)" : code}</option>)}</select></label>
          <label className="ob-field"><span>Default shipping ({defaults.currency})</span><input inputMode="decimal" value={shippingText} placeholder={defaults.currency === "SAT" || defaults.currency === "JPY" ? "0" : "5.00"} onChange={e => setShippingText(e.target.value)}/></label>
          <label className="ob-field"><span>Returns</span><select value={defaults.returnsKind} onChange={e => setDefaults({ ...defaults, returnsKind: e.target.value as ImportDefaults["returnsKind"] })}><option value="store">Store policy</option><option value="days">Return window (days)</option><option value="none">No returns</option></select></label>
          {defaults.returnsKind === "days" && <label className="ob-field"><span>Return days</span><input type="number" min={1} max={365} value={defaults.returnsDays} onChange={e => setDefaults({ ...defaults, returnsDays: Math.max(1, Math.min(365, Number(e.target.value) || 30)) })}/></label>}
          <label className="ob-field"><span>Fallback category</span><select value={defaults.taxonomy} onChange={e => { const id = Number(e.target.value); const found = TAXONOMY.find(t => t.id === id); setDefaults({ ...defaults, taxonomy: id, category: found?.name ?? "Other" }); }}>{TAXONOMY.map(t => <option key={t.id} value={t.id}>{t.name}</option>)}</select></label>
        </div>
      </fieldset>
      {tab === "shopify-csv" && <fieldset className="ob-import-fieldset">
        <legend>Shopify export files</legend>
        <p className="ob-field-hint">Works with both current and older Shopify product CSV headers. Parsing stays offline on your node; images are only fetched when you publish.</p>
        <label className="ob-field"><span>Shopify products CSV</span><input type="file" accept=".csv,text/csv" aria-label="Shopify products CSV" onChange={e => void onPickCsv(e.target.files?.[0] ?? null, false)}/>{csvName && <small className="ob-field-hint">Loaded: {csvName}</small>}</label>
        <label className="ob-field"><span>Shopify inventory CSV (optional, for multi-location stock)</span><input type="file" accept=".csv,text/csv" aria-label="Shopify inventory CSV" onChange={e => void onPickCsv(e.target.files?.[0] ?? null, true)}/>{inventoryCsvName && <small className="ob-field-hint">Inventory loaded: {inventoryCsvName}</small>}</label>
      </fieldset>}
      {tab === "shopify-url" && <fieldset className="ob-import-fieldset">
        <legend>Public Shopify store</legend>
        <label className="ob-field"><span>Store URL (HTTPS only)</span><input type="url" value={storeUrl} placeholder="https://your-shop.com" onChange={e => setStoreUrl(e.target.value)}/><small className="ob-field-hint">Reads /products.json across all pages. Stock quantities are not in that feed, so you will confirm stock before publishing.</small></label>
        <label className="ob-import-consent"><input type="checkbox" checked={urlConsent} onChange={e => setUrlConsent(e.target.checked)}/><span>{PRIVACY_DISCLOSURE}</span></label>
      </fieldset>}
      {tab === "generic-csv" && <fieldset className="ob-import-fieldset">
        <legend>Generic CSV (eBay, TCGplayer, or custom)</legend>
        <label className="ob-field"><span>CSV file</span><input type="file" accept=".csv,text/csv" aria-label="Generic catalog CSV" onChange={e => void onPickCsv(e.target.files?.[0] ?? null, false)}/></label>
        {detected && <><p className="ob-shipping-note">Detected format: <strong>{detected.format}</strong> ({detected.rowCount} rows)</p><div className="ob-import-grid">{MAPPING_FIELDS.map(field => <label key={field.key} className="ob-field"><span>{field.label}{field.required ? " *" : ""}</span><select value={mapping[field.key] ?? ""} onChange={e => setMapping({ ...mapping, [field.key]: e.target.value || undefined })}><option value="">— Skip —</option>{detected.headers.map(h => <option key={h} value={h}>{h}</option>)}</select></label>)}</div></>}
      </fieldset>}
      {tab !== "shopify-url" && <label className="ob-field"><span>Source store name (optional)</span><input value={sourceName} placeholder={tab === "shopify-csv" ? "shopify" : detected?.format || "generic"} onChange={e => setSourceName(e.target.value)}/><small className="ob-field-hint">Use the same name when importing again to update the same listings, even if the file name changed.</small></label>}
      <div className="ob-import-actions"><button className="ob-primary" onClick={() => void startPreview()} disabled={busy}>{busy ? "Reading catalog…" : "Preview import"}</button></div>
    </div> : <div className="ob-import-preview">
      <div className="ob-import-summary" role="status">
        <strong>{session.progress.total} {session.progress.total === 1 ? "product" : "products"}</strong>
        <span>{session.progress.ready} ready</span>
        <span>{session.progress.published} published</span>
        {session.progress.withErrors > 0 && <span className="ob-import-err-count">{session.progress.withErrors} need fixes</span>}
        {session.capacity && <span>Store capacity: {session.capacity.listingsUsed}/{session.capacity.listingsMax} listings, {session.capacity.draftsUsed}/{session.capacity.draftsMax} drafts</span>}
      </div>
      {session.hasRemoteImages && !session.consentConfirmed && <label className="ob-import-consent"><input type="checkbox" checked={imageConsent} onChange={e => setImageConsent(e.target.checked)}/><span>{PRIVACY_DISCLOSURE}</span></label>}
      <div className="ob-import-actions">
        {!publishing ? <>
          <button className="ob-primary" onClick={() => void publishSelected()} disabled={busy || readyQueue.length === 0}>{session.progress.published > 0 && session.progress.pending > 0 ? "Resume publishing (" + readyQueue.length + ")" : "Publish selected (" + readyQueue.length + ")"}</button>
          <button className="ob-secondary" onClick={() => void saveSelectedDrafts()} disabled={busy}>Save selected as drafts</button>
          <button className="ob-secondary" onClick={() => void discardSession()} disabled={busy}>Start over</button>
        </> : <button className="ob-danger" onClick={() => { pauseRef.current = true; }}>Pause publishing</button>}
      </div>
      <ul className="ob-own-listings ob-import-list">{session.items.map(item => <li key={item.handle} className="ob-own-listing ob-import-row">
        <label className="ob-default-address"><input type="checkbox" checked={item.selected} disabled={publishing || item.status === "published"} aria-label={"Select " + (item.title || item.handle)} onChange={() => void toggleSelect(item)}/></label>
        <div className="ob-import-row-body">
          <div className="ob-import-row-head">
            <strong>{item.title || item.handle}</strong>
            <span className={"ob-import-badge is-" + item.diffKind}>{item.diffKind === "new" ? "New" : item.diffKind === "updated" ? "Update" : "Unchanged"}</span>
            <span className={"ob-import-badge is-" + item.status}>{item.status}</span>
          </div>
          <div className="ob-own-listing-meta">
            <span>{formatImportPrice(item.price, session.defaults.currency)}</span>
            <span>{item.variants.length > 0 ? item.variants.length + " variants" : "Single item"}</span>
            <span>{item.imageUrls.length + item.uploadedHashes.length} {item.imageUrls.length + item.uploadedHashes.length === 1 ? "image" : "images"}</span>
            <span>{item.stockUnknown && !item.stockConfirmed ? "Stock unconfirmed" : item.stock + " in stock"}</span>
            <span>{item.category}</span>
          </div>
          {item.diffChanges.length > 0 && <p className="ob-field-hint">Diff: {item.diffChanges.join(" · ")}</p>}
          {item.stockUnknown && !item.stockConfirmed && <div className="ob-import-inline-confirm">
            <label className="ob-field"><span>Confirm stock{item.variants.length > 0 ? " (per variant)" : ""}</span><input type="number" min={0} max={1000000} value={stockInputs[item.handle] ?? ""} onChange={e => setStockInputs({ ...stockInputs, [item.handle]: e.target.value })}/></label>
            <button className="ob-secondary" onClick={() => void confirmStock(item)}>Confirm stock</button>
          </div>}
          {item.digitalNeedsConfirmation && !item.digitalConfirmed && <label className="ob-import-consent"><input type="checkbox" checked={item.digitalConfirmed} onChange={() => void confirmDigital(item)}/><span>Confirm this is a digital good (no shipping block)</span></label>}
          {item.errors.length > 0 && <ul className="ob-import-errors">{item.errors.map((err, i) => <li key={i}>{err}</li>)}</ul>}
          {item.lastError && <p className="ob-form-error" role="alert">{item.lastError}</p>}
          {item.warnings.length > 0 && <p className="ob-field-hint">Warnings: {item.warnings.join(" ")}</p>}
          {item.dropped.length > 0 && <p className="ob-field-hint">Not imported: {item.dropped.join(", ")}</p>}
        </div>
      </li>)}</ul>
    </div>}
    {dialog}
  </section>;
}
