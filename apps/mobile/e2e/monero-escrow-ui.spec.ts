import { test, expect, type Page } from '@playwright/test'

test.afterEach(async ({ page }) => {
  await page.unrouteAll({ behavior: 'wait' })
})

async function checkout(page: Page) {
  await page.goto('/')
  await expect(page.locator('.ob-network-pill > summary')).toContainText('Testnet4')
  await page.getByRole('button', { name: 'Products', exact: true }).click()
  await page.getByLabel('Search stores and listings', { exact: true }).fill('Field recordings')
  await page.getByRole('button', { name: 'View Field recordings', exact: true }).click()
  await page.getByRole('button', { name: 'Buy now', exact: true }).click()
  await page.getByLabel('Delivery note or reply contact', { exact: true }).fill('Deliver through this disposable test node.')
  const created = page.waitForResponse(r => r.url().endsWith('/checkout') && r.request().method() === 'POST')
  await page.getByRole('button', { name: 'Place order', exact: true }).click()
  const receipt = await (await created).json()
  return { order: receipt.orders[0], id: receipt.orders[0].orderId as string }
}

function xmrOrder(order: Record<string, unknown>, id: string, extra: Record<string, unknown>) {
  return {
    ...order,
    id,
    created: 1,
    network: 'testnet4',
    settlement: 'escrow',
    receivedSats: 0,
    confirmations: 0,
    txids: [],
    paying: false,
    payment: null,
    escrow: {
      rail: 'xmr',
      fundingSats: 0,
      fundingXmr: '0.062666666667',
      fundingPiconero: '62666666667',
      timeoutHeight: 1,
      address: '55JKixBWcBC4gFUSZEPPvjYdCf9it3aaWjT6gxqF946QEPn7L5PRx6xRKuFw3aPWFw4ELbVULydZvJDrSQFrv3YP4pKkLYE',
      signaturesRequired: 2,
      moderator: { id: 'ab'.repeat(32), name: 'Stagenet Mod', builtIn: false },
      ...extra
    }
  }
}

async function openOrder(page: Page, id: string, state: Record<string, unknown>) {
  await page.route('**/orders/' + id, route => route.fulfill({ json: state }))
  await page.route('**/orders', route => route.fulfill({ json: { orders: [state] } }))
  await page.reload()
  await page.getByRole('button', { name: 'Your orders', exact: true }).click()
  const row = page.getByRole('button', { name: /^Order from / }).first()
  const escrow = state.escrow as { stage?: string; winner?: string }
  const label = escrow.stage === 'released' ? 'Released to the seller' : escrow.winner === 'buyer' ? 'Refunded to the buyer' : ''
  await expect(row).toContainText(label)
  await expect(row).not.toContainText('Settled by the moderator')
  await row.click()
}

test('a cooperative Monero escrow release is labeled as released to the seller', async ({ page }) => {
  const { id, order } = await checkout(page)
  const state = xmrOrder(order, id, {
    stage: 'released',
    winner: 'vendor',
    releaseTxid: 'cb7da283fc0339c36f015d367d369a5e70b05d248afded6204dc81e7f96dfb85'
  })
  state.status = 'Settled by the moderator'
  await openOrder(page, id, state)
  await expect(page.locator('.ob-order-detail-header')).toContainText('Monero')
  await expect(page.locator('.ob-order-detail-header')).not.toContainText('Bitcoin')
  await expect(page.locator('.ob-order-next h2')).toHaveText('Released to the seller')
  await expect(page.getByText('Settlement txid', { exact: true })).toBeVisible()
  await expect(page.getByText('cb7da283fc0339c36f015d367d369a5e70b05d248afded6204dc81e7f96dfb85')).toBeVisible()
  await expect(page.getByText('Payment sent. Waiting for the node to see it on the chain.')).toHaveCount(0)
})

test('a Monero escrow dispute refund shows the buyer refund and settlement txid', async ({ page }) => {
  const { id, order } = await checkout(page)
  const state = xmrOrder(order, id, {
    stage: 'refunded',
    winner: 'buyer',
    settlementTxid: '7b155beb48fedbde2fff9ec05f00410174b89acae44e3393b27f70de9447cdc8'
  })
  state.status = 'Settled by the moderator'
  await openOrder(page, id, state)
  await expect(page.locator('.ob-order-detail-header')).toContainText('Monero')
  await expect(page.locator('.ob-order-next h2')).toHaveText('Refunded to the buyer')
  await expect(page.getByText('7b155beb48fedbde2fff9ec05f00410174b89acae44e3393b27f70de9447cdc8')).toBeVisible()
})

test('seller sales lists a Monero escrow sale', async ({ page }) => {
  await page.route('**/store/profile', async route => {
    const response = await route.fetch()
    const profile = await response.json()
    await route.fulfill({ response, json: { ...profile, role: 'seller' } })
  })
  await page.route('**/escrow/sales', route => route.fulfill({
    json: {
      sales: [{
        id: '0c83b7cc2135afd02d9d6c654a1e6748',
        rail: 'xmr',
        seller: 'Marlow Goods',
        stage: 'released',
        status: 'Settled by the moderator',
        fundingXmr: '0.062666666667',
        address: '55JKixBWcBC4gFUSZEPPvjYdCf9it3aaWjT6gxqF946QEPn7L5PRx6xRKuFw3aPWFw4ELbVULydZvJDrSQFrv3YP4pKkLYE',
        releaseTxid: 'cdd3e335c02f4cd373a67c587a81ad4a7ccb2bf9b46891643cd356e22fec671a',
        settlementTxid: null,
        winner: 'vendor',
        disputeReason: null
      }]
    }
  }))
  await page.goto('/')
  await page.getByRole('button', { name: 'Sales', exact: true }).click()
  const panel = page.getByRole('region', { name: 'Monero escrow sales' })
  await expect(panel).toBeVisible()
  await expect(panel).toContainText('Released to the seller')
  await expect(panel).toContainText('0.062666666667 XMR')
  await expect(panel).toContainText('cdd3e335c02f4cd373a67c587a81ad4a7ccb2bf9b46891643cd356e22fec671a')
})
