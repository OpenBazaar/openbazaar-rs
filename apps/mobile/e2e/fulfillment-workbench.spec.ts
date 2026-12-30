import { expect, test } from "@playwright/test";

test("seller fulfillment workbench: tracking CSV bulk fulfill, packing slips, private notes, analytics, and accounting CSV", async ({ page }) => {
  await page.setViewportSize({ width: 1366, height: 960 });

  const nowSec = Math.floor(Date.now() / 1000);
  const salesState = [
    {
      id: "10000000000000000000000000000001",
      created: nowSec - 3600,
      status: "Paid",
      lines: [{ listingHash: "11".repeat(32), listingId: "card-1", title: "PSA 10 Charizard Holo", kind: "physical", quantity: 1, priceSats: 100000 }],
      itemsSats: 100000, shippingSats: 5000, totalSats: 105000,
      address: "tb1qexample1", shipTo: "Ada Lovelace\n123 Main St\nPortland, OR 97201",
      deliveryNote: '<script>alert("xss")</script> Leave on porch',
      receivedSats: 105000, confirmations: 2, txids: ["a".repeat(64)], network: "testnet4",
      quote: { currency: "USD", items: 10000, couponOff: 0, shipping: 500, total: 10500 },
      fulfillment: null, tracking: null, messages: [], returnPolicy: "", returnCase: null,
    },
    {
      id: "10000000000000000000000000000002",
      created: nowSec - 7200,
      status: "Paid",
      lines: [{ listingHash: "22".repeat(32), listingId: "shoe-1", title: "=SUM(A1:A5) Jordan 1", kind: "physical", quantity: 1, priceSats: 200000 }],
      itemsSats: 200000, shippingSats: 10000, totalSats: 210000,
      address: "", shipTo: "Grace Hopper\n456 Oak Ave\nAustin, TX 78701",
      deliveryNote: "",
      receivedSats: 210000, confirmations: 1, txids: ["b".repeat(64)], network: "testnet4",
      payment: { rail: "ln", paymentHash: "b".repeat(64), amountMsat: 210000000, receivedMsat: 210000000, lspFeeMsat: 0 },
      quote: { currency: "USD", items: 20000, couponOff: 0, shipping: 1000, total: 21000 },
      fulfillment: null, tracking: null, messages: [], returnPolicy: "", returnCase: null,
    },
    {
      id: "10000000000000000000000000000003",
      created: nowSec - 10800,
      status: "Awaiting payment",
      lines: [{ listingHash: "33".repeat(32), listingId: "toy-1", title: "Limited Vinyl Toy", kind: "physical", quantity: 1, priceSats: 50000 }],
      itemsSats: 50000, shippingSats: 3000, totalSats: 53000,
      address: "tb1qexample3", shipTo: "Alan Turing\n789 Pine Rd",
      deliveryNote: "",
      receivedSats: 0, confirmations: 0, txids: [], network: "testnet4",
      quote: { currency: "EUR", items: 5000, couponOff: 0, shipping: 300, total: 5300 },
      fulfillment: null, tracking: null, messages: [], returnPolicy: "", returnCase: null,
    },
  ];
  const notesState: Record<string, { note: string; tags: string[]; updatedAt: number }> = {};

  await page.route("**/store/profile", async route => {
    const resp = await route.fetch();
    const data = await resp.json();
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ ...data, role: "seller", setUp: true, name: "Mint Vault Cards" }) });
  });
  await page.route("**/sales/notes", async route => {
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ notes: notesState }) });
  });
  await page.route(/\/sales\/[0-9a-f]+\/notes$/, async route => {
    const id = route.request().url().split("/sales/")[1].split("/notes")[0];
    if (route.request().method() === "PUT") {
      const body = route.request().postDataJSON();
      notesState[id] = { note: body.note ?? "", tags: body.tags ?? [], updatedAt: Math.floor(Date.now() / 1000) };
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ saleId: id, ...notesState[id] }) });
      return;
    }
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ saleId: id, ...(notesState[id] ?? { note: "", tags: [], updatedAt: 0 }) }) });
  });
  await page.route(/\/sales\/[0-9a-f]+\/fulfill$/, async route => {
    const id = route.request().url().split("/sales/")[1].split("/fulfill")[0];
    const body = route.request().postDataJSON();
    const sale = salesState.find(s => s.id === id);
    if (!sale) { await route.fulfill({ status: 404, body: '{"error":"Not found"}' }); return; }
    if (sale.status !== "Paid" && sale.status !== "Shipped") {
      await route.fulfill({ status: 400, body: '{"error":"Fulfill a sale once it is paid."}' });
      return;
    }
    if (sale.status === "Paid") {
      sale.status = "Shipped";
      sale.fulfillment = { carrier: body.carrier || "", tracking: body.tracking || "", note: body.note || "", content: body.content || "", at: Math.floor(Date.now() / 1000) } as any;
    }
    await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify(sale) });
  });
  await page.route("**/sales", async route => {
    if (route.request().url().endsWith("/sales")) {
      await route.fulfill({ status: 200, contentType: "application/json", body: JSON.stringify({ sales: salesState }) });
      return;
    }
    await route.continue();
  });

  await page.goto("/");
  await page.getByRole("navigation", { name: "Your store", exact: true }).getByRole("button", { name: "Sales", exact: true }).click();
  await expect(page.getByRole("button", { name: "Import tracking CSV" })).toBeVisible();

  // 1. Import tracking CSV (2 paid + 1 unpaid)
  await page.getByRole("button", { name: "Import tracking CSV" }).click();
  await page.getByLabel("Tracking CSV content").fill([
    "order_id,carrier,tracking_number,note",
    "#10000000000000000000000000000001,USPS,9400100001,Packed safely",
    "#10000000000000000000000000000002,UPS,1Z999AA102,Fragile",
    "#10000000000000000000000000000003,FedEx,7489000003,",
  ].join("\n"));
  await expect(page.getByText("Unpaid order (Awaiting payment) cannot be fulfilled.")).toBeVisible();
  await page.getByRole("button", { name: "Fulfill 2 matched orders" }).click();
  await expect(page.getByText(/Fulfilled: 2 .* Skipped: 1/)).toBeVisible();
  await page.getByRole("button", { name: "Close" }).click();

  // 2. Select order & preview packing slip (escaped HTML)
  await page.getByRole("group", { name: "Filter sales" }).getByRole("button", { name: /^All/ }).click();
  await page.getByLabel("Select order #10000000").first().check();
  await page.getByRole("button", { name: "Packing slips (1)" }).click();
  const frame = page.locator('iframe[title="Packing slip preview"]');
  await expect(frame).toBeVisible();
  const srcdoc = await frame.getAttribute("srcdoc");
  expect(srcdoc).toContain("&lt;script&gt;alert(&quot;xss&quot;)&lt;/script&gt;");
  expect(srcdoc).not.toContain("<script>");
  await page.getByRole("button", { name: "Close" }).click();

  // 3. Private seller note & tags
  await page.getByRole("table", { name: "Store orders" }).getByText("PSA 10 Charizard Holo").click();
  await page.getByLabel("Add order tag").fill("@vip");
  await page.getByRole("button", { name: "Add tag" }).click();
  await page.getByRole("textbox", { name: "Private seller note" }).fill("+cmd|evil double-box");
  await page.getByRole("button", { name: "Save private note" }).click();
  await expect(page.getByText("Saved to local vault")).toBeVisible();
  await page.getByRole("button", { name: "Back to sales" }).click();

  // 4. Analytics tab + accounting CSV export
  await page.getByRole("navigation", { name: "Sales views" }).getByRole("button", { name: "Analytics" }).click();
  await expect(page.getByText("315,000 sats").first()).toBeVisible();
  await expect(page.getByText("$315.00")).toBeVisible();
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    page.getByRole("button", { name: /Export accounting CSV/ }).click(),
  ]);
  const csvPath = await download.path();
  expect(csvPath).toBeTruthy();
});
