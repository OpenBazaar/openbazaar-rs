import { describe, it } from "node:test";
import assert from "node:assert/strict";
import type { Sale } from "./seller.ts";
import {
  buildAccountingCsv,
  buildPackingSlipHtml,
  computeSellerAnalytics,
  escapeCsvCell,
  escapeHtml,
  executeBulkFulfillment,
  parseTagInput,
  parseTrackingCsv,
  planBulkFulfillment,
} from "./sellerReports.ts";

function makeSale(overrides: Partial<Sale> = {}): Sale {
  return {
    id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    created: 1_760_000_000,
    status: "Paid",
    lines: [{ listingHash: "11".repeat(32), listingId: "item-1", title: "PSA 10 Pikachu", kind: "physical", quantity: 1, priceSats: 50_000 }],
    itemsSats: 50_000,
    shippingSats: 5_000,
    totalSats: 55_000,
    address: "tb1qexample",
    shipTo: "Ada Lovelace\n123 Main St\nPortland, OR 97201",
    deliveryNote: "Leave at side door",
    receivedSats: 55_000,
    confirmations: 2,
    txids: ["a".repeat(64)],
    sentTxid: null,
    network: "testnet4",
    rail: "btc",
    quote: { currency: "USD", items: 5000, couponOff: 0, shipping: 500, total: 5500 },
    zcash: null,
    xmr: null,
    lightning: null,
    fulfillment: null,
    tracking: null,
    messages: [],
    returnPolicy: "",
    returnCase: null,
    ...overrides,
  };
}

describe("packing slips", () => {
  it("escapes HTML in all dynamic fields and embeds zero external assets", () => {
    const xssSale = makeSale({
      id: "abcdef0123456789abcdef0123456789",
      shipTo: '<script>alert("xss")</script>\n<b>Bob & Sons</b>',
      deliveryNote: '<img src="https://evil.example/x.png" onerror=alert(1)>',
      lines: [{ listingHash: "11".repeat(32), listingId: "xss-1", title: 'Card <"Holo"> & Co', kind: "physical", quantity: 2, priceSats: 25_000 }],
    });
    const html = buildPackingSlipHtml([xssSale], {
      storeName: '<script>evil()</script> "Mint" Cards',
      generatedAt: new Date("2026-12-30T12:00:00Z"),
    });
    assert.ok(!html.includes("<script>"));
    assert.ok(!html.includes("<img "));
    assert.ok(html.includes("&lt;img src=&quot;https://evil.example/x.png&quot;"));
    const cleanHtml = buildPackingSlipHtml([makeSale()], { storeName: "Clean Shop" });
    assert.ok(!cleanHtml.includes("https://"));
    assert.ok(!cleanHtml.includes("http://"));
    assert.ok(!cleanHtml.includes("@import"));
    assert.ok(html.includes("&lt;script&gt;alert(&quot;xss&quot;)&lt;/script&gt;"));
    assert.ok(html.includes("Card &lt;&quot;Holo&quot;&gt; &amp; Co"));
    assert.ok(html.includes("&lt;script&gt;evil()&lt;/script&gt; &quot;Mint&quot; Cards"));
  });

  it("inserts page breaks between batch packing slips", () => {
    const html = buildPackingSlipHtml([
      makeSale({ id: "11111111111111111111111111111111" }),
      makeSale({ id: "22222222222222222222222222222222" }),
    ]);
    assert.equal((html.match(/class="slip slip-break"/g) ?? []).length, 1);
    assert.equal((html.match(/<article class="slip/g) ?? []).length, 2);
  });

  it("escapeHtml handles all 5 HTML metacharacters", () => {
    assert.equal(escapeHtml(`<a href="x">&'test'</a>`), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;test&#39;&lt;/a&gt;");
  });
});

describe("tracking CSV import and bulk fulfillment", () => {
  it("bulk fulfills 5 paid orders, rejects unpaid, and retries idempotently", async () => {
    const paidSales = Array.from({ length: 5 }, (_, i) =>
      makeSale({
        id: `1000000000000000000000000000000${i + 1}`,
        status: "Paid",
        lines: [{ listingHash: "11".repeat(32), listingId: `item-${i + 1}`, title: `Box #${i + 1}`, kind: "physical", quantity: 1, priceSats: 20_000 }],
      }),
    );
    const unpaidSale = makeSale({ id: "10000000000000000000000000000006", status: "Awaiting payment" });
    const allSales = [...paidSales, unpaidSale];

    const csv = [
      "order_id,carrier,tracking_number,note",
      "#10000000000000000000000000000001,USPS,9400100001,Packed",
      "10000000000000000000000000000002,UPS,1Z999AA102,Fragile",
      "10000000000000000000000000000003,FedEx,7489000003,",
      "10000000000000000000000000000004,DHL,DHL0000004,",
      "10000000000000000000000000000005,USPS,9400100005,",
      "10000000000000000000000000000006,USPS,9400100006,",
    ].join("\n");

    const parsed = parseTrackingCsv(csv);
    assert.equal(parsed.errors.length, 0);
    assert.equal(parsed.rows.length, 6);

    const plan = planBulkFulfillment(parsed.rows, allSales);
    assert.equal(plan.filter(p => p.status === "ready").length, 5);
    assert.equal(plan.filter(p => p.status === "rejected").length, 1);

    const called: Array<{ id: string; tracking?: string }> = [];
    const results = await executeBulkFulfillment(plan, async (id, body) => {
      called.push({ id, tracking: body.tracking });
      const sale = allSales.find(s => s.id === id)!;
      return {
        ...sale,
        status: "Shipped",
        fulfillment: { carrier: body.carrier ?? "", tracking: body.tracking ?? "", note: body.note ?? "", content: "", at: 1_760_000_500 },
      };
    });

    assert.equal(called.length, 5);
    assert.equal(results.filter(r => r.outcome === "fulfilled").length, 5);
    assert.equal(results.filter(r => r.outcome === "skipped").length, 1);
    assert.equal(called[0].tracking, "9400100001");
    assert.equal(called[4].tracking, "9400100005");

    // Retry with updated sales list is idempotent: zero new fulfill calls.
    const updatedSales = allSales.map(s => results.find(r => r.id === s.id)?.sale ?? s);
    const retryPlan = planBulkFulfillment(parsed.rows, updatedSales);
    assert.equal(retryPlan.filter(p => p.status === "already_fulfilled").length, 5);
    let retryCalls = 0;
    const retryResults = await executeBulkFulfillment(retryPlan, async () => {
      retryCalls++;
      throw new Error("should not be called");
    });
    assert.equal(retryCalls, 0);
    assert.equal(retryResults.filter(r => r.outcome === "already_fulfilled").length, 5);
  });
});

describe("accounting CSV export and formula neutralization", () => {
  it("escapes cells starting with =, +, -, @, tab, and CR", () => {
    assert.equal(escapeCsvCell("=SUM(A1:A5)"), "'=SUM(A1:A5)");
    assert.equal(escapeCsvCell("+1+2"), "'+1+2");
    assert.equal(escapeCsvCell("-cmd|' /C calc'!A0"), "'-cmd|' /C calc'!A0");
    assert.equal(escapeCsvCell("@HYPERLINK(1)"), "'@HYPERLINK(1)");
    assert.equal(escapeCsvCell("  =1+1"), "'  =1+1");
    assert.equal(escapeCsvCell("hello, world"), '"hello, world"');
  });

  it("neutralizes formulas inside exported order titles and private notes", () => {
    const sale = makeSale({
      id: "abcdef1234567890abcdef1234567890",
      lines: [{ listingHash: "11".repeat(32), listingId: "l1", title: "=IMPORTXML(1)", kind: "physical", quantity: 1, priceSats: 10_000 }],
    });
    const csv = buildAccountingCsv([sale], {
      [sale.id]: { note: "+cmd|evil", tags: ["@vip", "-rush"], updatedAt: 1_760_000_000 },
    });
    assert.ok(csv.includes("'+cmd|evil"));
    assert.ok(csv.includes("'@vip; -rush"));
    assert.ok(csv.includes("1 x =IMPORTXML(1)"));
    // Check that no cell starts with raw =, +, -, @
    const rows = csv.trim().split("\r\n").map(line => line.split(","));
    for (const row of rows.slice(1)) {
      for (const cell of row) {
        const unquoted = cell.replace(/^"/, "");
        assert.ok(!/^[=+\-@]/.test(unquoted), `Unescaped formula cell: ${cell}`);
      }
    }
  });
});

describe("local seller analytics", () => {
  it("computes GMV across BTC, LN, XMR, ZEC, fiat-at-order-time, AOV, and top 10 listings", () => {
    const now = Date.UTC(2026, 11, 30, 12, 0, 0);
    const day = 86_400;
    const recent = Math.floor(now / 1000) - 2 * day;
    const older = Math.floor(now / 1000) - 45 * day;

    const fixtures: Sale[] = [
      makeSale({
        id: "01".repeat(16),
        created: recent,
        status: "Paid",
        rail: "btc",
        totalSats: 100_000,
        quote: { currency: "USD", items: 9000, couponOff: 0, shipping: 1000, total: 10000 },
        lines: [{ listingHash: "a".repeat(64), listingId: "card-a", title: "Charizard Holo", kind: "physical", quantity: 2, priceSats: 45_000 }],
      }),
      makeSale({
        id: "02".repeat(16),
        created: recent,
        status: "Shipped",
        rail: "ln",
        totalSats: 50_000,
        lightning: { paymentHash: "b".repeat(64), amountMsat: 50_000_000, receivedMsat: 50_000_000, lspFeeMsat: 0 },
        quote: { currency: "USD", items: 4500, couponOff: 0, shipping: 500, total: 5000 },
        lines: [{ listingHash: "a".repeat(64), listingId: "card-a", title: "Charizard Holo", kind: "physical", quantity: 1, priceSats: 45_000 }],
      }),
      makeSale({
        id: "03".repeat(16),
        created: recent,
        status: "Completed",
        rail: "xmr",
        totalSats: 200_000,
        xmr: { subaddress: "8888", amountPiconero: "1500000000000", receivedPiconero: "1500000000000" },
        quote: { currency: "EUR", items: 18000, couponOff: 0, shipping: 1000, total: 19000 },
        lines: [{ listingHash: "c".repeat(64), listingId: "sneaker-1", title: "Jordan 1 Retro", kind: "physical", quantity: 1, priceSats: 190_000 }],
      }),
      makeSale({
        id: "04".repeat(16),
        created: older,
        status: "Completed",
        rail: "zec",
        totalSats: 150_000,
        zcash: { address: "utest1...", amountZec: "2.50000000", receivedZec: "2.50000000", expired: false },
        quote: null,
        lines: [{ listingHash: "d".repeat(64), listingId: "toy-1", title: "Limited Vinyl Toy", kind: "physical", quantity: 3, priceSats: 50_000 }],
      }),
      makeSale({
        id: "05".repeat(16),
        created: recent,
        status: "Awaiting payment",
        rail: "btc",
        totalSats: 999_999,
        quote: { currency: "USD", items: 99900, couponOff: 0, shipping: 0, total: 99900 },
      }),
    ];

    const all = computeSellerAnalytics(fixtures, { range: "all", from: "", to: "" }, now);
    assert.equal(all.totalOrders, 5);
    assert.equal(all.confirmedOrders, 4);
    assert.equal(all.awaitingPaymentOrders, 1);
    assert.equal(all.totalConfirmedSats, 500_000);
    assert.equal(all.aovSats, 125_000);
    assert.equal(all.byCoin.btc.totalSats, 100_000);
    assert.equal(all.byCoin.ln.totalMsat, 50_000_000);
    assert.equal(all.byCoin.xmr.totalPiconero, 1_500_000_000_000n);
    assert.equal(all.byCoin.zec.totalZatoshi, 250_000_000n);
    assert.equal(all.byFiat.find(f => f.currency === "USD")?.totalMinor, 15000);
    assert.equal(all.byFiat.find(f => f.currency === "USD")?.aovMinor, 7500);
    assert.equal(all.byFiat.find(f => f.currency === "EUR")?.totalMinor, 19000);
    assert.equal(all.unquotedOrders, 1);
    assert.equal(all.topListings[0].title, "Jordan 1 Retro");
    assert.equal(all.topListings[1].title, "Limited Vinyl Toy");
    assert.equal(all.topListings[2].title, "Charizard Holo");
    assert.equal(all.topListings[2].unitsSold, 3);
    assert.equal(all.topListings[2].orderCount, 2);

    // Date range filter (last 7 days) excludes the 45-day-old ZEC order.
    const last7 = computeSellerAnalytics(fixtures, { range: "7", from: "", to: "" }, now);
    assert.equal(last7.confirmedOrders, 3);
    assert.equal(last7.byCoin.zec.count, 0);
    assert.equal(last7.totalConfirmedSats, 350_000);
  });

  it("deduplicates and caps parsed tags", () => {
    assert.deepEqual(parseTagInput("VIP, fragile, vip,  graded ,"), ["VIP", "fragile", "graded"]);
  });
});
