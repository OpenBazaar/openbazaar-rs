import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import { test, expect } from './harness.ts'

const monerods = import('../monerod.mjs')

// Monero 2-of-3 FROSTLASS moderated escrow across three real ob-node processes
// (moderator, seller, buyer) on an isolated offline stagenet monerod:
// moderator publishes its xmrEscrow profile, seller enables Monero and accepts
// the moderator, buyer selects "Escrow with Monero" at checkout, sees the
// no-automatic-timeout-refund disclosure, places the order, and completes the
// 2-of-3 FROSTLASS DKG to reach Awaiting funding with a stagenet escrow address
// and QR code. Skips without monerod.
test('a Monero moderated escrow order runs 2-of-3 FROSTLASS DKG across 3 real nodes', async ({ page, spawn }, info) => {
  test.setTimeout(120_000)
  const { available, startMonerod } = await monerods
  info.skip(!available(), 'No monerod binary found')

  const monerod = await startMonerod()
  try {
    const xmrArgs = ['--xmr-daemon', monerod.url, '--no-introductions']

    const moderator = await spawn('xmr-mod', { args: ['--moderate', ...xmrArgs], pollSecs: 2 })
    await moderator.setupWallet()
    await moderator.api('PUT', '/moderator/profile', {
      name: 'Stagenet Arbiter',
      description: 'Independent Monero FROSTLASS test moderator.',
      terms: 'Rules on stagenet escrow disputes.',
      languages: ['en'],
      feeSats: 0,
    })
    const modPublic = await moderator.api('GET', '/public/moderator')
    expect(modPublic.xmrEscrow?.supported).toBe(true)

    const seller = await spawn('xmr-seller', { args: ['--moderator', moderator.address, ...xmrArgs], pollSecs: 2 })
    await seller.setupWallet()
    const store = await seller.openStore('Monero Test Goods')
    await seller.api('PUT', '/xmr/stores', { seller: 'Monero Test Goods', accept: true })
    await seller.api('POST', '/moderators', { address: moderator.address })
    await seller.addListing({ title: 'FROSTLASS Field Kit', kind: 'digital', price: 15000 })

    const buyer = await spawn('xmr-buyer', {
      role: 'buyer',
      args: [
        '--moderator', moderator.address,
        '--escrow-vendor', `${store.name}=${seller.address}`,
        '--escrow-vendor', `${store.storeKey}=${seller.address}`,
        ...xmrArgs,
      ],
      pollSecs: 2,
    })
    await buyer.setupWallet()
    await buyer.api('POST', '/moderators', { address: moderator.address })
    await buyer.follow(seller)

    await page.setViewportSize({ width: 1366, height: 900 })
    await page.goto(buyer.ui)
    await page.getByLabel('Search stores and listings', { exact: true }).fill('FROSTLASS Field Kit')
    await page.getByRole('button', { name: 'View FROSTLASS Field Kit', exact: true }).click()
    await page.getByRole('button', { name: 'Buy now', exact: true }).click()
    await page.getByLabel('Delivery note or reply contact', { exact: true }).fill('Deliver digital kit to stagenet buyer.')
    await page.getByRole('radio', { name: /^Escrow with Monero/ }).check()
    await expect(page.getByText(/No automatic timeout refund/)).toBeVisible()
    await expect(page.getByText('Stagenet Arbiter')).toBeVisible()
    if (process.env.BB49_SHOT_DIR) { await mkdir(process.env.BB49_SHOT_DIR, { recursive: true }); await page.screenshot({ path: join(process.env.BB49_SHOT_DIR, '01-checkout-monero-escrow.png'), fullPage: true }); }

    await page.getByRole('button', { name: 'Place order', exact: true }).click()

    await expect.poll(
      async () => (await buyer.api('GET', '/orders')).orders[0]?.status,
      { timeout: 45_000, intervals: [500] }
    ).toBe('Awaiting funding')
    const order = (await buyer.api('GET', '/orders')).orders[0]
    expect(order.escrow?.rail).toBe('xmr')
    expect(order.escrow?.address).toMatch(/^5/)

    await page.getByRole('navigation', { name: 'Orders and wallet' }).getByRole('button', { name: 'Your orders' }).click()
    await page.getByRole('button', { name: /^Order from Monero Test Goods/ }).first().click()
    const payment = page.getByRole('region', { name: 'Payment for Monero Test Goods' })
    await expect(payment.getByRole('img', { name: 'Monero payment QR code' })).toBeVisible({ timeout: 20_000 })
    await expect(payment.locator('code').filter({ hasText: order.escrow.address })).toBeVisible()
    await expect(payment).toContainText(/No automatic timeout refund/i)
    if (process.env.BB49_SHOT_DIR) { await page.screenshot({ path: join(process.env.BB49_SHOT_DIR, '02-order-awaiting-funding.png'), fullPage: true }); }
  } finally {
    await monerod.stop()
  }
})
