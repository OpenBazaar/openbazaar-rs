import { test, expect, PASSPHRASE, type Chain, type TestNode } from './harness.ts'
import type { Page } from '@playwright/test'

// Phone order screen (NativeOrderPayment), rendered with react-native-web
// against a real node. The web shop already had this opt-in from #290; this
// file drives the native screen itself.

async function fund(chain: Chain, node: TestNode, sats: number) {
  chain.fund(await node.receiveAddress(), sats)
  await expect.poll(async () => (await node.balance()).spendableSats, { timeout: 20000 }).toBe(sats)
}

async function place(buyer: TestNode, seller: TestNode, title: string, price: number) {
  await seller.addListing({ title, kind: 'digital', price })
  await buyer.follow(seller)
  let hash = ''
  await expect.poll(async () => {
    const catalog = await buyer.api('GET', '/catalog')
    hash = (catalog.listings as { title: string; hash: string }[]).find(listing => listing.title === title)?.hash ?? ''
    return hash
  }, { timeout: 30000 }).not.toBe('')
  const placed = await buyer.api('POST', '/checkout', {
    deliveryNote: 'Send to this test node.',
    packages: [{ settlement: 'direct', lines: [{ listingHash: hash, quantity: 1 }] }]
  })
  const id = placed.orders?.[0]?.orderId ?? placed.orders?.[0]?.id
  if (typeof id !== 'string') throw new Error(`checkout did not return an order id: ${JSON.stringify(placed)}`)
  return id
}

async function openNative(page: Page, buyer: TestNode, orderId: string) {
  await page.goto(`${buyer.ui}/native-pay.html?order=${orderId}`)
  await expect(page.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeVisible({ timeout: 30000 })
}

async function confirmNative(page: Page, amount: string, link = false) {
  await expect(page.getByRole('button', { name: 'Confirm payment', exact: true })).toBeVisible()
  await expect(page.getByText(`Pay ${amount}`)).toBeVisible()
  if (link)
    await expect(page.getByText('This spends change from an earlier payment, so the two payments are linkable on chain.')).toBeVisible()
  else
    await expect(page.getByText('This spends change from an earlier payment, so the two payments are linkable on chain.')).toHaveCount(0)
  await page.getByLabel('Wallet passphrase').fill(PASSPHRASE)
  await page.getByRole('button', { name: 'Confirm payment', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Confirm payment', exact: true })).toBeHidden({ timeout: 20000 })
}

async function unpaid(buyer: TestNode, orderId: string) {
  return buyer.api('GET', `/orders/${orderId}`) as Promise<{ payTxid?: string | null; status: string }>
}

test('the phone screen pays two orders from one coin after the buyer agrees', async ({ page, chain, seller, buyer }) => {
  test.setTimeout(180000)
  await fund(chain, buyer, 200000)

  const firstId = await place(buyer, seller, 'Field notes zine', 15000)
  await openNative(page, buyer, firstId)
  await page.getByRole('button', { name: 'Pay from your node wallet', exact: true }).click()
  await confirmNative(page, '15,000 sats')
  await expect.poll(() => chain.mempool().length, { timeout: 20000 }).toBe(1)
  const firstTxid = chain.mempool()[0]
  chain.mine(1)
  await expect(page.getByText(/Paid/)).toBeVisible({ timeout: 30000 })

  await expect.poll(async () => (await buyer.balance()).spendableSats, { timeout: 20000 }).toBe(0)
  const held = await buyer.balance()
  expect(held.heldBackSats).toBeGreaterThan(15000)

  const secondId = await place(buyer, seller, 'Glaze recipe card', 12000)
  await openNative(page, buyer, secondId)
  await expect(page.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeDisabled({ timeout: 20000 })
  await expect(page.getByText('change from earlier payments would cover')).toBeVisible()
  await expect(page.getByText('spending it links this payment to the earlier one')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Use that change anyway', exact: true })).toBeEnabled()

  await page.getByRole('button', { name: 'Use that change anyway', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Confirm payment', exact: true })).toBeVisible()
  await expect(page.getByText('Pay 12,000 sats')).toBeVisible()
  await expect(page.getByText('This spends change from an earlier payment, so the two payments are linkable on chain.')).toBeVisible()
  await page.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeVisible()
  expect(chain.mempool()).toEqual([])
  expect((await unpaid(buyer, secondId)).payTxid ?? null).toBeFalsy()
  expect((await buyer.balance()).heldBackSats).toBe(held.heldBackSats)

  await buyer.lock()
  await openNative(page, buyer, secondId)
  await expect(page.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeDisabled({ timeout: 20000 })
  await page.getByRole('button', { name: 'Use that change anyway', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Unlock wallet', exact: true })).toBeVisible()
  await page.getByLabel('Wallet passphrase').fill(PASSPHRASE)
  await page.getByRole('button', { name: 'Unlock wallet', exact: true }).click()
  await confirmNative(page, '12,000 sats', true)
  await expect.poll(() => chain.mempool().length, { timeout: 20000 }).toBe(1)
  const secondTx = chain.tx(chain.mempool()[0])
  expect(secondTx.vin.map((input: { txid: string }) => input.txid)).toContain(firstTxid)
  chain.mine(1)
  await expect(page.getByText(/Paid/)).toBeVisible({ timeout: 30000 })
  await expect.poll(async () => (await seller.api('GET', '/sales')).sales.filter((sale: { status: string }) => /paid/i.test(sale.status)).length, { timeout: 30000 }).toBe(2)
})

test('unlocking after a deposit quotes the phone payment without linking coins', async ({ page, chain, seller, buyer }) => {
  test.setTimeout(180000)
  await fund(chain, buyer, 200000)
  const firstId = await place(buyer, seller, 'Field notes zine', 15000)
  await openNative(page, buyer, firstId)
  await page.getByRole('button', { name: 'Pay from your node wallet', exact: true }).click()
  await confirmNative(page, '15,000 sats')
  await expect.poll(() => chain.mempool().length, { timeout: 20000 }).toBe(1)
  const firstTxid = chain.mempool()[0]
  chain.mine(1)
  await expect.poll(async () => (await buyer.balance()).spendableSats, { timeout: 20000 }).toBe(0)

  const secondId = await place(buyer, seller, 'Glaze recipe card', 12000)
  await buyer.lock()
  await openNative(page, buyer, secondId)
  await expect(page.getByRole('button', { name: 'Use that change anyway', exact: true })).toBeEnabled({ timeout: 20000 })
  await page.getByRole('button', { name: 'Use that change anyway', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Unlock wallet', exact: true })).toBeVisible()

  chain.fund(await buyer.receiveAddress(), 50000)
  await expect.poll(async () => (await buyer.balance()).spendableSats, { timeout: 20000 }).toBe(50000)
  // The phone wallet polls every 15s. Unlock must re-read that balance, not
  // the held-back choice stored when the unlock step opened.
  await expect.poll(async () => page.getByText('change from earlier payments would cover').count(), { timeout: 25000 }).toBe(0)

  await page.getByLabel('Wallet passphrase').fill(PASSPHRASE)
  await page.getByRole('button', { name: 'Unlock wallet', exact: true }).click()
  await confirmNative(page, '12,000 sats', false)
  await expect.poll(() => chain.mempool().length, { timeout: 20000 }).toBe(1)
  const secondTx = chain.tx(chain.mempool()[0])
  expect(secondTx.vin.map((input: { txid: string }) => input.txid)).not.toContain(firstTxid)
})
