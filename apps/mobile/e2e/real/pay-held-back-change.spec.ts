import { test, expect, PASSPHRASE, type Chain, type TestNode } from './harness.ts'
import type { Page } from '@playwright/test'

// https://github.com/OpenBazaar/openbazaar-rs/issues/289
// One fresh coin pays the first order. The change is held back so the two
// payments stay unlinked, and the second order can spend it only after the
// buyer reads the link warning and agrees.

async function fund(chain: Chain, node: TestNode, sats: number) {
  chain.fund(await node.receiveAddress(), sats)
  await expect.poll(async () => (await node.balance()).spendableSats, { timeout: 20000 }).toBe(sats)
}

async function buy(page: Page, seller: TestNode, buyer: TestNode, title: string, price: number) {
  await seller.addListing({ title, kind: 'digital', price })
  await buyer.follow(seller)
  await page.goto(buyer.ui)
  await page.getByLabel('Search stores and listings', { exact: true }).fill(title)
  await page.getByRole('button', { name: `View ${title}`, exact: true }).click()
  await page.getByRole('button', { name: 'Buy now', exact: true }).click()
  await page.getByLabel('Delivery note or reply contact', { exact: true }).fill('Send to this test node.')
  await page.getByRole('button', { name: 'Place order', exact: true }).click()
  const payment = page.getByRole('region', { name: 'Payment for Brook and Pine' })
  await expect(payment).toContainText('Awaiting payment', { timeout: 30000 })
  return payment
}

async function openUnpaidOrder(page: Page, title: string) {
  await page.getByRole('navigation', { name: 'Orders and wallet' }).getByRole('button', { name: 'Your orders' }).click()
  await page.getByRole('button', { name: `Order from Brook and Pine: ${title}` }).click()
  const payment = page.getByRole('region', { name: 'Payment for Brook and Pine' })
  await expect(payment.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeVisible({ timeout: 30000 })
  return payment
}

async function confirmPayment(page: Page, amount: string, link = false) {
  const confirm = page.getByRole('dialog', { name: 'Confirm payment' })
  await expect(confirm).toContainText(amount)
  if (link)
    await expect(confirm).toContainText('This spends change from an earlier payment, so the two payments are linkable on chain.')
  else
    await expect(confirm).not.toContainText('linkable on chain')
  await confirm.getByLabel('Wallet passphrase').fill(PASSPHRASE)
  await confirm.getByRole('button', { name: 'Confirm payment', exact: true }).click()
  await expect(confirm).toBeHidden()
}

async function unpaidOrder(buyer: TestNode, title: string) {
  const orders = (await buyer.api('GET', '/orders')).orders as { lines: { title: string }[]; payTxid?: string | null; id: string }[]
  return orders.find(order => order.lines[0]?.title === title)
}

test('one coin pays two orders after the buyer agrees to spend the change', async ({ page, chain, seller, buyer }) => {
  test.setTimeout(120000)
  await fund(chain, buyer, 200000)

  const first = await buy(page, seller, buyer, 'Field notes zine', 15000)
  await first.getByRole('button', { name: 'Pay from your node wallet', exact: true }).click()
  await confirmPayment(page, '15,000 sats')
  await expect.poll(() => chain.mempool().length, { timeout: 20000 }).toBe(1)
  const firstTxid = chain.mempool()[0]
  chain.mine(1)
  await expect(first).toContainText(/Paid/, { timeout: 30000 })

  await expect.poll(async () => (await buyer.balance()).spendableSats, { timeout: 20000 }).toBe(0)
  const held = await buyer.balance()
  expect(held.heldBackSats).toBeGreaterThan(15000)

  const second = await buy(page, seller, buyer, 'Glaze recipe card', 12000)
  await expect(second.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeDisabled()
  await expect(second).toContainText('change from earlier payments would cover')
  await expect(second).toContainText('spending it links this payment to the earlier one')
  await expect(second.getByRole('button', { name: 'Use that change anyway', exact: true })).toBeEnabled()

  // Canceling the confirmation leaves the change unspent.
  await second.getByRole('button', { name: 'Use that change anyway', exact: true }).click()
  const confirm = page.getByRole('dialog', { name: 'Confirm payment' })
  await expect(confirm).toContainText('12,000 sats')
  await expect(confirm).toContainText('This spends change from an earlier payment, so the two payments are linkable on chain.')
  await confirm.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(confirm).toBeHidden()
  expect(chain.mempool()).toEqual([])
  expect((await unpaidOrder(buyer, 'Glaze recipe card'))?.payTxid ?? null).toBeFalsy()
  expect((await buyer.balance()).heldBackSats).toBe(held.heldBackSats)

  await second.getByRole('button', { name: 'Use that change anyway', exact: true }).click()
  await confirmPayment(page, '12,000 sats', true)
  await expect.poll(() => chain.mempool().length, { timeout: 20000 }).toBe(1)
  const secondTx = chain.tx(chain.mempool()[0])
  expect(secondTx.vin.map((input: { txid: string }) => input.txid)).toContain(firstTxid)
  chain.mine(1)
  await expect(second).toContainText(/Paid/, { timeout: 30000 })
  await expect.poll(async () => (await seller.api('GET', '/sales')).sales.filter((sale: { status: string }) => /paid/i.test(sale.status)).length, { timeout: 30000 }).toBe(2)
})

test('declining the change offer leaves the second order unpaid', async ({ page, chain, seller, buyer }) => {
  test.setTimeout(120000)
  await fund(chain, buyer, 200000)
  const first = await buy(page, seller, buyer, 'Field notes zine', 15000)
  await first.getByRole('button', { name: 'Pay from your node wallet', exact: true }).click()
  await confirmPayment(page, '15,000 sats')
  await expect.poll(() => chain.mempool().length, { timeout: 20000 }).toBe(1)
  chain.mine(1)
  await expect(first).toContainText(/Paid/, { timeout: 30000 })
  await expect.poll(async () => (await buyer.balance()).spendableSats, { timeout: 20000 }).toBe(0)

  await buy(page, seller, buyer, 'Glaze recipe card', 12000)
  const second = await openUnpaidOrder(page, 'Glaze recipe card')
  await expect(second.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeDisabled()
  await expect(second).toContainText('spending it links this payment to the earlier one')
  await expect(second.getByRole('button', { name: 'Use that change anyway', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Back to orders', exact: true }).click()
  expect(chain.mempool()).toEqual([])
  expect((await unpaidOrder(buyer, 'Glaze recipe card'))?.payTxid ?? null).toBeFalsy()
  expect((await buyer.balance()).spendableSats).toBe(0)
  expect((await buyer.balance()).heldBackSats).toBeGreaterThan(15000)
})
