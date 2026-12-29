import { test, expect, type Page } from '@playwright/test'
import { mkdirSync } from 'node:fs'
import path from 'node:path'
import { setupMockUpdater } from './updater-mock'

function settingsToggle(page: Page) {
  return page.getByRole('complementary', { name: 'Main navigation', exact: true }).getByRole('button', { name: 'Settings', exact: true })
}

async function contentFilters(page: Page) {
  await settingsToggle(page).click()
  await page.getByRole('button', { name: 'Content filters', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Content filters', exact: true })).toBeVisible()
}

test('shopping and settings are separate; browsing preferences persist and apply', async ({ page }) => {
  await page.goto('/')
  const shopping = page.getByRole('navigation', { name: 'Shopping', exact: true })
  const categories = page.getByRole('navigation', { name: 'Shopping categories', exact: true })
  await expect(shopping.getByRole('button', { name: 'Products', exact: true })).toBeVisible()
  await expect(shopping.getByRole('button', { name: 'Wallet', exact: true })).toHaveCount(0)
  await expect(categories.getByRole('button', { name: 'Books', exact: true })).toBeVisible()
  await expect(page.getByRole('navigation', { name: 'Settings', exact: true })).toBeHidden()
  await settingsToggle(page).click()
  await page.keyboard.press('Escape')
  await expect(settingsToggle(page)).toBeFocused()
  await expect(page.getByRole('navigation', { name: 'Settings', exact: true })).toBeHidden()
  await contentFilters(page)
  await expect(page.getByRole('navigation', { name: 'Settings', exact: true })).toBeHidden()
  await expect(page.getByLabel('Search stores and listings', { exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Content rating', exact: true })).toHaveCount(0)
  await page.getByLabel('Sensitive listings', { exact: true }).selectOption('cover')
  await page.getByRole('switch', { name: 'Hide weapons', exact: true }).check()
  await page.getByRole('textbox', { name: 'Blocked words', exact: true }).fill('notebook')
  await page.getByRole('textbox', { name: 'Blocked words', exact: true }).press('Enter')
  await expect(page.getByRole('list', { name: 'Blocked words list', exact: true })).toContainText('notebook')
  await page.getByRole('switch', { name: 'Safe mode', exact: true }).uncheck()
  await expect(page.getByLabel('Sensitive listings', { exact: true })).toBeDisabled()
  await expect(page.getByRole('switch', { name: 'Hide weapons', exact: true })).toBeDisabled()
  await expect(page.getByRole('textbox', { name: 'Blocked words', exact: true })).toBeEnabled()
  await page.reload()
  await contentFilters(page)
  await expect(page.getByRole('switch', { name: 'Safe mode', exact: true })).not.toBeChecked()
  await expect(page.getByLabel('Sensitive listings', { exact: true })).toHaveValue('cover')
  await expect(page.getByRole('switch', { name: 'Hide weapons', exact: true })).toBeChecked()
  await expect(page.getByRole('list', { name: 'Blocked words list', exact: true })).toContainText('notebook')
  await page.getByRole('button', { name: 'Products', exact: true }).click()
  await page.getByLabel('Search stores and listings', { exact: true }).fill('notebook')
  await expect(page.getByRole('button', { name: 'View Clothbound notebook', exact: true })).toHaveCount(0)
  await settingsToggle(page).click()
  await page.getByRole('button', { name: 'Store labels', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Store labels', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save label', exact: true })).toBeVisible()
})

test('a hidden product can be restored from content filters', async ({ page }) => {
  await page.goto('/')
  await page.getByLabel('Search stores and listings', { exact: true }).fill('Clothbound notebook')
  await page.getByRole('button', { name: 'View Clothbound notebook', exact: true }).click()
  await page.getByRole('button', { name: 'Hide this listing', exact: true }).click()
  await contentFilters(page)
  await page.locator('summary').filter({ hasText: 'Hidden sellers & listings' }).click()
  await page.getByRole('button', { name: 'Unhide listing Clothbound notebook', exact: true }).click()
  await expect(page.getByText('No hidden sellers or listings.', { exact: true })).toBeVisible()
  await page.locator('summary').filter({ hasText: 'Label sources' }).click()
  await expect(page.getByRole('heading', { name: 'Add a label source', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Follow source', exact: true })).toBeDisabled()
  await page.getByRole('button', { name: 'Products', exact: true }).click()
  await page.getByLabel('Search stores and listings', { exact: true }).fill('Clothbound notebook')
  await expect(page.getByRole('button', { name: 'View Clothbound notebook', exact: true })).toBeVisible()
})

test('the mobile drawer keeps utilities accessible and preferences fit a narrow screen', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 740 })
  await page.goto('/')
  await page.getByRole('button', { name: 'Open navigation', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Wallet', exact: true })).toBeInViewport()
  await contentFilters(page)
  await expect(page.getByRole('button', { name: 'Open navigation', exact: true })).toHaveAttribute('aria-expanded', 'false')
  await expect(page.getByRole('heading', { name: 'Content filters', exact: true })).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBeTruthy()
  const cards = page.locator('.ob-settings-card')
  for (const card of await cards.all()) {
    const bounds = await card.boundingBox()
    expect(bounds!.x).toBeGreaterThanOrEqual(0)
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(320)
  }
  await page.getByRole('button', { name: 'Open navigation', exact: true }).click()
  await page.getByRole('button', { name: 'Tools and supplies', exact: true }).click()
  await expect(page.getByRole('heading', { name: /^Tools/ })).toBeVisible()
})

test('Zcash settings say how to turn it on when the node has no indexer', async ({ page }) => {
  await page.goto('/')
  await settingsToggle(page).click()
  await page.getByRole('button', { name: 'Zcash', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Zcash is off on this node', exact: true })).toBeVisible()
  await expect(page.getByLabel('Zcash indexer URL', { exact: true })).toHaveValue('http://127.0.0.1:8137')
  await expect(page.getByRole('button', { name: 'Enable Zcash', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Stores that take Zcash', exact: true })).toHaveCount(0)
  await expect(page.getByRole('switch', { name: 'Marlow Goods' })).toHaveCount(0)
})

test('Zcash settings switch your own store on, and say who stops seeing it, how it is paid, and why orders are declined', async ({ page }) => {
  const network = await (await page.request.get('/network')).json()
  await page.route('**/network', route => route.fulfill({ json: { ...network, zecBackend: { ...network.zecBackend, enabled: true, backend: 'mock' } } }))
  let on = false
  await page.route('**/zec/stores', route => {
    if (route.request().method() === 'PUT') on = route.request().postDataJSON().accept
    return route.fulfill({ json: { network: 'testnet', enabled: true, stores: [{ seller: 'Brook and Pine', own: true, acceptsZec: on, problem: on ? 'This node has no ZEC price right now, so it cannot price a Zcash order. Try again in a few minutes.' : null }] } })
  })
  await page.goto('/')
  await page.getByRole('button', { name: 'Settings', exact: true }).click()
  await page.getByRole('button', { name: 'Zcash', exact: true }).click()
  const own = page.getByRole('switch', { name: /^Brook and Pine/ })
  await expect(own).not.toBeChecked()
  await expect(page.getByText('Your store. People still on the first release, v0.1.0-alpha.1, will not see it while Zcash is on, until they update.', { exact: true })).toBeVisible()
  await expect(page.getByText("A buyer on another node who chooses Zcash gets a shielded address and a ZEC amount from this node, at this node's rate, good for one hour.")).toBeVisible()
  await expect(page.getByText(/Zcash orders are declined for now/)).toHaveCount(0)
  await own.click()
  await expect(own).toBeChecked()
  expect(on).toBe(true)
  await expect(page.getByRole('alert').filter({ hasText: 'Zcash orders are declined for now. This node has no ZEC price right now' })).toBeVisible()
})

test('Settings can mint a pairing code for another browser', async ({ page }) => {
  await page.goto('/')
  await page.getByRole('button', { name: 'Settings', exact: true }).click()
  await page.getByRole('button', { name: 'Browsers', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Browsers', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Pairing code', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Create pairing code', exact: true }).click()
  const code = page.getByRole('status', { name: 'Pairing code', exact: true })
  await expect(code).toBeVisible()
  await expect(code.locator('code')).toHaveText(/^[ABCDEFGHJKMNPQRSTVWXYZ23456789]{4}-[ABCDEFGHJKMNPQRSTVWXYZ23456789]{4}$/)
  await expect(page.getByRole('button', { name: 'Copy pairing code', exact: true })).toBeVisible()
  await expect(page.getByText('This code works once and expires after 5 minutes. Type it in the other browser.', { exact: true })).toBeVisible()
  await expect(page.getByText(/pairing\.token/)).toHaveCount(0)
})

test('Monero settings say how to turn it on when the node has no daemon', async ({ page }) => {
  await page.goto('/')
  await settingsToggle(page).click()
  await page.getByRole('button', { name: 'Monero', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Monero is off on this node', exact: true })).toBeVisible()
  await expect(page.getByLabel('Monero daemon URL', { exact: true })).toHaveValue('http://127.0.0.1:38081')
  await expect(page.getByRole('button', { name: 'Enable Monero', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Stores that take Monero', exact: true })).toHaveCount(0)
  await expect(page.getByRole('switch', { name: 'Marlow Goods' })).toHaveCount(0)
})

test('Monero settings switch your own store on, and say why orders are declined', async ({ page }) => {
  const network = await (await page.request.get('/network')).json()
  await page.route('**/network', route => route.fulfill({ json: { ...network, xmrBackend: { ...network.xmrBackend, backend: 'own-node' } } }))
  let on = false
  await page.route('**/xmr/stores', route => {
    if (route.request().method() === 'PUT') on = route.request().postDataJSON().accept
    return route.fulfill({ json: { network: 'stagenet', enabled: true, stores: [{ seller: 'Brook and Pine', own: true, acceptsXmr: on, problem: on ? 'Monero is off on this node. Start it with --xmr-daemon.' : null }] } })
  })
  await page.goto('/')
  await page.getByRole('button', { name: 'Settings', exact: true }).click()
  await page.getByRole('button', { name: 'Monero', exact: true }).click()
  const own = page.getByRole('switch', { name: /^Brook and Pine/ })
  await expect(own).not.toBeChecked()
  await expect(page.getByText('Your store.', { exact: true })).toBeVisible()
  await expect(page.getByText('A buyer who chooses Monero gets a subaddress and an XMR amount.')).toBeVisible()
  await expect(page.getByText(/Monero orders are declined for now/)).toHaveCount(0)
  await own.click()
  await expect(own).toBeChecked()
  expect(on).toBe(true)
  await expect(page.getByRole('alert').filter({ hasText: 'Monero orders are declined for now. Monero is off on this node' })).toBeVisible()
})

test('Settings keeps Bitcoin, Lightning, Zcash, and Monero on a mainnet node', async ({ page }) => {
  const network = await (await page.request.get('/network')).json()
  await page.route('**/network', route => route.fulfill({ json: { ...network, network: 'mainnet' } }))
  await page.goto('/', { waitUntil: 'networkidle' })
  await expect(page.locator('.ob-network-pill > summary')).toContainText('Mainnet')
  await settingsToggle(page).click()
  const settings = page.getByRole('navigation', { name: 'Settings', exact: true })
  await expect(settings.getByRole('button', { name: 'Bitcoin', exact: true })).toBeVisible()
  await expect(settings.getByRole('button', { name: 'Lightning', exact: true })).toBeVisible()
  await expect(settings.getByRole('button', { name: 'Zcash', exact: true })).toBeVisible()
  await expect(settings.getByRole('button', { name: 'Monero', exact: true })).toBeVisible()
})


test('desktop Bitcoin settings can switch Mainnet to Testnet4', async ({ page }) => {
  await setupMockUpdater(page)
  const network = await (await page.request.get('/network')).json()
  let current = 'mainnet'
  await page.route('**/network', route => route.fulfill({ json: { ...network, network: current } }))
  await page.goto('/')
  await settingsToggle(page).click()
  await page.getByRole('navigation', { name: 'Settings', exact: true }).getByRole('button', { name: 'Bitcoin', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Bitcoin', exact: true })).toBeVisible()
  const select = page.getByLabel('Bitcoin network', { exact: true })
  await expect(select).toHaveValue('mainnet')
  current = 'testnet4'
  await select.selectOption('testnet4')
  await expect(page.getByRole('status').filter({ hasText: 'Switching network' })).toBeVisible()
  await expect.poll(async () => {
    return page.evaluate(() => {
      const shell = (window as unknown as { __MOCK_SHELL__?: { getCalls: () => { command: string; args?: { network?: string } }[] } }).__MOCK_SHELL__
      return (shell?.getCalls() ?? [])
        .filter(call => call.command === 'set_desktop_network')
        .map(call => call.args?.network)
    })
  }).toEqual(['testnet4'])
  await expect(select).toHaveValue('testnet4')
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('every Settings tab is spaced cleanly in dark mode', async ({ page }) => {
  await setupMockUpdater(page, { stage: 'available' })
  const network = await (await page.request.get('/network')).json()
  await page.route('**/network', route => route.fulfill({ json: { ...network, network: 'mainnet' } }))
  await page.route('**/store/profile', route =>
    route.fulfill({
      json: {
        role: 'seller',
        storeKey: 'c'.repeat(64),
        name: 'Brook and Pine',
        setUp: true,
        handle: 'brook',
        location: 'US',
        about: '',
      },
    }),
  )
  await page.addInitScript(() => {
    try { localStorage.setItem('ob-theme', 'dark') } catch {}
    document.documentElement.dataset.obTheme = 'dark'
  })
  await page.setViewportSize({ width: 1440, height: 1100 })
  await page.goto('/')
  await page.getByLabel('Appearance', { exact: true }).selectOption('dark')
  await expect(page.locator('html')).toHaveAttribute('data-ob-theme', 'dark')
  const outDir = path.join('test-results', 'settings-tabs')
  mkdirSync(outDir, { recursive: true })

  const tabs = [
    'Content filters',
    'Addresses',
    'Store labels',
    'Home node',
    'Browsers',
    'Bitcoin',
    'Lightning',
    'Zcash',
    'Monero',
    'Tor',
    'App updates',
    'Followed stores',
    'Store settings',
  ] as const

  for (const tab of tabs) {
    await settingsToggle(page).click()
    const nav = page.getByRole('navigation', { name: 'Settings', exact: true })
    const item = nav.getByRole('button', { name: tab, exact: true })
    await expect(item).toBeVisible()
    await item.click()
    await expect(page.locator('h1').first()).toBeVisible()
    const shot = path.join(outDir, `${tab.toLowerCase().replace(/\s+/g, '-')}.png`)
    await page.locator('#ob-content').screenshot({ path: shot })

    const metrics = await page.evaluate(() => {
      const cards = [...document.querySelectorAll('.ob-settings-card, .ob-store-section, .ob-update-card, .ob-address-card')]
      const selects = [...document.querySelectorAll('.ob-settings-page select, .ob-store-section select')]
      const alerts = [...document.querySelectorAll('.ob-settings-page .ob-form-error, .ob-settings-notice, .ob-settings-status, .ob-inline-notice')]
      const cardPads = cards.map(card => {
        const style = getComputedStyle(card)
        return {
          padTop: parseFloat(style.paddingTop),
          padLeft: parseFloat(style.paddingLeft),
          radius: parseFloat(style.borderRadius),
        }
      })
      const selectHeights = selects.map(el => (el as HTMLElement).getBoundingClientRect().height)
      const alertPads = alerts.map(el => {
        const style = getComputedStyle(el)
        return { padTop: parseFloat(style.paddingTop), padLeft: parseFloat(style.paddingLeft) }
      })
      return { cardPads, selectHeights, alertPads, overflow: document.documentElement.scrollWidth > innerWidth + 1 }
    })
    expect(metrics.overflow, `${tab} should not overflow horizontally`).toBeFalsy()
    for (const pad of metrics.cardPads) {
      expect(pad.padTop, `${tab} card padding`).toBeGreaterThanOrEqual(18)
      expect(pad.padLeft, `${tab} card padding`).toBeGreaterThanOrEqual(18)
      expect(pad.radius, `${tab} card radius`).toBeGreaterThanOrEqual(8)
    }
    for (const height of metrics.selectHeights) {
      expect(height, `${tab} select height`).toBeGreaterThanOrEqual(36)
      expect(height, `${tab} select height`).toBeLessThanOrEqual(52)
    }
    for (const pad of metrics.alertPads) {
      expect(pad.padTop, `${tab} alert padding`).toBeGreaterThanOrEqual(10)
      expect(pad.padLeft, `${tab} alert padding`).toBeGreaterThanOrEqual(12)
    }
  }
})

test('Settings breadcrumb toggles the settings menu open and closed', async ({ page }) => {
  await page.goto('/')
  await contentFilters(page)
  const settings = page.getByRole('navigation', { name: 'Settings', exact: true })
  const breadcrumb = page.locator('.ob-breadcrumb').getByRole('button', { name: 'Settings', exact: true })
  await expect(settings).toBeHidden()
  await breadcrumb.click()
  await expect(settings).toBeVisible()
  await breadcrumb.click()
  await expect(settings).toBeHidden()
})

test('Address form names missing fields when submitted incomplete', async ({ page }) => {
  await page.goto('/')
  await settingsToggle(page).click()
  await page.getByRole('button', { name: 'Addresses', exact: true }).click()
  await page.getByRole('button', { name: 'Add an address' }).click()
  await page.getByRole('button', { name: 'Save address', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('To save the address, fill in: Address label, Full name')
})
