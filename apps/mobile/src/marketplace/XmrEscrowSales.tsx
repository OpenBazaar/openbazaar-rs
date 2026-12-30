import { useState } from "react";
import { paired } from "../catalog";
import { useNodeResource } from "../useNodeResource";

type XmrSale = {
  id: string;
  seller: string;
  stage: string;
  status: string;
  fundingXmr: string;
  address: string;
  settlementTxid: string | null;
  releaseTxid: string | null;
  winner: string | null;
  disputeReason: string | null;
};

function parseSales(value: unknown): XmrSale[] {
  const list = value && typeof value === "object" ? (value as { sales?: unknown }).sales : null;
  if (!Array.isArray(list)) return [];
  return list.flatMap((item) => {
    const r = item && typeof item === "object" ? (item as Record<string, unknown>) : null;
    if (!r || r.rail !== "xmr" || typeof r.id !== "string") return [];
    return [{
      id: r.id,
      seller: typeof r.seller === "string" ? r.seller : "",
      stage: typeof r.stage === "string" ? r.stage : "",
      status: typeof r.status === "string" ? r.status : "",
      fundingXmr: typeof r.fundingXmr === "string" ? r.fundingXmr : "",
      address: typeof r.address === "string" ? r.address : "",
      settlementTxid: typeof r.settlementTxid === "string" ? r.settlementTxid : null,
      releaseTxid: typeof r.releaseTxid === "string" ? r.releaseTxid : null,
      winner: typeof r.winner === "string" ? r.winner : null,
      disputeReason: typeof r.disputeReason === "string" ? r.disputeReason : null,
    }];
  });
}

async function fetchXmrEscrowSales(): Promise<XmrSale[]> {
  return parseSales(await paired("/escrow/sales"));
}

/** Seller view of Monero 2-of-3 escrow sales, including opening a dispute. */
export function XmrEscrowSales() {
  const resource = useNodeResource(fetchXmrEscrowSales, 8000, true);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState("");
  const sales = resource.data ?? [];
  if (!sales.length && !resource.error) return null;
  return (
    <section className="ob-form-section" aria-label="Monero escrow sales">
      <h2>Monero escrow sales</h2>
      <p className="ob-page-intro">2-of-3 FROSTLASS escrow on stagenet. Open a dispute if the buyer should not receive the goods and you need the moderator to rule.</p>
      {resource.error && <p className="ob-form-error" role="alert">{resource.error}</p>}
      {error && <p className="ob-form-error" role="alert">{error}</p>}
      {sales.map((sale) => {
        const txid = sale.releaseTxid || sale.settlementTxid;
        const canDispute = sale.stage === "funded" || sale.status === "Funded";
        return (
          <article key={sale.id} className="ob-seller-receipt">
            <h3>{sale.seller || "Store"} · {sale.fundingXmr ? sale.fundingXmr + " XMR" : "Monero escrow"}</h3>
            <p>Status: {sale.stage === "released" ? "Released to the seller" : sale.winner === "buyer" ? "Refunded to the buyer" : sale.winner === "vendor" ? "Paid to the seller by moderator ruling" : (sale.status || sale.stage)}</p>
            {sale.address && <p>Escrow address <code>{sale.address}</code></p>}
            {sale.winner && <p>Winner: {sale.winner === "vendor" ? "seller" : sale.winner}</p>}
            {txid && <p>Settlement txid <code>{txid}</code></p>}
            {sale.disputeReason && <p>Dispute: {sale.disputeReason}</p>}
            {canDispute && (
              <button
                type="button"
                className="ob-secondary"
                disabled={busy === sale.id}
                onClick={async () => {
                  setBusy(sale.id);
                  setError("");
                  try {
                    await paired("/escrow/sales/" + encodeURIComponent(sale.id) + "/dispute", {
                      method: "POST",
                      headers: { "Content-Type": "application/json" },
                      body: JSON.stringify({ memo: "Seller opened a dispute." }),
                    });
                    await resource.refresh();
                  } catch (err) {
                    setError(err instanceof Error ? err.message : "Could not open the dispute.");
                  } finally {
                    setBusy(null);
                  }
                }}
              >
                {busy === sale.id ? "Opening dispute…" : "Open dispute"}
              </button>
            )}
          </article>
        );
      })}
    </section>
  );
}
