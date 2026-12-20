/** Direct messages and the unified conversation list against the paired node. */
import { paired } from "./catalog.ts";
import { parseMessages, type OrderMessage } from "./messages.ts";

export const DMS_ROUTE = "/dms";
export const CONVERSATIONS_ROUTE = "/conversations";

export type DmMessage = { id: string; from: "me" | "them"; text: string; at: number };

export type DmThread = {
  id: string;
  peer: string;
  peerName: string;
  asRecipient: boolean;
  messages: DmMessage[];
};

export type ConversationKind = "dm" | "order" | "sale";

export type ConversationSummary = {
  id: string;
  kind: ConversationKind;
  threadId?: string;
  orderId?: string;
  saleId?: string;
  peer: string;
  name: string;
  avatar: string | null;
  connected: boolean;
  lastMessage: string | null;
  lastAt: number;
};

function record(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("The node sent chat data the page could not read.");
  }
  return value as Record<string, unknown>;
}

function text(value: unknown, max = 2000): string {
  return typeof value === "string" ? value.slice(0, max) : "";
}

function count(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : 0;
}

function parseDmMessage(value: unknown): DmMessage | null {
  if (!value || typeof value !== "object") return null;
  const row = value as Record<string, unknown>;
  const from = row.from === "me" || row.from === "them" ? row.from : null;
  const body = text(row.text);
  if (!from || !body) return null;
  return { id: text(row.id, 64), from, text: body, at: count(row.at) };
}

export function parseDmThread(value: unknown): DmThread {
  const row = record(value);
  const id = text(row.id, 64);
  const peer = text(row.peer, 64);
  if (!id || !peer) throw new Error("The node sent chat data the page could not read.");
  const messages = Array.isArray(row.messages)
    ? row.messages.flatMap(item => {
        const message = parseDmMessage(item);
        return message ? [message] : [];
      }).slice(-500)
    : [];
  return {
    id,
    peer,
    peerName: text(row.peerName, 120),
    asRecipient: row.asRecipient === true,
    messages,
  };
}

export function parseDmThreads(value: unknown): DmThread[] {
  const items = record(value).threads;
  if (!Array.isArray(items)) return [];
  return items.map(parseDmThread);
}

export function parseConversation(value: unknown): ConversationSummary | null {
  if (!value || typeof value !== "object") return null;
  const row = value as Record<string, unknown>;
  const kind = row.kind;
  if (kind !== "dm" && kind !== "order" && kind !== "sale") return null;
  const id = text(row.id, 120);
  const peer = text(row.peer, 64);
  const name = text(row.name, 120) || shortPeer(peer);
  if (!id) return null;
  return {
    id,
    kind,
    threadId: typeof row.threadId === "string" ? row.threadId : undefined,
    orderId: typeof row.orderId === "string" ? row.orderId : undefined,
    saleId: typeof row.saleId === "string" ? row.saleId : undefined,
    peer,
    name,
    avatar: typeof row.avatar === "string" && row.avatar ? row.avatar : null,
    connected: row.connected === true,
    lastMessage: typeof row.lastMessage === "string" ? row.lastMessage.slice(0, 120) : null,
    lastAt: count(row.lastAt),
  };
}

export function parseConversations(value: unknown): ConversationSummary[] {
  const items = record(value).conversations;
  if (!Array.isArray(items)) return [];
  return items.flatMap(item => {
    const row = parseConversation(item);
    return row ? [row] : [];
  });
}

export function shortPeer(hexKey: string): string {
  const trimmed = hexKey.trim();
  if (trimmed.length >= 8) return `${trimmed.slice(0, 4)}…${trimmed.slice(-4)}`;
  return trimmed || "Peer";
}

/** Map DM messages into the order MessageThread shape (viewer is always "buyer"). */
export function dmAsOrderMessages(messages: readonly DmMessage[]): OrderMessage[] {
  return messages.map(message => ({
    id: message.id,
    from: message.from === "me" ? "buyer" : "seller",
    text: message.text,
    at: message.at,
  }));
}

export async function fetchConversations(): Promise<ConversationSummary[]> {
  return parseConversations(await paired(CONVERSATIONS_ROUTE));
}

export async function fetchDmThreads(): Promise<DmThread[]> {
  return parseDmThreads(await paired(DMS_ROUTE));
}

export async function fetchDmThread(id: string): Promise<DmThread> {
  if (!/^[0-9a-f]{32}$/i.test(id)) throw new Error("That chat is not on this node.");
  return parseDmThread(await paired(`${DMS_ROUTE}/${id}`));
}

export async function startDm(peer: string, textBody: string): Promise<DmThread> {
  const peerKey = peer.trim();
  if (!/^[0-9a-f]{64}$/i.test(peerKey)) throw new Error("Name the store to message.");
  const textValue = textBody.trim();
  if (!textValue) throw new Error("Write a message first.");
  return parseDmThread(
    await paired(DMS_ROUTE, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ peer: peerKey, text: textValue }),
    }),
  );
}

export async function replyDm(id: string, textBody: string): Promise<DmThread> {
  if (!/^[0-9a-f]{32}$/i.test(id)) throw new Error("That chat is not on this node.");
  const textValue = textBody.trim();
  if (!textValue) throw new Error("Write a message first.");
  return parseDmThread(
    await paired(`${DMS_ROUTE}/${id}/message`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ text: textValue }),
    }),
  );
}

/** Re-export parseMessages so chat helpers stay next to conversation parsers in tests. */
export { parseMessages };
