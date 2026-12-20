import { test, expect, type Page } from '@playwright/test'
import { setupMockUpdater } from './updater-mock'

const btcAddress = `tb1p${'q'.repeat(58)}`

test.afterEach(async ({ page }) => {
  await page.unrouteAll({ behavior: 'ignoreErrors' })
})

async function walletFixture(page: Page, network: 'testnet4' | 'mainnet' = 'testnet4') {
  const address = network === 'mainnet' ? `bc1p${'q'.repeat(58)}` : btcAddress
  await page.route('**/network', route =>
    route.fulfill({
      json: {
        network,
        confirmations: 1,
        publicChainServer: false,
        lightning: 'available',
        silentPayments: 'code-only'
      }
    })
  )
  await page.route('**/wallet', route =>
    route.fulfill({
      json: {
        network,
        balance: {
          totalSats: 5_000,
          spendableSats: 5_000,
          confirmedSats: 5_000,
          pendingSats: 0,
          heldBackSats: 0
        },
        receiveAddress: address,
        lastSync: 1794560000,
        syncError: null,
        activity: []
      }
    })
  )
  await page.route('**/lock', route =>
    route.fulfill({
      json: {
        state: 'locked',
        autoLockMinutes: 15,
        autoLockRange: [1, 60],
        lockInSecs: 0,
        failedAttempts: 0,
        retryAfterSecs: 0,
        rememberDevice: false,
        rememberAvailable: true,
        backupConfirmed: true,
        minPassphraseChars: 8
      }
    })
  )
  await page.route('**/ln/status', route =>
    route.fulfill({
      json: {
        enabled: true,
        network: network === 'mainnet' ? 'bitcoin' : 'signet',
        running: true,
        keys: 'ready',
        nodeId: `03${'b'.repeat(64)}`,
        balances: { lightningSats: 0, inboundSats: 50_000, onchainSats: 0 },
        channels: [],
        reveals: []
      }
    })
  )
  await page.route('**/orders', route => route.fulfill({ json: { orders: [] } }))
  await page.route('**/store/profile', route =>
    route.fulfill({
      json: {
        role: 'seller',
        storeKey: 'c'.repeat(64),
        name: 'Trial Store',
        setUp: true,
        network
      }
    })
  )
  await page.route('**/rates', route =>
    route.fulfill({
      json: {
        currencies: { USD: 100_000, EUR: 90_000, GBP: 80_000, JPY: 15_000_000 },
        ageSecs: 10,
        source: 'coinbase'
      }
    })
  )
  return address
}

async function openWallet(page: Page) {
  await page.goto('/')
  const opener = page.getByRole('button', { name: 'Open navigation', exact: true })
  if (await opener.isVisible()) await opener.click()
  await page.getByRole('button', { name: 'Wallet', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Your wallet', exact: true })).toBeVisible()
}

test('wallet on-ramp shows testnet4 faucet with copyable address', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  const address = await walletFixture(page, 'testnet4')
  await setupMockUpdater(page)
  await openWallet(page)

  const onramp = page.locator('.ob-onramp')
  await expect(onramp.getByRole('heading', { name: 'Add funds / Buy crypto', exact: true })).toBeVisible()
  await expect(onramp.getByRole('tab', { name: 'Testnet4 faucet', exact: true })).toHaveAttribute(
    'aria-selected',
    'true'
  )
  await expect(onramp.getByText('Testnet4 faucet', { exact: true }).first()).toBeVisible()
  // Address lives in the Fund panel above the on-ramp (one-click Copy).
  await page.locator('.ob-wallet-receive-panel > .ob-wallet-receive').getByRole('button', { name: 'Copy receive address', exact: true }).click()
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(address)

  await onramp.getByRole('button', { name: 'Open Testnet4 faucet ↗', exact: true }).click()
  const calls = await page.evaluate(
    () =>
      (
        window as unknown as {
          __MOCK_SHELL__: { getCalls: () => Array<{ command: string; args?: { url?: string } }> }
        }
      ).__MOCK_SHELL__.getCalls()
  )
  expect(calls.some(c => c.command === 'open_external_url' && c.args?.url?.includes('mempool.space/testnet4/faucet'))).toBeTruthy()
})

test('wallet on-ramp mainnet shows KYC and privacy tabs with disclosure', async ({ page }) => {
  await walletFixture(page, 'mainnet')
  await openWallet(page)

  const onramp = page.locator('.ob-onramp')
  await expect(onramp.getByRole('tab', { name: 'Card / Apple Pay (KYC)', exact: true })).toHaveAttribute(
    'aria-selected',
    'true'
  )
  await expect(onramp).toContainText('Buying with a card or bank opens the provider')
  await expect(onramp.getByText('Coinbase Onramp', { exact: true })).toBeVisible()
  await expect(onramp.getByText('MoonPay', { exact: true })).toBeVisible()
  await expect(onramp.getByText('Strike', { exact: true })).toBeVisible()
  await expect(onramp.getByText('Cash App', { exact: true })).toBeVisible()

  await onramp.getByRole('tab', { name: 'Privacy / No KYC', exact: true }).click()
  await expect(onramp.getByText('RoboSats', { exact: true })).toBeVisible()
  await expect(onramp.getByText('Bisq 2 / Bisq Easy', { exact: true })).toBeVisible()
  await expect(onramp.getByText('RetoSwap / Haveno', { exact: true })).toBeVisible()
  await expect(onramp.getByText('Trocador', { exact: true })).toBeVisible()
  await expect(onramp.getByRole('tab', { name: 'Testnet4 faucet' })).toHaveCount(0)
})

test('checkout shortfall shows Add funds with card / bank and deposit watcher', async ({ page }) => {
  const address = `tb1p${'r'.repeat(58)}`
  let spendable = 1_000
  const order = {
    id: 'ab'.repeat(16),
    created: 1794440000,
    seller: 'Marlow Goods',
    storeId: 'c'.repeat(64),
    status: 'Awaiting payment',
    settlement: 'direct',
    network: 'testnet4',
    itemsSats: 50_000,
    shippingSats: 0,
    totalSats: 50_000,
    receivedSats: 0,
    confirmations: 0,
    txids: [],
    payment: {
      address: `tb1p${'s'.repeat(58)}`,
      amountSats: 50_000,
      network: 'testnet4'
    },
    lines: [
      {
        title: 'Field recordings',
        listingHash: 'c'.repeat(64),
        quantity: 1,
        kind: 'digital',
        priceSats: 50_000
      }
    ]
  }

  await page.route('**/network', route =>
    route.fulfill({
      json: {
        network: 'testnet4',
        confirmations: 1,
        publicChainServer: false,
        lightning: 'available',
        silentPayments: 'code-only'
      }
    })
  )
  await page.route('**/wallet', route =>
    route.fulfill({
      json: {
        network: 'testnet4',
        balance: {
          totalSats: spendable,
          spendableSats: spendable,
          confirmedSats: spendable,
          pendingSats: 0,
          heldBackSats: 0
        },
        receiveAddress: address,
        lastSync: 1794560000,
        syncError: null,
        activity: []
      }
    })
  )
  await page.route('**/lock', route =>
    route.fulfill({
      json: {
        state: 'unlocked',
        autoLockMinutes: 15,
        autoLockRange: [1, 60],
        lockInSecs: 900,
        failedAttempts: 0,
        retryAfterSecs: 0,
        rememberDevice: false,
        rememberAvailable: true,
        backupConfirmed: true,
        minPassphraseChars: 8
      }
    })
  )
  await page.route('**/ln/status', route =>
    route.fulfill({
      json: { enabled: false, running: false, balances: null, channels: [], reveals: [] }
    })
  )
  await page.route('**/rates', route =>
    route.fulfill({
      json: {
        currencies: { USD: 100_000, EUR: 90_000, GBP: 80_000, JPY: 15_000_000 },
        ageSecs: 10,
        source: 'coinbase'
      }
    })
  )
  await page.route('**/store/profile', route =>
    route.fulfill({
      json: {
        role: 'buyer',
        storeKey: 'c'.repeat(64),
        name: '',
        setUp: false,
        network: 'testnet4'
      }
    })
  )
  await page.route('**/orders', route => route.fulfill({ json: { orders: [order] } }))
  await page.route('**/orders/*', route => route.fulfill({ json: order }))

  await page.goto('/')
  const opener = page.getByRole('button', { name: 'Open navigation', exact: true })
  if (await opener.isVisible()) await opener.click()
  await page.getByRole('navigation', { name: 'Orders and wallet', exact: true })
    .getByRole('button', { name: 'Your orders', exact: true })
    .click()
  await page.getByRole('button', { name: /^Order from Marlow Goods/ }).click()

  await expect(page.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeDisabled()
  await expect(page.getByText(/spendable sats/i)).toBeVisible()
  await page.getByRole('button', { name: 'Add funds with card / bank', exact: true }).click()

  const bridge = page.locator('.ob-onramp.is-checkout')
  await expect(bridge.getByRole('button', { name: 'Copy receive address', exact: true })).toBeVisible()
  await expect(bridge).not.toContainText('Waiting for deposit to arrive')
  await expect(bridge.getByRole('button', { name: 'Check for deposit', exact: true })).toBeVisible()
  // Header and panel shortfall amounts must match (exact shortfall, not buy buffer alone).
  await expect(page.getByText(/Short by/i).first()).toBeVisible()
  await expect(bridge).toContainText('Recommended buy:')
  await expect(bridge).not.toContainText(/app ID|public key|registry/i)

  await bridge.getByRole('button', { name: 'Check for deposit', exact: true }).click()
  await expect(bridge).toContainText('Waiting for deposit to arrive')

  // Simulate the deposit arriving; refresh the wallet so checkout sees the new balance.
  spendable = 100_000
  await page.getByRole('button', { name: 'Fund your node wallet', exact: true }).click()
  await page.getByRole('button', { name: 'Refresh wallet', exact: true }).click()
  await expect(page.locator('.ob-wallet-amount strong').first()).toContainText('100,000')
  if (await opener.isVisible()) await opener.click()
  await page.getByRole('navigation', { name: 'Orders and wallet', exact: true })
    .getByRole('button', { name: 'Your orders', exact: true })
    .click()
  await page.getByRole('button', { name: /^Order from Marlow Goods/ }).click()
  await expect(page.getByRole('button', { name: 'Pay from your node wallet', exact: true })).toBeEnabled()
  await expect(page.getByRole('button', { name: 'Add funds with card / bank', exact: true })).toHaveCount(0)
})

test('checkout shows Syncing wallet… instead of Wallet sync failed during filter sync', async ({ page }) => {
  const address = `tb1p${'r'.repeat(58)}`
  const order = {
    id: 'ab'.repeat(16),
    created: 1794440000,
    seller: 'Marlow Goods',
    storeId: 'c'.repeat(64),
    status: 'Awaiting payment',
    settlement: 'direct',
    network: 'testnet4',
    itemsSats: 50_000,
    shippingSats: 0,
    totalSats: 50_000,
    receivedSats: 0,
    confirmations: 0,
    txids: [],
    payment: {
      address: `tb1p${'s'.repeat(58)}`,
      amountSats: 50_000,
      network: 'testnet4'
    },
    lines: [
      {
        title: 'Field recordings',
        listingHash: 'c'.repeat(64),
        quantity: 1,
        kind: 'digital',
        priceSats: 50_000
      }
    ]
  }

  await page.route('**/network', route =>
    route.fulfill({
      json: {
        network: 'testnet4',
        confirmations: 1,
        publicChainServer: false,
        lightning: 'unavailable',
        silentPayments: 'code-only',
        chainBackend: {
          backend: 'compact-filters',
          privacy: 'public',
          scannedHeight: 100,
          peers: 1,
          syncing: true,
          fallbackActive: false
        }
      }
    })
  )
  await page.route('**/wallet', route =>
    route.fulfill({
      json: {
        network: 'testnet4',
        balance: {
          totalSats: 0,
          spendableSats: 0,
          confirmedSats: 0,
          pendingSats: 0,
          heldBackSats: 0
        },
        receiveAddress: address,
        lastSync: null,
        syncError: 'compact block filters are syncing (checked through block 100)',
        activity: []
      }
    })
  )
  await page.route('**/lock', route =>
    route.fulfill({
      json: {
        state: 'unlocked',
        autoLockMinutes: 15,
        autoLockRange: [1, 60],
        lockInSecs: 900,
        failedAttempts: 0,
        retryAfterSecs: 0,
        rememberDevice: false,
        rememberAvailable: true,
        backupConfirmed: true,
        minPassphraseChars: 8
      }
    })
  )
  await page.route('**/ln/status', route =>
    route.fulfill({ json: { enabled: false, running: false, balances: null, channels: [], reveals: [] } })
  )
  await page.route('**/rates', route =>
    route.fulfill({
      json: {
        currencies: { USD: 100_000, EUR: 90_000, GBP: 80_000, JPY: 15_000_000 },
        ageSecs: 10,
        source: 'coinbase'
      }
    })
  )
  await page.route('**/store/profile', route =>
    route.fulfill({
      json: { role: 'buyer', storeKey: 'c'.repeat(64), name: '', setUp: false, network: 'testnet4' }
    })
  )
  await page.route('**/orders', route => route.fulfill({ json: { orders: [order] } }))
  await page.route('**/orders/*', route => route.fulfill({ json: order }))

  await page.goto('/')
  const opener = page.getByRole('button', { name: 'Open navigation', exact: true })
  if (await opener.isVisible()) await opener.click()
  await page.getByRole('navigation', { name: 'Orders and wallet', exact: true })
    .getByRole('button', { name: 'Your orders', exact: true })
    .click()
  await page.getByRole('button', { name: /^Order from Marlow Goods/ }).click()

  await expect(page.getByText('Syncing wallet…')).toBeVisible()
  await expect(page.getByText('Wallet sync failed.')).toHaveCount(0)
})

test('wallet on-ramp starts deposit watching after opening a provider', async ({ page }) => {
  await walletFixture(page, 'mainnet')
  await setupMockUpdater(page)
  await openWallet(page)

  const onramp = page.locator('.ob-onramp')
  await expect(onramp.getByRole('button', { name: 'Check for deposit', exact: true })).toBeVisible()
  await expect(onramp).not.toContainText('Waiting for deposit to arrive')
  await expect(onramp).not.toContainText(/app ID|public key|registry/i)

  await onramp.getByRole('button', { name: 'Open Coinbase Onramp ↗', exact: true }).click()
  await expect(onramp).toContainText('Waiting for deposit to arrive')
})
