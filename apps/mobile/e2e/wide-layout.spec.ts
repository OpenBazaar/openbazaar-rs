import { test, expect, type Page } from '@playwright/test'
import { mkdirSync } from 'node:fs'

const SHOTS = '/opt/cursor/artifacts/wide-layout'

async function navigation(page: Page, label: string, group?: string) {
  const drawer = page.getByRole('button', { name: 'Open navigation', exact: true })
  if (await drawer.isVisible()) await drawer.click()
  const scope = group
    ? page.getByRole('navigation', { name: group, exact: true })
    : page.getByRole('complementary', { name: 'Main navigation', exact: true })
  await scope.getByRole('button', { name: label, exact: true }).click()
}

async function setting(page: Page, label: string) {
  await navigation(page, 'Settings')
  await page.getByRole('navigation', { name: 'Settings', exact: true }).getByRole('button', { name: label, exact: true }).click()
}

async function sellerFixture(page: Page) {
  await page.route('**/store/profile', async route => {
    const response = await route.fetch()
    await route.fulfill({ json: { ...await response.json(), role: 'seller', setUp: true, name: 'Brook and Pine', tagline: 'Considered goods for everyday living' } })
  })
  await page.route('**/coupons', route => route.fulfill({ json: { coupons: [{ code: 'WELCOME10', percentBps: 1000, currency: 'USD', startsOn: 20260101, endsOn: 20261231 }] } }))
  await page.route('**/offers', route => route.fulfill({ json: { offers: [] } }))
  await page.route('**/sales', route => route.fulfill({ json: { sales: [{
    id: 'ab'.repeat(16), created: 1794000000, status: 'Paid', network: 'testnet4',
    lines: [{ title: 'Hand-thrown stoneware mug', listingHash: 'c'.repeat(64), quantity: 2, kind: 'physical', priceSats: 25000 }],
    itemsSats: 50000, shippingSats: 3000, totalSats: 53000, receivedSats: 53000, confirmations: 1,
    shipTo: 'Test Buyer\n1 Test Street\nTest City, 00000', txids: ['d'.repeat(64)]
  }] } }))
}

/** Zero horizontal overflow and a fluid content shell (no skinny centered box). */
async function assertWide(page: Page, label: string, minFill = 0.9) {
  const metrics = await page.evaluate(() => {
    const content = document.querySelector('.ob-content') as HTMLElement | null
    const inner = document.querySelector('.ob-content-inner') as HTMLElement | null
    if (!content || !inner) return null
    const contentStyle = getComputedStyle(content)
    const innerStyle = getComputedStyle(inner)
    return {
      contentWidth: content.clientWidth,
      contentScroll: content.scrollWidth,
      pageScroll: document.documentElement.scrollWidth,
      view: window.innerWidth,
      innerWidth: inner.getBoundingClientRect().width,
      innerMax: innerStyle.maxWidth,
      padLeft: parseFloat(contentStyle.paddingLeft || '0') + parseFloat(innerStyle.paddingLeft || '0'),
      padRight: parseFloat(contentStyle.paddingRight || '0') + parseFloat(innerStyle.paddingRight || '0'),
    }
  })
  expect(metrics, `${label}: content shell missing`).not.toBeNull()
  expect(metrics!.contentScroll, `${label}: content overflow`).toBeLessThanOrEqual(metrics!.contentWidth + 1)
  expect(metrics!.pageScroll, `${label}: page overflow`).toBeLessThanOrEqual(metrics!.view + 1)
  const usable = metrics!.contentWidth
  const fill = metrics!.innerWidth / usable
  expect(fill, `${label}: content fill ${fill.toFixed(3)} (inner ${metrics!.innerWidth} / content ${usable}, max ${metrics!.innerMax})`).toBeGreaterThanOrEqual(minFill)
}

async function gridColumns(page: Page, selector: string) {
  return page.locator(selector).evaluate(el => getComputedStyle(el).gridTemplateColumns.split(' ').filter(Boolean).length)
}

for (const [width, height] of [[2560, 1410], [1440, 900]] as const) {
  test(`marketplace views fill ${width}×${height} without narrow columns`, async ({ page }) => {
    await sellerFixture(page)
    await page.setViewportSize({ width, height })
    await page.goto('/')
    await expect(page.getByRole('heading', { name: /^All products/ })).toBeVisible()
    await page.getByLabel('Appearance', { exact: true }).selectOption('dark')

    await assertWide(page, `Products ${width}`)
    const productCols = await gridColumns(page, '.ob-product-grid')
    expect(productCols, `Products columns at ${width}`).toBeGreaterThanOrEqual(width >= 2560 ? 6 : 4)

    await page.getByRole('navigation', { name: 'Shopping categories', exact: true }).getByRole('button', { name: 'Books', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Books' })).toBeVisible()
    await assertWide(page, `Category ${width}`)
    expect(await gridColumns(page, '.ob-product-grid')).toBeGreaterThanOrEqual(width >= 2560 ? 6 : 4)

    await page.getByLabel('Search stores and listings', { exact: true }).fill('Paperback')
    await expect(page.getByRole('button', { name: 'View Paperback novel', exact: true })).toBeVisible()
    await assertWide(page, `Search ${width}`)
    expect(await gridColumns(page, '.ob-product-grid')).toBeGreaterThanOrEqual(width >= 2560 ? 6 : 4)

    await page.getByRole('button', { name: 'View Paperback novel', exact: true }).click()
    await expect(page.getByRole('heading', { name: 'Paperback novel', exact: true })).toBeVisible()
    await assertWide(page, `Listing detail ${width}`)

    await navigation(page, 'Classifieds')
    await assertWide(page, `Classifieds ${width}`)

    await navigation(page, 'Stores')
    await expect(page.getByRole('heading', { name: /^Stores/ })).toBeVisible()
    await assertWide(page, `Stores ${width}`)
    expect(await gridColumns(page, '.ob-directory-grid')).toBeGreaterThanOrEqual(width >= 2560 ? 5 : 3)

    await navigation(page, 'Saved goods')
    await assertWide(page, `Saved goods ${width}`)

    await navigation(page, 'Products')
    await page.getByLabel('Search stores and listings', { exact: true }).fill('Paperback novel')
    await page.getByRole('button', { name: 'View Paperback novel', exact: true }).click()
    await page.getByRole('button', { name: 'Add to bag', exact: true }).click()
    await navigation(page, 'Your bag')
    await expect(page.locator('.ob-bag-layout')).toBeVisible()
    await assertWide(page, `Bag ${width}`)
    const bagCols = await page.locator('.ob-bag-layout').evaluate(el => getComputedStyle(el).gridTemplateColumns.split(' ').length)
    expect(bagCols).toBeGreaterThanOrEqual(2)

    await page.getByRole('button', { name: 'Continue to checkout', exact: true }).click()
    await expect(page.locator('.ob-checkout-grid')).toBeVisible()
    await assertWide(page, `Checkout ${width}`)

    await navigation(page, 'Your orders')
    await assertWide(page, `Orders ${width}`)

    await navigation(page, 'Wallet')
    await expect(page.getByRole('heading', { name: 'Your wallet', exact: true })).toBeVisible()
    await assertWide(page, `Wallet ${width}`)

    await navigation(page, 'Storefront', 'Your store')
    await expect(page.getByRole('heading', { name: 'Brook and Pine', exact: true, level: 1 })).toBeVisible()
    await assertWide(page, `Storefront ${width}`)
    await expect(page.locator('.ob-storefront-body')).toBeVisible()
    const storefrontCols = await page.locator('.ob-storefront-body').evaluate(el => getComputedStyle(el).gridTemplateColumns.split(' ').length)
    expect(storefrontCols).toBeGreaterThanOrEqual(2)

    await navigation(page, 'Listings', 'Your store')
    await assertWide(page, `Listings ${width}`)

    await navigation(page, 'Coupons', 'Your store')
    await expect(page.locator('.ob-coupon-list')).toBeVisible()
    await assertWide(page, `Coupons ${width}`)

    await navigation(page, 'Sales', 'Your store')
    await assertWide(page, `Sales ${width}`)

    await setting(page, 'Content filters')
    await assertWide(page, `Settings ${width}`)
  })
}

test('2560 dark mode key views screenshot audit', async ({ page }) => {
  mkdirSync(SHOTS, { recursive: true })
  await sellerFixture(page)
  await page.setViewportSize({ width: 2560, height: 1410 })
  await page.goto('/')
  await expect(page.getByRole('heading', { name: /^All products/ })).toBeVisible()
  await page.getByLabel('Appearance', { exact: true }).selectOption('dark')

  const shot = async (name: string) => {
    await assertWide(page, name)
    await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' })
  }

  await shot('01-products')
  await page.getByLabel('Search stores and listings', { exact: true }).fill('Paperback')
  await expect(page.getByRole('button', { name: 'View Paperback novel', exact: true })).toBeVisible()
  await shot('02-search-results')

  await navigation(page, 'Classifieds')
  await shot('03-classifieds')

  await navigation(page, 'Stores')
  await expect(page.locator('.ob-directory-card').first()).toBeVisible()
  await shot('04-stores')

  await navigation(page, 'Saved goods')
  await shot('05-saved-goods')

  await navigation(page, 'Products')
  await page.getByLabel('Search stores and listings', { exact: true }).fill('Paperback novel')
  await page.getByRole('button', { name: 'View Paperback novel', exact: true }).click()
  await page.getByRole('button', { name: 'Add to bag', exact: true }).click()
  await navigation(page, 'Your bag')
  await shot('06-your-bag')

  await navigation(page, 'Storefront', 'Your store')
  await shot('07-storefront')

  await navigation(page, 'Listings', 'Your store')
  await shot('08-listings')

  await navigation(page, 'Coupons', 'Your store')
  await shot('09-coupons')

  await navigation(page, 'Sales', 'Your store')
  await shot('10-sales')

  await navigation(page, 'Wallet')
  await shot('11-wallet')

  await setting(page, 'Content filters')
  await shot('12-settings')
})
