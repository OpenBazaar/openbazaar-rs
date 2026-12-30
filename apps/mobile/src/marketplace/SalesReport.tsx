import { useMemo, useState } from "react";
import type { CurrencyCode, RateTable } from "../catalog";
import type { OrderRange } from "../orderList";
import type { Sale } from "../seller";
import {
  buildAccountingCsv,
  computeSellerAnalytics,
  downloadTextFile,
  filterSalesByDate,
  satsToDisplayFiat,
  type SellerNotesMap,
} from "../sellerReports";
import { Empty, Money } from "./Marketplace";

type Props = {
  sales: Sale[];
  notesBySale: SellerNotesMap;
  rates: RateTable;
  currency: CurrencyCode;
};

export function SalesReport({ sales, notesBySale, rates, currency }: Props) {
  const [range, setRange] = useState<OrderRange>("all");
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const [includePrivate, setIncludePrivate] = useState(true);

  const filter = useMemo(() => ({ range, from, to }), [range, from, to]);
  const filteredSales = useMemo(() => filterSalesByDate(sales, filter), [sales, filter]);
  const report = useMemo(() => computeSellerAnalytics(sales, filter), [sales, filter]);

  function exportFilteredCsv() {
    const csv = buildAccountingCsv(filteredSales, notesBySale, { includePrivateNotes: includePrivate });
    const stamp = new Date().toISOString().slice(0, 10);
    downloadTextFile(`openbazaar-accounting-${range}-${stamp}.csv`, csv, "text/csv;charset=utf-8");
  }

  const gmvEstimate = satsToDisplayFiat(report.totalConfirmedSats, rates, currency);
  const aovEstimate = satsToDisplayFiat(report.aovSats, rates, currency);
  const coins = [report.byCoin.btc, report.byCoin.ln, report.byCoin.xmr, report.byCoin.zec];

  return (
    <section className="ob-wb-report" aria-label="Local seller analytics">
      <div className="ob-wb-report-controls">
        <div className="ob-wb-report-filters">
          <label>
            <span>Date range</span>
            <select
              aria-label="Analytics date range"
              value={range}
              onChange={e => setRange(e.target.value as OrderRange)}
            >
              <option value="all">All time</option>
              <option value="7">Last 7 days</option>
              <option value="30">Last 30 days</option>
              <option value="90">Last 90 days</option>
              <option value="custom">Custom range</option>
            </select>
          </label>
          {range === "custom" && (
            <>
              <label>
                <span>From</span>
                <input type="date" aria-label="Analytics from date" value={from} onChange={e => setFrom(e.target.value)} />
              </label>
              <label>
                <span>Through</span>
                <input type="date" aria-label="Analytics through date" min={from || undefined} value={to} onChange={e => setTo(e.target.value)} />
              </label>
            </>
          )}
        </div>
        <div className="ob-wb-report-export">
          <label className="ob-wb-checkbox-inline">
            <input type="checkbox" checked={includePrivate} onChange={e => setIncludePrivate(e.target.checked)} />
            <span>Include private notes</span>
          </label>
          <button
            type="button"
            className="ob-primary"
            disabled={filteredSales.length === 0}
            onClick={exportFilteredCsv}
          >
            Export accounting CSV ({filteredSales.length})
          </button>
        </div>
      </div>

      <p className="ob-wb-muted">
        Computed locally from your encrypted <code>sales.obv</code> vault. No tracking pixels or external analytics.
      </p>

      {sales.length === 0 ? (
        <Empty icon="paper" title="No sales data yet" text="Confirmed orders will populate your local revenue, coin breakdown, and top listings here." />
      ) : (
        <>
          <div className="ob-wb-kpi-grid">
            <article className="ob-wb-kpi-card">
              <span className="ob-wb-kpi-label">Confirmed GMV</span>
              <strong className="ob-wb-kpi-value">{report.totalConfirmedSats.toLocaleString("en-US")} sats</strong>
              {gmvEstimate && <span className="ob-wb-muted">≈ {gmvEstimate} at current rate</span>}
            </article>
            <article className="ob-wb-kpi-card">
              <span className="ob-wb-kpi-label">Confirmed orders</span>
              <strong className="ob-wb-kpi-value">{report.confirmedOrders.toLocaleString("en-US")}</strong>
              <span className="ob-wb-muted">{report.totalOrders} total · {report.awaitingPaymentOrders} awaiting payment</span>
            </article>
            <article className="ob-wb-kpi-card">
              <span className="ob-wb-kpi-label">Average order value</span>
              <strong className="ob-wb-kpi-value">{report.aovSats.toLocaleString("en-US")} sats</strong>
              {aovEstimate && <span className="ob-wb-muted">≈ {aovEstimate}</span>}
            </article>
            <article className="ob-wb-kpi-card">
              <span className="ob-wb-kpi-label">Fulfillment pipeline</span>
              <strong className="ob-wb-kpi-value">{report.unfulfilledOrders} to ship</strong>
              <span className="ob-wb-muted">{report.shippedOrders} shipped · {report.completedOrders} completed</span>
            </article>
          </div>

          <div className="ob-wb-report-columns">
            <section className="ob-wb-card">
              <h3>GMV by coin</h3>
              <table className="ob-wb-table">
                <thead>
                  <tr>
                    <th>Coin</th>
                    <th className="num">Orders</th>
                    <th className="num">Native total</th>
                    <th className="num">Sats equivalent</th>
                  </tr>
                </thead>
                <tbody>
                  {coins.map(coin => (
                    <tr key={coin.rail}>
                      <td><strong>{coin.label}</strong></td>
                      <td className="num">{coin.count}</td>
                      <td className="num">{coin.nativeDisplay}</td>
                      <td className="num">{coin.totalSats.toLocaleString("en-US")} sats</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </section>

            <section className="ob-wb-card">
              <h3>Fiat value at order time</h3>
              {report.byFiat.length === 0 ? (
                <p className="ob-wb-muted">No fiat-quoted orders in this period.</p>
              ) : (
                <table className="ob-wb-table">
                  <thead>
                    <tr>
                      <th>Currency</th>
                      <th className="num">Orders</th>
                      <th className="num">GMV (locked)</th>
                      <th className="num">AOV</th>
                    </tr>
                  </thead>
                  <tbody>
                    {report.byFiat.map(row => (
                      <tr key={row.currency}>
                        <td><strong>{row.currency}</strong></td>
                        <td className="num">{row.count}</td>
                        <td className="num">{row.formattedTotal}</td>
                        <td className="num">{row.formattedAov}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
              {report.unquotedOrders > 0 && (
                <p className="ob-wb-muted ob-wb-note-foot">
                  Plus {report.unquotedOrders} SAT-priced {report.unquotedOrders === 1 ? "order" : "orders"} ({report.unquotedSats.toLocaleString("en-US")} sats) with no fiat quote at order time.
                </p>
              )}
            </section>
          </div>

          <section className="ob-wb-card">
            <h3>Top 10 listings</h3>
            {report.topListings.length === 0 ? (
              <p className="ob-wb-muted">No confirmed line items in this date range.</p>
            ) : (
              <table className="ob-wb-table">
                <thead>
                  <tr>
                    <th>#</th>
                    <th>Listing</th>
                    <th className="num">Units sold</th>
                    <th className="num">Orders</th>
                    <th className="num">Revenue</th>
                  </tr>
                </thead>
                <tbody>
                  {report.topListings.map((item, idx) => (
                    <tr key={item.key}>
                      <td>{idx + 1}</td>
                      <td><strong>{item.title}</strong></td>
                      <td className="num">{item.unitsSold}</td>
                      <td className="num">{item.orderCount}</td>
                      <td className="num"><Money sats={item.revenueSats} rates={rates} currency={currency} /></td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </section>
        </>
      )}
    </section>
  );
}
