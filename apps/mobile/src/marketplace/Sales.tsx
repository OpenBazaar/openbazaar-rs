import { useEffect, useRef, useState, type FormEvent } from "react";
import type { CurrencyCode, RateTable } from "../catalog";
import { EXTERNAL_TX_NOTE } from "../nodeWallet";
import { decideReturn, fetchSales, fulfillSale, sendSaleMessage, type Sale } from "../seller";
import { fetchSellerNotes, railDisplayName, saleRail, type SellerNote, type SellerNotesMap } from "../sellerReports";
import { returnStateLabel } from "../returnCase";
import { useNodeResource } from "../useNodeResource";
import { orderTime, sameOrderSnapshot, salesRefreshInterval, type OrderListRow } from "../orderList";
import { Empty, Icon, Money } from "./Marketplace";
import { OfferInbox } from "./OfferInbox";
import { PageHeading } from "./PageHeading";
import { OrderWorkspace, type OrderWorkspaceState } from "./OrderWorkspace";
import { InfoTip } from "./InfoTip";
import { CopyAddress, CopyButton } from "./CopyAddress";
import { CARRIER_OPTIONS } from "../shipment";
import { TrackingTimeline } from "./TrackingTimeline";
import { MessageThread } from "./MessageThread";
import { ReturnCase } from "./ReturnCase";
import { FulfillmentWorkbench, PackingSlipModal, PrivateNotePanel } from "./FulfillmentTools";
import { SalesReport } from "./SalesReport";


/** Sales, polled while the node is a store. Calls `onNew` once for each sale that appears. */
export function useSales(enabled: boolean, onNew: (sale: Sale) => void, viewingSales = true) {
  const resource = useNodeResource(fetchSales, data => salesRefreshInterval(data, viewingSales), enabled, undefined, sameOrderSnapshot);
  const wasViewing = useRef(viewingSales);
  useEffect(() => {
    if (viewingSales && !wasViewing.current) void resource.refresh();
    wasViewing.current = viewingSales;
  }, [viewingSales, resource.refresh]);
  const seen = useRef<Set<string> | null>(null);
  const notify = useRef(onNew);
  notify.current = onNew;
  useEffect(() => {
    const sales = resource.data;
    if (!sales) return;
    if (seen.current) for (const sale of sales) if (!seen.current.has(sale.id)) notify.current(sale);
    seen.current = new Set(sales.map(sale => sale.id));
  }, [resource.data]);
  return resource;
}
export type SalesResource = ReturnType<typeof useSales>;

/** The buyer says it paid, or the chain shows it unconfirmed; not paid until a block. */
function paymentSent(sale: Sale): boolean {
  return sale.status === "Payment seen" || (sale.status === "Awaiting payment" && !!sale.sentTxid);
}

function TxId({ txid }: { txid: string }) {
  return <div className="ob-transaction-value"><code>{txid}</code><div className="ob-transaction-actions"><CopyButton value={txid} label="Copy transaction ID"/><InfoTip label="Transaction privacy">{EXTERNAL_TX_NOTE}</InfoTip></div></div>;
}

function deliverySummary(sale: Sale): string {
  const quantity = sale.lines.reduce((sum, line) => sum + line.quantity, 0);
  const delivery = sale.lines.some(line => line.kind === "physical") ? "Physical delivery" : "Digital delivery";
  return `${quantity} ${quantity === 1 ? "item" : "items"} · ${delivery}`;
}

function saleRailLabel(sale: Sale): string | undefined {
  if (sale.zcash || sale.xmr || sale.lightning || sale.address) return railDisplayName(saleRail(sale));
  return undefined;
}

type FulfillmentDraft = { carrier: string; tracking: string; note: string; content: string };
type Drafts = Map<string, FulfillmentDraft>;

function FulfillForm({ sale, onDone, drafts }: { sale: Sale; onDone: (sale: Sale) => void; drafts: Drafts }) {
  const digital = sale.lines.some(line => line.kind === "digital");
  const physical = sale.lines.some(line => line.kind === "physical");
  const initial = drafts.get(sale.id);
  const knownCarrier = CARRIER_OPTIONS.some(option => option.value === initial?.carrier);
  const [carrierChoice, setCarrierChoice] = useState(initial?.carrier ? (knownCarrier ? initial.carrier : "Other") : "USPS");
  const [customCarrier, setCustomCarrier] = useState(knownCarrier ? "" : initial?.carrier ?? "");
  const carrier = carrierChoice === "Other" ? customCarrier : carrierChoice;
  const [tracking, setTracking] = useState(initial?.tracking ?? ""), [note, setNote] = useState(initial?.note ?? ""), [content, setContent] = useState(initial?.content ?? "");
  useEffect(() => {
    if (tracking || note || content || (carrier && carrier !== "USPS")) drafts.set(sale.id, { carrier, tracking, note, content });
    else drafts.delete(sale.id);
  }, [drafts, sale.id, carrier, tracking, note, content]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    if (digital && !physical && !content.trim()) {
      setError("Add the download link, key, or file details the buyer needs.");
      return;
    }
    setBusy(true);
    setError("");
    try {
      const updated = await fulfillSale(sale.id, { carrier, tracking, note, content });
      drafts.delete(sale.id);
      onDone(updated);
    } catch (err) {
      setError(err instanceof Error ? err.message : "The order could not be marked as sent.");
    } finally {
      setBusy(false);
    }
  }
  return <form className="ob-fulfill" onSubmit={e => void submit(e)} aria-label="Mark as sent">
    <h3>{physical ? "Ship this order" : "Deliver this order"}</h3>
    <div className="ob-field-grid">
      {physical && <label className="ob-field"><span>Carrier</span><select value={carrierChoice} onChange={e => setCarrierChoice(e.target.value)}>{CARRIER_OPTIONS.map(option => <option key={option.value} value={option.value}>{option.label}</option>)}</select></label>}
      {physical && carrierChoice === "Other" && <label className="ob-field"><span>Carrier name</span><input value={customCarrier} maxLength={60} onChange={e => setCustomCarrier(e.target.value)}/></label>}
      {physical && <label className="ob-field"><span>Tracking number</span><input value={tracking} maxLength={100} onChange={e => setTracking(e.target.value)}/></label>}
      {digital && <label className="ob-field ob-field-wide"><span>Delivery for the buyer</span><textarea value={content} maxLength={4000} placeholder="Download link, license key, or instructions" onChange={e => setContent(e.target.value)}/></label>}
      <label className="ob-field ob-field-wide"><span>Note to the buyer (optional)</span><input value={note} maxLength={1000} onChange={e => setNote(e.target.value)}/></label>
    </div>
    {error && <p className="ob-form-error" role="alert">{error}</p>}
    <div className="ob-form-actions"><button className="ob-primary" disabled={busy}>{busy ? "Sending…" : physical ? "Mark as shipped" : "Send to buyer"}</button></div>
  </form>;
}

function SaleDetail({
  sale,
  rates,
  currency,
  storeName,
  privateNote,
  onPrivateNoteSaved,
  onChange,
  drafts,
  onOpenChat,
}: {
  sale: Sale;
  rates: RateTable;
  currency: CurrencyCode;
  storeName?: string;
  privateNote?: SellerNote;
  onPrivateNoteSaved: (saleId: string, entry: SellerNote) => void;
  onChange: (sale: Sale) => void;
  drafts: Drafts;
  onOpenChat?: () => void;
}) {
  const [showSlip, setShowSlip] = useState(false);
  const physical = sale.lines.some(line => line.kind === "physical");
  const paid = sale.status === "Paid";
  const received = sale.zcash ? `${sale.zcash.receivedZec} / ${sale.zcash.amountZec} ZEC` : `${sale.receivedSats.toLocaleString("en-US")} / ${sale.totalSats.toLocaleString("en-US")} sats`;
  const pending = ["Awaiting payment", "Payment seen"].includes(sale.status);
  const title = paid ? physical ? "Ready to ship" : "Ready for digital delivery" : sale.status === "Shipped" ? "Awaiting buyer confirmation" : sale.status === "Completed" ? "Order complete" : pending ? "Awaiting confirmed payment" : sale.status;
  const description = paid ? "Payment confirmed. Prepare the delivery below." : sale.status === "Shipped" ? "The buyer can confirm receipt from their order." : sale.status === "Completed" ? "The buyer confirmed receipt." : pending ? "Keep this order on hold until payment is confirmed." : "Review the current order status before taking action.";
  const destination = <>{sale.shipTo && <><h3>Delivery address</h3><p className="ob-sale-address">{sale.shipTo}</p></>}{sale.deliveryNote && <><h3>Buyer’s note</h3><p>{sale.deliveryNote}</p></>}</>;
  const date = new Date(orderTime(sale.created));
  const rail = saleRailLabel(sale);
  const itemHeading = sale.lines.map(line => line.title).join(", ") || `Sale #${sale.id.slice(0, 8)}`;
  const attention = sale.status === "Paid" || sale.returnCase?.state === "requested";
  return (
    <div className="ob-order-detail-body ob-sale-detail">
      <header className="ob-order-detail-header">
        <div className="ob-order-detail-title">
          <div className="ob-order-detail-meta">
            <span>#{sale.id.slice(0, 8)}</span>
            <span aria-hidden="true">·</span>
            <time dateTime={date.toISOString()}>{date.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" })}</time>
            {rail && <><span aria-hidden="true">·</span><span>{rail}</span></>}
            <span aria-hidden="true">·</span>
            <span>{deliverySummary(sale)}</span>
          </div>
          <h1>{itemHeading}</h1>
        </div>
        <div className="ob-order-detail-summary-meta">
          <button type="button" className="ob-secondary" onClick={() => setShowSlip(true)}>Packing slip</button>
          <span className={`ob-order-status ${attention ? "is-actionable" : ""}`}>{sale.status}</span>
          <Money sats={sale.totalSats} rates={rates} currency={currency}/>
        </div>
      </header>
      <div className="ob-order-next"><h2>{title}</h2><p>{description}</p></div>
      <div className="ob-order-detail-grid">
        <div className="ob-order-primary">
          {paid && (sale.shipTo || sale.deliveryNote) && <section className="ob-sale-delivery-context">{destination}</section>}
          {paid && <FulfillForm sale={sale} onDone={onChange} drafts={drafts}/>}
          {sale.fulfillment && <section className="ob-order-delivery"><h3>Delivery record</h3>{physical ? <TrackingTimeline tracking={sale.tracking} carrier={sale.fulfillment.carrier} trackingNumber={sale.fulfillment.tracking}/> : <p>Delivered digitally</p>}{sale.fulfillment.note && <p>{sale.fulfillment.note}</p>}{sale.fulfillment.content && <p className="ob-sale-content">{sale.fulfillment.content}</p>}</section>}
          {sale.zcash?.expired ? <p className="ob-form-error" role="alert">The Zcash quote for this sale ran out before it was paid in full, so the sale stays unpaid. Do not ship it. What arrives at the address is still counted in the payment records.</p> : pending && !sale.fulfillment && <div className="ob-sale-payment-hold"><strong>{sale.status === "Payment seen" ? "Payment detected" : sale.sentTxid ? "Buyer reported payment" : "Payment outstanding"}</strong><p>{paymentSent(sale) ? "Wait for confirmation before fulfilling this order." : "The buyer has not completed payment. No delivery action is needed yet."}</p></div>}
          <PrivateNotePanel saleId={sale.id} initial={privateNote} onSaved={onPrivateNoteSaved} />
          <ReturnCase viewer="seller" status={sale.status} policy={sale.returnPolicy} returnCase={sale.returnCase} allowShipment={physical} onDecide={async (decision, text) => { onChange(await decideReturn(sale.id, decision, text)); }}/>
          {onOpenChat && <div className="ob-chat-inline-actions"><button type="button" className="ob-secondary ob-message-store" onClick={onOpenChat}>Open in Chat</button></div>}
          <MessageThread messages={sale.messages} viewer="seller" otherLabel="Buyer" onSend={async text => { onChange(await sendSaleMessage(sale.id, text)); }}/>
          <details className="ob-order-record">
            <summary>Payment & transaction records</summary>
            <dl className="ob-sale-facts">
              <div><dt>Received</dt><dd>{received} · {sale.confirmations} confirmations</dd></div>
              <div><dt>{sale.zcash ? "Zcash address" : "Payment address"}</dt><dd><CopyAddress value={sale.zcash?.address ?? sale.address} label={sale.zcash ? "Copy zcash address" : "Copy payment address"}/></dd></div>
              {sale.sentTxid && !sale.txids.includes(sale.sentTxid) && <div><dt>Buyer reported transaction</dt><dd><TxId txid={sale.sentTxid}/></dd></div>}
              {sale.txids.map(txid => <div key={txid}><dt>Transaction</dt><dd><TxId txid={txid}/></dd></div>)}
            </dl>
          </details>
        </div>
        <aside className="ob-order-facts-panel">
          <h3>Order summary</h3>
          <ul>{sale.lines.map((line, index) => <li key={`${line.listingHash}-${index}`}><span>{line.title}</span><span>× {line.quantity}</span></li>)}</ul>
          <dl><div><dt>Items</dt><dd><Money sats={sale.itemsSats} rates={rates} currency={currency}/></dd></div><div><dt>Shipping</dt><dd><Money sats={sale.shippingSats} rates={rates} currency={currency}/></dd></div><div><dt>Total</dt><dd><Money sats={sale.totalSats} rates={rates} currency={currency}/></dd></div></dl>
          {!paid && (sale.shipTo || sale.deliveryNote) && <details className="ob-order-record"><summary>Delivery details</summary>{destination}</details>}
          <details className="ob-order-record"><summary>Order reference</summary><code>{sale.id}</code></details>
        </aside>
      </div>
      {showSlip && <PackingSlipModal sales={[sale]} storeName={storeName} onClose={() => setShowSlip(false)} />}
    </div>
  );
}

type SalesProps = {
  sales: SalesResource;
  rates: RateTable;
  currency: CurrencyCode;
  storeName?: string;
  onSeen?: (list: Sale[]) => void;
  selectedSaleId?: string | null;
  unreadBySale?: Record<string, number>;
  onSelectSale: (id: string) => void;
  onBack: () => void;
  onOpenChat?: (saleId: string) => void;
};

export function Sales({ sales, rates, currency, storeName, onSeen, selectedSaleId = null, unreadBySale = {}, onSelectSale, onBack, onOpenChat }: SalesProps) {
  const [view, setView] = useState<"orders" | "offers" | "analytics">("orders");
  const [selectedIds, setSelectedIds] = useState<Set<string>>(() => new Set());
  const [notesBySale, setNotesBySale] = useState<SellerNotesMap>({});
  const list = sales.data ?? [];
  const seen = useRef(onSeen);
  seen.current = onSeen;
  useEffect(() => { if (sales.data) seen.current?.(sales.data); }, [sales.data]);

  // Load local-only private seller notes once and when sales list refreshes.
  useEffect(() => {
    let active = true;
    void fetchSellerNotes()
      .then(map => { if (active) setNotesBySale(map); })
      .catch(() => { /* ignore in isolated preview or offline modes */ });
    return () => { active = false; };
  }, [list.length]);

  function handleNoteSaved(saleId: string, entry: SellerNote) {
    setNotesBySale(prev => {
      const next = { ...prev };
      if (!entry.note && entry.tags.length === 0) delete next[saleId];
      else next[saleId] = entry;
      return next;
    });
  }

  function toggleSelect(id: string) {
    setSelectedIds(prev => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }

  function toggleAll(ids: string[]) {
    setSelectedIds(prev => {
      const allSelected = ids.length > 0 && ids.every(id => prev.has(id));
      const next = new Set(prev);
      if (allSelected) for (const id of ids) next.delete(id);
      else for (const id of ids) next.add(id);
      return next;
    });
  }

  function applyUpdatedSales(updatedList: Sale[]) {
    const byId = new Map(updatedList.map(s => [s.id, s]));
    sales.update(latest.current.map(item => byId.get(item.id) ?? item));
    void sales.refresh();
  }

  // Unsent fulfillment details stay in memory while the console is mounted.
  const drafts = useRef<Drafts>(new Map()).current;
  const listState = useRef<OrderWorkspaceState | null>(null);
  const latest = useRef(list);
  latest.current = list;

  if (selectedSaleId) {
    const sale = list.find(item => item.id === selectedSaleId) ?? null;
    return (
      <section className="ob-orders ob-sales ob-order-center ob-order-detail-page">
        <button type="button" className="ob-back ob-order-back" onClick={onBack}>
          <Icon name="arrow" size={16}/>Back to sales
        </button>
        {sales.error && <p className="ob-form-error" role="alert">{sales.error}</p>}
        {sales.loading && !sales.data
          ? <p role="status">Loading sale…</p>
          : !sales.data
            ? null
            : !sale
              ? <Empty icon="paper" title="Sale not found" text="This sale could not be found in your store history."><button type="button" className="ob-primary" onClick={onBack}>Back to sales</button></Empty>
              : (
                <SaleDetail
                  key={sale.id}
                  sale={sale}
                  rates={rates}
                  currency={currency}
                  storeName={storeName}
                  privateNote={notesBySale[sale.id]}
                  onPrivateNoteSaved={handleNoteSaved}
                  drafts={drafts}
                  onOpenChat={onOpenChat ? () => onOpenChat(sale.id) : undefined}
                  onChange={updated => applyUpdatedSales([updated])}
                />
              )}
      </section>
    );
  }

  const rows = list.map((sale): OrderListRow => {
    const physical = sale.lines.some(line => line.kind === "physical");
    const confirmed = ["Paid", "Shipped", "Completed"].includes(sale.status);
    return {
      id: sale.id, title: sale.lines.map(line => line.title).join(", "), subtitle: "", amount: sale.totalSats, created: sale.created,
      itemSummary: sale.lines.map(line => `${line.quantity} × ${line.title}`).join(", "), deliveryKind: physical ? "physical" : "digital",
      attention: sale.status === "Paid" || sale.returnCase?.state === "requested", awaitingPayment: ["Awaiting payment", "Payment seen"].includes(sale.status), closed: sale.status === "Completed",
      status: sale.status,
      rail: saleRailLabel(sale),
      paymentStatus: confirmed ? "Paid" : sale.status === "Payment seen" ? "Confirming" : sale.status === "Awaiting payment" ? (sale.zcash ? Number(sale.zcash.receivedZec) > 0 : sale.receivedSats > 0) ? "Partial" : sale.sentTxid ? "Reported" : "Unpaid" : "Review",
      fulfillmentStatus: sale.status === "Paid" ? "Unfulfilled" : sale.status === "Shipped" ? physical ? "Shipped" : "Delivered" : sale.status === "Completed" ? "Completed" : "On hold",
      hint: [deliverySummary(sale), sale.returnCase ? returnStateLabel(sale.returnCase.state) : ""].filter(Boolean).join(" · "),
      messageCount: sale.messages.length,
      unreadMessages: unreadBySale[sale.id] ?? 0,
    };
  });
  return <section className="ob-orders ob-sales ob-order-center">
    <PageHeading title="Sales" action={<button aria-label="Refresh sales" className="ob-secondary" disabled={sales.loading} onClick={() => void sales.refresh()}>Refresh</button>}/>
    <nav className="ob-sales-views" aria-label="Sales views">
      <button aria-current={view === "orders" ? "page" : undefined} onClick={() => setView("orders")}>Orders</button>
      <button aria-current={view === "offers" ? "page" : undefined} onClick={() => setView("offers")}>Offers</button>
      <button aria-current={view === "analytics" ? "page" : undefined} onClick={() => setView("analytics")}>Analytics</button>
    </nav>
    {sales.error && <p className="ob-form-error" role="alert">{sales.error}</p>}
    {view === "offers" ? <><h2 className="ob-offers-title">Offers</h2><OfferInbox showEmpty/></>
      : view === "analytics" ? <SalesReport sales={list} notesBySale={notesBySale} rates={rates} currency={currency} />
      : sales.loading && !sales.data ? <p role="status">Loading sales…</p>
      : !list.length ? (sales.error ? null : <Empty icon="paper" title="No sales yet" text="Orders will appear here when buyers purchase from your store."/>)
      : <>
          <FulfillmentWorkbench
            allSales={list}
            selectedIds={selectedIds}
            notesBySale={notesBySale}
            storeName={storeName}
            onClearSelection={() => setSelectedIds(new Set())}
            onSalesUpdated={applyUpdatedSales}
          />
          <OrderWorkspace
            seller
            rates={rates}
            currency={currency}
            rows={rows}
            onSelect={onSelectSale}
            savedStateRef={listState}
            selectedIds={selectedIds}
            onToggleSelect={toggleSelect}
            onToggleAll={toggleAll}
            notesBySale={notesBySale}
          />
        </>}
  </section>;
}
