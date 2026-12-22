import { useEffect, useMemo, useState, type CSSProperties, type FormEvent } from "react";
import {
  dmAsOrderMessages,
  fetchConversations,
  fetchDmThread,
  replyDm,
  shortPeer,
  startDm,
  type ConversationSummary,
  type DmThread,
} from "../dms";
import { fetchOrders, type BuyerOrder } from "../catalog";
import { sendOrderMessage, sendSaleMessage, fetchSales, type Sale } from "../seller";
import { useNodeResource } from "../useNodeResource";
import { sameOrderSnapshot } from "../orderList";
import { MediaImage } from "./SellerKit";
import { Icon } from "./Marketplace";
import { MessageThread } from "./MessageThread";

export type ChatOpenRequest =
  | { kind: "dm"; peer: string; name?: string }
  | { kind: "order"; orderId: string }
  | { kind: "sale"; saleId: string };

export type ChatPeerOption = { peer: string; name: string; avatar?: string | null };

type Selected =
  | { kind: "dm"; id: string; peer: string; name: string }
  | { kind: "order"; orderId: string; name: string }
  | { kind: "sale"; saleId: string; name: string }
  | { kind: "compose"; peer: string; name: string };

function readChatWidth(): number {
  try {
    const n = Number(localStorage.getItem("ob-chat-rail-width"));
    return n >= 280 && n <= 420 ? n : 320;
  } catch {
    return 320;
  }
}

function when(at: number): string {
  if (!at) return "";
  const date = new Date(at * 1000);
  const now = new Date();
  if (date.toDateString() === now.toDateString()) {
    return date.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  }
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric" });
}

function initials(name: string): string {
  const trimmed = name.trim();
  return trimmed ? trimmed.charAt(0).toUpperCase() : "?";
}

function conversationMatches(query: string, row: ConversationSummary): boolean {
  if (!query) return true;
  const needle = query.toLowerCase();
  return (
    row.name.toLowerCase().includes(needle)
    || (row.lastMessage ?? "").toLowerCase().includes(needle)
    || row.peer.toLowerCase().includes(needle)
  );
}

function dmSeenKey(storeKey?: string): string {
  return storeKey ? `ob-dm-messages-seen:${storeKey}` : "ob-dm-messages-seen";
}

function readDmSeen(storeKey?: string): Set<string> {
  try {
    const raw = localStorage.getItem(dmSeenKey(storeKey));
    if (!raw) return new Set();
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((item): item is string => typeof item === "string"));
  } catch {
    return new Set();
  }
}

function writeDmSeen(storeKey: string | undefined, keys: Set<string>) {
  try {
    localStorage.setItem(dmSeenKey(storeKey), JSON.stringify([...keys].slice(-2000)));
  } catch {
    // Keep in-memory tracking.
  }
}

/**
 * Persistent right-hand chat rail: conversation list, DM/order/sale threads,
 * and a way to start a chat with a connected store.
 */
export function ChatRail({
  enabled,
  mobile,
  open,
  onOpenChange,
  storeKey,
  ownStoreKey,
  peers,
  openRequest,
  onOpenRequestConsumed,
  unreadOrdersById,
  unreadSalesById,
  onMarkOrderSeen,
  onMarkSaleSeen,
}: {
  enabled: boolean;
  mobile: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  storeKey?: string;
  ownStoreKey?: string;
  peers: readonly ChatPeerOption[];
  openRequest: ChatOpenRequest | null;
  onOpenRequestConsumed: () => void;
  unreadOrdersById: Record<string, number>;
  unreadSalesById: Record<string, number>;
  onMarkOrderSeen: (orderId: string) => void;
  onMarkSaleSeen: (saleId: string) => void;
}) {
  const [width, setWidth] = useState(readChatWidth);
  const [resizing, setResizing] = useState(false);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<Selected | null>(null);
  const [dmThread, setDmThread] = useState<DmThread | null>(null);
  const [composeDraft, setComposeDraft] = useState("");
  const [composeError, setComposeError] = useState("");
  const [composeBusy, setComposeBusy] = useState(false);
  const [startOpen, setStartOpen] = useState(false);
  const [dmSeen, setDmSeen] = useState<Set<string>>(() => readDmSeen(storeKey));

  useEffect(() => {
    setDmSeen(readDmSeen(storeKey));
  }, [storeKey]);

  useEffect(() => {
    try {
      localStorage.setItem("ob-chat-rail-width", String(width));
    } catch {}
  }, [width]);

  const conversations = useNodeResource(fetchConversations, 12_000, enabled);
  const orders = useNodeResource(fetchOrders, 12_000, enabled && selected?.kind === "order", undefined, sameOrderSnapshot);
  const sales = useNodeResource(fetchSales, 12_000, enabled && selected?.kind === "sale", undefined, sameOrderSnapshot);

  useEffect(() => {
    if (!openRequest || !enabled) return;
    onOpenChange(true);
    if (openRequest.kind === "dm") {
      const existing = conversations.data?.find(
        row => row.kind === "dm" && row.peer.toLowerCase() === openRequest.peer.toLowerCase(),
      );
      if (existing?.threadId) {
        setSelected({ kind: "dm", id: existing.threadId, peer: existing.peer, name: existing.name || openRequest.name || shortPeer(openRequest.peer) });
      } else {
        setSelected({
          kind: "compose",
          peer: openRequest.peer,
          name: openRequest.name || peers.find(p => p.peer === openRequest.peer)?.name || shortPeer(openRequest.peer),
        });
        setComposeDraft("");
        setComposeError("");
      }
    } else if (openRequest.kind === "order") {
      const name = conversations.data?.find(row => row.kind === "order" && row.orderId === openRequest.orderId)?.name ?? "Seller";
      setSelected({ kind: "order", orderId: openRequest.orderId, name });
    } else {
      const name = conversations.data?.find(row => row.kind === "sale" && row.saleId === openRequest.saleId)?.name ?? "Buyer";
      setSelected({ kind: "sale", saleId: openRequest.saleId, name });
    }
    onOpenRequestConsumed();
  }, [openRequest, enabled, onOpenChange, conversations.data, peers, onOpenRequestConsumed]);

  useEffect(() => {
    if (!selected || selected.kind !== "dm") {
      setDmThread(null);
      return;
    }
    let cancelled = false;
    void fetchDmThread(selected.id)
      .then(thread => {
        if (!cancelled) setDmThread(thread);
      })
      .catch(() => {
        if (!cancelled) setDmThread(null);
      });
    return () => {
      cancelled = true;
    };
  }, [selected]);

  useEffect(() => {
    if (!conversations.data) return;
    const next = new Set(dmSeen);
    let changed = false;
    for (const row of conversations.data) {
      if (row.kind !== "dm" || !row.lastAt) continue;
      const key = `${row.id}:${row.lastAt}:${row.lastMessage ?? ""}`;
      if (selected?.kind === "dm" && selected.id === row.threadId && !next.has(key)) {
        next.add(key);
        changed = true;
      }
    }
    if (changed) {
      setDmSeen(next);
      writeDmSeen(storeKey, next);
    }
  }, [conversations.data, selected, dmSeen, storeKey]);

  const unreadDmById = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const row of conversations.data ?? []) {
      if (row.kind !== "dm" || !row.threadId || !row.lastMessage) continue;
      const key = `${row.id}:${row.lastAt}:${row.lastMessage}`;
      if (!dmSeen.has(key)) counts[row.threadId] = 1;
    }
    return counts;
  }, [conversations.data, dmSeen]);

  const visible = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (conversations.data ?? []).filter(row => conversationMatches(q, row));
  }, [conversations.data, query]);

  const startPeers = useMemo(() => {
    const known = new Set((conversations.data ?? []).filter(row => row.kind === "dm").map(row => row.peer.toLowerCase()));
    return peers.filter(peer => peer.peer !== ownStoreKey && !known.has(peer.peer.toLowerCase()));
  }, [peers, conversations.data, ownStoreKey]);

  const activeOrder: BuyerOrder | null = useMemo(() => {
    if (selected?.kind !== "order" || !orders.data) return null;
    return orders.data.find(order => order.id === selected.orderId) ?? null;
  }, [selected, orders.data]);

  const activeSale: Sale | null = useMemo(() => {
    if (selected?.kind !== "sale" || !sales.data) return null;
    return sales.data.find(sale => sale.id === selected.saleId) ?? null;
  }, [selected, sales.data]);

  useEffect(() => {
    if (selected?.kind === "order") onMarkOrderSeen(selected.orderId);
    if (selected?.kind === "sale") onMarkSaleSeen(selected.saleId);
  }, [selected, onMarkOrderSeen, onMarkSaleSeen]);

  if (!enabled) return null;

  const railOpen = open;

  async function sendCompose(e: FormEvent) {
    e.preventDefault();
    if (!selected || selected.kind !== "compose" || composeBusy) return;
    const text = composeDraft.trim();
    if (!text) return;
    setComposeBusy(true);
    setComposeError("");
    try {
      const thread = await startDm(selected.peer, text);
      setDmThread(thread);
      setSelected({ kind: "dm", id: thread.id, peer: thread.peer, name: selected.name || thread.peerName || shortPeer(thread.peer) });
      setComposeDraft("");
      void conversations.refresh();
    } catch (err) {
      setComposeError(err instanceof Error ? err.message : "The message could not be sent.");
    } finally {
      setComposeBusy(false);
    }
  }

  function selectConversation(row: ConversationSummary) {
    if (row.kind === "dm" && row.threadId) {
      setSelected({ kind: "dm", id: row.threadId, peer: row.peer, name: row.name });
      const key = `${row.id}:${row.lastAt}:${row.lastMessage ?? ""}`;
      if (row.lastMessage) {
        const next = new Set(dmSeen);
        next.add(key);
        setDmSeen(next);
        writeDmSeen(storeKey, next);
      }
    } else if (row.kind === "order" && row.orderId) {
      setSelected({ kind: "order", orderId: row.orderId, name: row.name });
    } else if (row.kind === "sale" && row.saleId) {
      setSelected({ kind: "sale", saleId: row.saleId, name: row.name });
    }
    setStartOpen(false);
  }

  const threadBody = (() => {
    if (!selected) {
      return <p className="ob-chat-empty">Select a conversation, or start a chat with a connected store.</p>;
    }
    if (selected.kind === "compose") {
      return (
        <form className="ob-chat-compose" onSubmit={e => void sendCompose(e)}>
          <p className="ob-chat-compose-lead">Message {selected.name}</p>
          <label className="ob-field">
            <span>First message</span>
            <textarea
              value={composeDraft}
              maxLength={2000}
              rows={4}
              onChange={e => setComposeDraft(e.target.value)}
              placeholder="Say hello…"
            />
          </label>
          {composeError && <p className="ob-form-error" role="alert">{composeError}</p>}
          <button className="ob-primary" type="submit" disabled={composeBusy || !composeDraft.trim()}>
            {composeBusy ? "Sending…" : "Send"}
          </button>
        </form>
      );
    }
    if (selected.kind === "dm") {
      if (!dmThread) return <p className="ob-chat-empty" role="status">Loading messages…</p>;
      return (
        <MessageThread
          messages={dmAsOrderMessages(dmThread.messages)}
          viewer="buyer"
          otherLabel={selected.name}
          onSend={async text => {
            const next = await replyDm(dmThread.id, text);
            setDmThread(next);
            void conversations.refresh();
          }}
        />
      );
    }
    if (selected.kind === "order") {
      const messages = activeOrder?.remote?.messages ?? [];
      return (
        <MessageThread
          messages={messages}
          viewer="buyer"
          otherLabel={selected.name}
          onSend={async text => {
            await sendOrderMessage(selected.orderId, text);
            void orders.refresh();
            void conversations.refresh();
          }}
        />
      );
    }
    const messages = activeSale?.messages ?? [];
    return (
      <MessageThread
        messages={messages}
        viewer="seller"
        otherLabel={selected.name}
        onSend={async text => {
          await sendSaleMessage(selected.saleId, text);
          void sales.refresh();
          void conversations.refresh();
        }}
      />
    );
  })();

  return (
    <>
      {mobile && railOpen && (
        <button type="button" className="ob-chat-scrim" aria-label="Close chat" onClick={() => onOpenChange(false)} />
      )}
      <aside
        className={`ob-chat-rail${railOpen ? " is-open" : ""}${resizing ? " is-resizing" : ""}`}
        style={!mobile && railOpen ? ({ "--ob-chat-rail": `${width}px` } as CSSProperties) : undefined}
        aria-label="Chat"
        hidden={!railOpen}
        inert={!railOpen || undefined}
      >
        {!mobile && railOpen && (
          <div
            className="ob-chat-resize"
            role="separator"
            aria-label="Resize chat"
            aria-orientation="vertical"
            aria-valuemin={280}
            aria-valuemax={420}
            aria-valuenow={width}
            tabIndex={0}
            onDoubleClick={() => setWidth(320)}
            onKeyDown={e => {
              if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
                e.preventDefault();
                setWidth(w => Math.max(280, Math.min(420, w + (e.key === "ArrowLeft" ? 16 : -16))));
              }
            }}
            onPointerDown={e => {
              e.currentTarget.setPointerCapture(e.pointerId);
              setResizing(true);
            }}
            onPointerMove={e => {
              if (!e.currentTarget.hasPointerCapture(e.pointerId)) return;
              const next = Math.round(window.innerWidth - e.clientX);
              setWidth(Math.max(280, Math.min(420, next)));
            }}
            onPointerUp={e => {
              e.currentTarget.releasePointerCapture(e.pointerId);
              setResizing(false);
            }}
            onPointerCancel={() => setResizing(false)}
          />
        )}
        <header className="ob-chat-head">
          <div>
            <h2>Chat</h2>
            <p>Stores and order counterparties</p>
          </div>
          <div className="ob-chat-head-actions">
            <button type="button" className="ob-icon-button" aria-label="Start a chat" title="Start a chat" onClick={() => setStartOpen(o => !o)}>
              <Icon name="store" size={17} />
            </button>
            <button type="button" className="ob-icon-button" aria-label="Close chat" onClick={() => onOpenChange(false)}>
              <Icon name="close" size={17} />
            </button>
          </div>
        </header>
        {startOpen && (
          <div className="ob-chat-start" role="region" aria-label="Start a chat">
            {startPeers.length === 0 ? (
              <p className="ob-chat-empty">Follow a store to message it here, or open a storefront and choose Message store.</p>
            ) : (
              <ul>
                {startPeers.map(peer => (
                  <li key={peer.peer}>
                    <button
                      type="button"
                      onClick={() => {
                        setSelected({ kind: "compose", peer: peer.peer, name: peer.name });
                        setComposeDraft("");
                        setComposeError("");
                        setStartOpen(false);
                      }}
                    >
                      <span className="ob-seller-avatar" aria-hidden="true">
                        {peer.avatar ? <MediaImage hash={peer.avatar} alt="" fallback={initials(peer.name)} /> : initials(peer.name)}
                      </span>
                      <span>{peer.name}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
        <div className="ob-chat-search">
          <Icon name="search" size={16} />
          <input
            aria-label="Search conversations"
            placeholder="Search conversations"
            value={query}
            onChange={e => setQuery(e.target.value)}
          />
          {query ? (
            <button type="button" className="ob-icon-button" aria-label="Clear search" onClick={() => setQuery("")}>
              <Icon name="close" size={14} />
            </button>
          ) : null}
        </div>
        <div className="ob-chat-body">
          <ul className="ob-chat-list" aria-label="Conversations">
            {visible.length === 0 ? (
              <li className="ob-chat-empty-row">{conversations.error || "No conversations yet."}</li>
            ) : (
              visible.map(row => {
                const unread =
                  row.kind === "dm" && row.threadId
                    ? unreadDmById[row.threadId] ?? 0
                    : row.kind === "order" && row.orderId
                      ? unreadOrdersById[row.orderId] ?? 0
                      : row.kind === "sale" && row.saleId
                        ? unreadSalesById[row.saleId] ?? 0
                        : 0;
                const active =
                  (selected?.kind === "dm" && row.kind === "dm" && selected.id === row.threadId)
                  || (selected?.kind === "order" && row.kind === "order" && selected.orderId === row.orderId)
                  || (selected?.kind === "sale" && row.kind === "sale" && selected.saleId === row.saleId);
                return (
                  <li key={row.id}>
                    <button type="button" className={`ob-chat-row${active ? " is-active" : ""}`} onClick={() => selectConversation(row)}>
                      <span className="ob-chat-avatar-wrap">
                        <span className="ob-seller-avatar" aria-hidden="true">
                          {row.avatar ? <MediaImage hash={row.avatar} alt="" fallback={initials(row.name)} /> : initials(row.name)}
                        </span>
                        <span className={`ob-status-dot${row.connected ? "" : " is-offline"}`} title={row.connected ? "Connected" : "Offline"} />
                      </span>
                      <span className="ob-chat-row-copy">
                        <span className="ob-chat-row-top">
                          <strong>{row.name}</strong>
                          <time dateTime={row.lastAt ? new Date(row.lastAt * 1000).toISOString() : undefined}>{when(row.lastAt)}</time>
                        </span>
                        <span className="ob-chat-row-bottom">
                          <span className="ob-chat-preview">{row.lastMessage || (row.kind === "order" ? "Order chat" : row.kind === "sale" ? "Sale chat" : "No messages yet")}</span>
                          {unread > 0 && <span className="ob-chat-unread">{unread > 99 ? "99+" : unread}</span>}
                        </span>
                      </span>
                    </button>
                  </li>
                );
              })
            )}
          </ul>
          <div className="ob-chat-thread" aria-live="polite">
            {selected && (
              <header className="ob-chat-thread-head">
                <button type="button" className="ob-icon-button ob-chat-back" aria-label="Back to conversations" onClick={() => setSelected(null)}>
                  <Icon name="arrow" size={16} />
                </button>
                <div>
                  <strong>{selected.name}</strong>
                  <small>
                    {selected.kind === "order" ? "Order chat" : selected.kind === "sale" ? "Sale chat" : "Direct message"}
                  </small>
                </div>
              </header>
            )}
            {threadBody}
          </div>
        </div>
      </aside>
    </>
  );
}
