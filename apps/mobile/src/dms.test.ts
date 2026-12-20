import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  dmAsOrderMessages,
  parseConversation,
  parseConversations,
  parseDmThread,
  shortPeer,
} from "./dms.ts";

describe("dms parsers", () => {
  it("parses a DM thread and maps messages for MessageThread", () => {
    const thread = parseDmThread({
      id: "a".repeat(32),
      peer: "b".repeat(64),
      peerName: "Brook and Pine",
      asRecipient: false,
      messages: [
        { id: "c".repeat(32), from: "me", text: "Hello", at: 10 },
        { id: "d".repeat(32), from: "them", text: "Hi there", at: 11 },
      ],
    });
    assert.equal(thread.peerName, "Brook and Pine");
    assert.equal(thread.messages.length, 2);
    const mapped = dmAsOrderMessages(thread.messages);
    assert.equal(mapped[0].from, "buyer");
    assert.equal(mapped[1].from, "seller");
  });

  it("parses conversation summaries and ignores bad rows", () => {
    const list = parseConversations({
      conversations: [
        {
          id: "dm:aa",
          kind: "dm",
          threadId: "a".repeat(32),
          peer: "b".repeat(64),
          name: "Store",
          avatar: null,
          connected: true,
          lastMessage: "Hi",
          lastAt: 42,
        },
        { id: "bad", kind: "nope" },
        {
          id: "order:1",
          kind: "order",
          orderId: "1",
          peer: "c".repeat(64),
          name: "",
          connected: false,
          lastMessage: null,
          lastAt: 1,
        },
      ],
    });
    assert.equal(list.length, 2);
    assert.equal(list[0].kind, "dm");
    assert.equal(list[1].name, shortPeer("c".repeat(64)));
    assert.equal(parseConversation(null), null);
  });

  it("shortPeer falls back cleanly", () => {
    assert.equal(shortPeer(""), "Peer");
    assert.equal(shortPeer("abcd"), "abcd");
    assert.equal(shortPeer("0123456789abcdef"), "0123…cdef");
  });
});
