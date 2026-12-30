import type { CurrencyCode, RateTable } from '../catalog';
import { orderTime, type OrderListRow } from '../orderList';
import type { SellerNotesMap } from '../sellerReports';
import { Money } from './Marketplace';
import { OrderMessageBadge } from './OrderWorkspace';

type Props = {
  rows: OrderListRow[];
  rates: RateTable;
  currency: CurrencyCode;
  onSelect: (id: string) => void;
  selectedIds?: Set<string>;
  onToggleSelect?: (id: string) => void;
  onToggleAll?: (ids: string[]) => void;
  notesBySale?: SellerNotesMap;
};

export function SalesLedger({ rows, rates, currency, onSelect, selectedIds, onToggleSelect, onToggleAll, notesBySale }: Props) {
  if (!rows.length) return null;
  const selectable = !!onToggleSelect && !!selectedIds;
  const visibleIds = rows.map(r => r.id);
  const allSelected = selectable && visibleIds.length > 0 && visibleIds.every(id => selectedIds.has(id));
  const someSelected = selectable && !allSelected && visibleIds.some(id => selectedIds.has(id));

  return (
    <div className="ob-sales-ledger">
      <table className="ob-sales-table">
        <caption className="ob-sr-only">Store orders</caption>
        <thead>
          <tr>
            {selectable && (
              <th scope="col" className="ob-sales-check-col">
                <input
                  type="checkbox"
                  aria-label="Select all visible orders"
                  checked={allSelected}
                  ref={el => { if (el) el.indeterminate = someSelected; }}
                  onChange={() => onToggleAll?.(visibleIds)}
                />
              </th>
            )}
            <th scope="col">Order / items</th>
            <th scope="col">Placed</th>
            <th scope="col">Payment</th>
            <th scope="col">Fulfillment</th>
            <th scope="col">Total</th>
            <th scope="col"><span className="ob-sr-only">Action</span></th>
          </tr>
        </thead>
        <tbody>
          {rows.map(row => {
            const date = new Date(orderTime(row.created));
            const action = row.attention ? (row.deliveryKind === 'digital' ? 'Deliver' : 'Ship') : 'View';
            const checked = selectable ? selectedIds.has(row.id) : false;
            const noteEntry = notesBySale?.[row.id];
            return (
              <tr
                className={`ob-order-row ${row.attention ? 'needs-action' : ''}${row.unreadMessages ? ' has-unread' : ''}${checked ? ' is-selected' : ''}`}
                key={row.id}
                onClick={() => onSelect(row.id)}
              >
                {selectable && (
                  <td className="ob-sales-check-cell" onClick={e => e.stopPropagation()}>
                    <input
                      type="checkbox"
                      aria-label={`Select order #${row.id.slice(0, 8)}`}
                      checked={checked}
                      onChange={() => onToggleSelect(row.id)}
                    />
                  </td>
                )}
                <td className="ob-sales-item">
                  <span className="ob-sales-reference">
                    <span>#{row.id.slice(0, 8)}</span>
                    {row.hint && <small>{row.hint}</small>}
                    <OrderMessageBadge count={row.messageCount} unread={row.unreadMessages}/>
                    <time className="ob-sales-compact-date" dateTime={date.toISOString()} title={date.toLocaleDateString()}>
                      {date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: '2-digit' })}
                    </time>
                  </span>
                  <strong title={row.itemSummary ?? row.title}>{row.itemSummary ?? row.title}</strong>
                  {noteEntry && (noteEntry.tags.length > 0 || noteEntry.note) && (
                    <span className="ob-wb-ledger-tags" aria-label="Private tags">
                      {noteEntry.tags.map(tag => (
                        <span className="ob-wb-tag-pill" key={tag}>{tag}</span>
                      ))}
                      {noteEntry.note && <span className="ob-wb-note-dot" title={noteEntry.note}>Note</span>}
                    </span>
                  )}
                </td>
                <td className="ob-sales-placed" data-label="Placed">
                  <time dateTime={date.toISOString()}>{date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' })}</time>
                </td>
                <td className="ob-sales-payment-cell" data-label="Payment">
                  <span className={`ob-sales-payment ${row.awaitingPayment ? 'is-pending' : ''}`}>{row.paymentStatus}</span>
                </td>
                <td className="ob-sales-state-cell" data-label="Fulfillment">
                  <span className="ob-sales-compact-payment">
                    <span className="ob-sr-only">Payment: </span>{row.paymentStatus}
                    <span className="ob-sales-state-separator" aria-hidden="true">·</span>
                  </span>
                  <span className={`ob-order-status ${row.attention ? 'is-actionable' : ''}`}>{row.fulfillmentStatus}</span>
                </td>
                <td className="ob-sales-total" data-label="Total">
                  <Money sats={row.amount} rates={rates} currency={currency}/>
                </td>
                <td className="ob-sales-action">
                  <button
                    type="button"
                    className={row.attention ? 'ob-sales-fulfill' : 'ob-sales-view'}
                    aria-label={`${action} order: ${row.title}`}
                    onClick={event => { event.stopPropagation(); onSelect(row.id); }}
                  >
                    {action}
                    <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true"><path d="m6 3 5 5-5 5"/></svg>
                  </button>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
