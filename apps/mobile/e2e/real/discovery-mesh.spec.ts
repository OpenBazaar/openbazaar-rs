/**
 * Live 4-node decentralized discovery + real BTC purchase.
 *
 * Topology (compiled seed introductions disabled; Tor onions via Arti):
 *   Seller --bootstrap--> Replica A <--> Replica B <--bootstrap-- Buyer
 *
 * BTC: shared simulated testnet4 Esplora (`e2e/chain.mjs`) — real serialized
 * transactions and wallets, same harness as pay-onchain.spec.ts.
 *
 * Default `playwright.real.config.ts` skips this spec. Run it with
 * `OB_E2E_MESH=1 npx playwright test -c playwright.real.config.ts --project=real e2e/real/discovery-mesh.spec.ts`.
 */
import { test, expect, PASSPHRASE, photos, protectWallet, type Chain, type TestNode } from './harness.ts'
import { readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'

const ARTIFACTS = '/opt/cursor/artifacts'
const STORE = 'Cedar Mesh Shop'
const LISTING = 'Cedar spoon'
const PRICE_SATS = 15000
// `--onion` publishes the discovery/tormail + shop onion (bound into the store
// record). `--remote` attaches Arti to PeerLink so HTTP order mail to that
// onion can be dialed (without it, checkout stays on "Awaiting seller").
const MESH_ARGS = [
  '--onion',
  '--remote',
  '--discovery-replica',
  '--discovery-warm',
  '4',
  '--no-public-fallback'
] as const

async function waitOnion(node: TestNode, timeoutMs = 480_000): Promise<string> {
  const path = join(node.data, 'testnet4', 'onion.address')
  const until = Date.now() + timeoutMs
  while (Date.now() < until) {
    try {
      const text = (await readFile(path, 'utf8')).trim()
      if (text.endsWith('.onion')) return text
    } catch {}
    await new Promise(r => setTimeout(r, 500))
  }
  throw new Error(`${node.name}: onion.address not ready after ${timeoutMs}ms (log: ${node.logFile})`)
}

async function waitTorBootstrapped(node: TestNode, timeoutMs = 480_000) {
  const until = Date.now() + timeoutMs
  while (Date.now() < until) {
    try {
      const log = await readFile(node.logFile, 'utf8')
      // `--onion` logs "tor bootstrapped"; `--remote` logs store/remote onions.
      if (/tor bootstrapped|store at http:\/\/[a-z2-7]{56}\.onion/i.test(log)) {
        // Onion descriptor / intro points often need time after the bootstrap
        // line before peer dials succeed (see market_flow Tor test).
        await new Promise(r => setTimeout(r, 60_000))
        return
      }
    } catch {}
    await new Promise(r => setTimeout(r, 2000))
  }
  throw new Error(`${node.name}: Tor did not bootstrap (log: ${node.logFile})`)
}

async function fund(chain: Chain, node: TestNode, sats: number) {
  chain.fund(await node.receiveAddress(), sats)
  await expect.poll(async () => (await node.balance()).spendableSats, { timeout: 60_000 }).toBe(sats)
}

async function followedUrls(node: TestNode): Promise<string[]> {
  const body = await node.api<{ follows?: { url?: string }[] }>('GET', '/follows')
  return (body.follows ?? []).map(f => f.url ?? '').filter(Boolean)
}

async function catalogHasListing(node: TestNode, title: string): Promise<boolean> {
  const catalog = await node.api<{ listings?: { title?: string }[] }>('GET', '/catalog')
  return (catalog.listings ?? []).some(l => l.title === title)
}

test('4-node mesh discovers an unpaid store and completes a real BTC purchase', async ({ page, chain, spawn, context }) => {
  test.setTimeout(20 * 60_000)

  const report: Record<string, unknown> = {
    network: 'testnet4 (simulated Esplora via e2e/chain.mjs)',
    transport: 'Tor (embedded Arti --onion + --remote for PeerLink order mail)',
    seedIntroductions: 'disabled (--no-introductions)',
    topology: 'Seller -> Replica A <-> Replica B -> Buyer',
    flags: MESH_ARGS
  }

  // ── 1. Spin up mesh ──────────────────────────────────────────────
  const replicaA = await spawn('replica-a', { args: [...MESH_ARGS] })
  const onionA = await waitOnion(replicaA)
  report.onionA = onionA

  const replicaB = await spawn('replica-b', {
    args: [...MESH_ARGS, '--bootstrap-replica', onionA]
  })
  const onionB = await waitOnion(replicaB)
  report.onionB = onionB

  const seller = await spawn('seller', {
    args: [...MESH_ARGS, '--bootstrap-replica', onionA]
  })
  const onionSeller = await waitOnion(seller)
  report.onionSeller = onionSeller

  const buyer = await spawn('buyer', {
    role: 'buyer',
    args: [...MESH_ARGS, '--bootstrap-replica', onionB]
  })
  const onionBuyer = await waitOnion(buyer)
  report.onionBuyer = onionBuyer

  await Promise.all([
    waitTorBootstrapped(replicaA),
    waitTorBootstrapped(replicaB),
    waitTorBootstrapped(seller),
    waitTorBootstrapped(buyer)
  ])
  report.torBootstrappedAt = new Date().toISOString()

  // ── 2. Seller: unpaid store + priced BTC listing via real UI ─────
  await page.goto(seller.ui)
  await protectWallet(page)
  await page.getByRole('button', { name: /^Sell/ }).click()
  await expect(page.getByRole('heading', { name: 'This alpha uses practice coins' })).toBeVisible()
  await page.getByRole('button', { name: 'Skip' }).click()
  await expect(page.getByRole('heading', { name: 'Set up your store' })).toBeVisible()
  await page.getByLabel('Display name').fill(STORE)
  await page.getByLabel('Based in').fill('Portland')
  await page.getByLabel('Tagline').fill('Mesh-replicated cedar goods')
  await page.getByLabel('Description').fill('Unpaid store published only into the discovery mesh.')
  await page.getByLabel('Ships to (country codes)').fill('US')
  await page.getByLabel('Processing time').fill('Ships in 2 days')
  await page.locator('input[type=file][aria-label="Add avatar"]').setInputFiles(photos(1, 'avatar'))
  await page.getByRole('button', { name: 'Open my store' }).click()
  await expect(page.getByRole('heading', { name: STORE, level: 1 })).toBeVisible({ timeout: 60_000 })

  // publish_onion binds the live onion into store-profile.json for free-discovery checkout.
  const profileFile = JSON.parse(await readFile(join(seller.data, 'testnet4', 'store-profile.json'), 'utf8'))
  expect(profileFile.onion).toBe(onionSeller)

  await page.getByRole('navigation', { name: 'Your store' }).getByRole('button', { name: 'Listings' }).click()
  await page.getByRole('button', { name: 'New listing' }).click()
  await page.getByLabel('Title', { exact: true }).fill(LISTING)
  await page.getByLabel('Description', { exact: true }).fill('A small cedar spoon for the mesh e2e.')
  await page.getByRole('radio', { name: 'Digital good', exact: true }).check()
  await page.getByLabel('Category', { exact: true }).selectOption({ label: 'Home and kitchen' })
  await page.getByLabel('Price currency').selectOption('SAT')
  await page.getByRole('textbox', { name: /^Price \(sats\)/ }).fill(String(PRICE_SATS))
  await page.locator('input[type=file][aria-label="Add photos"]').setInputFiles(photos(1, 'spoon'))
  await page.getByRole('button', { name: 'Publish listing' }).click()
  await expect(page.getByRole('button', { name: `Edit ${LISTING}` })).toBeVisible({ timeout: 180_000 })
  const publishedAt = Date.now()
  report.publishedAt = new Date(publishedAt).toISOString()

  await page.screenshot({ path: join(ARTIFACTS, '01-seller-listing-published.png'), fullPage: true })

  // ── 3. Buyer: auto-discovery without follow / paid directory ─────
  await buyer.setupWallet()
  expect(await followedUrls(buyer)).toEqual([])

  const buyerPage = await context.newPage()
  await buyerPage.goto(buyer.ui)
  await expect(buyerPage.getByLabel('Search stores and listings', { exact: true })).toBeVisible({ timeout: 60_000 })

  // Poll until mesh INV/GET propagates Seller -> A -> B -> Buyer.
  await expect
    .poll(async () => catalogHasListing(buyer, LISTING), {
      timeout: 10 * 60_000,
      intervals: [2_000, 5_000, 10_000]
    })
    .toBe(true)
  const discoveredAt = Date.now()
  report.propagationMs = discoveredAt - publishedAt
  report.discoveredAt = new Date(discoveredAt).toISOString()

  // Followed stores must stay empty (private follows untouched).
  expect(await followedUrls(buyer)).toEqual([])
  await buyerPage.getByRole('button', { name: 'Settings', exact: true }).click()
  await buyerPage.getByRole('button', { name: 'Followed stores', exact: true }).click()
  await expect(buyerPage.getByRole('heading', { name: 'Followed stores' })).toBeVisible()
  await expect(buyerPage.getByText(STORE)).toHaveCount(0)

  // Live /catalog/revision polling should surface the mesh-discovered listing
  // without a manual page reload.
  const uiSearchStarted = Date.now()
  await buyerPage.getByRole('button', { name: 'Products', exact: true }).click()
  await buyerPage.getByLabel('Search stores and listings', { exact: true }).fill(LISTING)
  await expect(buyerPage.getByRole('button', { name: `View ${LISTING}`, exact: true })).toBeVisible({
    timeout: 60_000
  })
  report.buyerUiVisibleMs = Date.now() - uiSearchStarted
  await buyerPage.screenshot({ path: join(ARTIFACTS, '02-buyer-auto-discovery.png'), fullPage: true })
  expect(await followedUrls(buyer)).toEqual([])

  // ── 4. Real BTC purchase in buyer UI ─────────────────────────────
  await fund(chain, buyer, 200_000)
  await buyerPage.getByRole('button', { name: `View ${LISTING}`, exact: true }).click()
  await buyerPage.getByRole('button', { name: 'Buy now', exact: true }).click()
  await buyerPage.getByLabel('Delivery note or reply contact', { exact: true }).fill('Mesh e2e delivery note.')
  const created = buyerPage.waitForResponse(
    r => new URL(r.url()).pathname === '/checkout' && r.request().method() === 'POST',
    { timeout: 120_000 }
  )
  await buyerPage.getByRole('button', { name: 'Place order', exact: true }).click()
  const checkoutRes = await created
  expect(checkoutRes.ok()).toBe(true)
  const checkoutJson = await checkoutRes.json()
  const orderId = checkoutJson.orders?.[0]?.orderId as string
  expect(orderId).toBeTruthy()
  report.orderId = orderId
  const checkoutStarted = Date.now()

  const payment = buyerPage.getByRole('region', { name: `Payment for ${STORE}` })
  // Order mail crosses Tor; seller must answer with terms.
  await expect(payment).toContainText('Awaiting payment', { timeout: 10 * 60_000 })
  await buyerPage.screenshot({ path: join(ARTIFACTS, '03-buyer-checkout-btc-payment.png'), fullPage: true })

  await payment.getByRole('button', { name: 'Pay from your node wallet', exact: true }).click()
  const confirm = buyerPage.getByRole('dialog', { name: 'Confirm payment' })
  await expect(confirm).toContainText(/15,?000 sats/)
  await confirm.getByLabel('Wallet passphrase').fill(PASSPHRASE)
  await confirm.getByRole('button', { name: 'Confirm payment', exact: true }).click()
  await expect(confirm).toBeHidden({ timeout: 120_000 })

  await expect.poll(() => chain.mempool().length, { timeout: 60_000 }).toBe(1)
  const txid = chain.mempool()[0]
  report.txid = txid
  report.amountSats = PRICE_SATS
  chain.mine(1)

  await expect
    .poll(async () => (await seller.api('GET', '/sales')).sales[0]?.status, { timeout: 180_000 })
    .toMatch(/paid/i)
  await expect(payment).toContainText(/Paid/, { timeout: 180_000 })
  report.checkoutToPaidMs = Date.now() - checkoutStarted

  const sellerPage = await context.newPage()
  await sellerPage.goto(seller.ui)
  await sellerPage.getByRole('navigation', { name: 'Your store' }).getByRole('button', { name: 'Sales' }).click()
  await expect(sellerPage.getByText(LISTING).first()).toBeVisible({ timeout: 60_000 })
  await expect(sellerPage.getByText(/Paid/i).first()).toBeVisible({ timeout: 60_000 })

  await buyerPage.bringToFront()
  await buyerPage.screenshot({ path: join(ARTIFACTS, '04-order-confirmed-buyer.png'), fullPage: true })
  await sellerPage.screenshot({ path: join(ARTIFACTS, '04-order-confirmed-seller.png'), fullPage: true })
  await buyerPage.screenshot({ path: join(ARTIFACTS, '04-order-confirmed-buyer-seller.png'), fullPage: true })

  report.passed = true
  report.completedAt = new Date().toISOString()
  await writeFile(join(ARTIFACTS, 'e2e-mesh-report.json'), JSON.stringify(report, null, 2))
  console.log('MESH_E2E_REPORT', JSON.stringify(report, null, 2))
})
