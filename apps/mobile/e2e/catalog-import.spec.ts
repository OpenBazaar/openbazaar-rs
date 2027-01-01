import { test, expect, type Page } from '@playwright/test'
import fs from 'node:fs'
import path from 'node:path'

const SHOT_DIR = process.env.OB_IMPORT_SHOT_DIR || ''

test.afterEach(async ({ page }) => {
  await page.unrouteAll({ behavior: 'ignoreErrors' })
})

async function mockSellerStore(page: Page) {
  let session: any = null
  let exported = false

  await page.route('**/store/profile', route =>
    route.fulfill({
      json: {
        role: 'seller',
        storeKey: 'a'.repeat(64),
        name: 'Kicks & Slabs',
        region: 'United States',
        tagline: 'Graded cards and deadstock sneakers',
        about: 'Curated collectibles.',
        avatar: null,
        banner: null,
        shippingPolicy: 'Ships in 2 days.',
        returnsPolicy: '30-day returns.',
        processingTime: '2 days',
        shipsTo: ['US', 'CA'],
        contentRating: 'general',
        acceptsXmr: false,
        acceptsLightning: false,
        acceptsBtc: true,
        bitcoinAvailable: true,
        xmrAvailable: false,
        escrowAvailable: false,
        published: true,
        setUp: true,
        away: false,
        unpublishedChanges: false,
        listingCount: 1,
        network: 'testnet4'
      }
    })
  )

  await page.route('**/store/listings', route =>
    route.fulfill({
      json: {
        listings: []
      }
    })
  )

  await page.route('**/store/drafts', route =>
    route.fulfill({ json: { drafts: [] } })
  )

  await page.route('**/store/import/session', route => {
    if (route.request().method() === 'DELETE') {
      session = null
      return route.fulfill({ json: { cleared: true } })
    }
    return route.fulfill({ json: { session } })
  })

  await page.route('**/store/import/csv', async route => {
    session = {
      sessionId: 'sess-mock-1',
      source: 'csv:shopify-export.csv',
      sourceKind: 'shopify-csv',
      allowedHosts: ['cdn.shopify.com'],
      consentConfirmed: false,
      defaults: {
        shipFrom: 'United States',
        currency: 'USD',
        shipping: 500,
        returnsKind: 'days',
        returnsDays: 30,
        returnsSellerPays: false,
        category: 'Toys and hobbies',
        taxonomy: 12
      },
      hasRemoteImages: true,
      progress: { total: 3, published: 0, drafts: 0, failed: 0, pending: 3, ready: 1, withErrors: 1 },
      capacity: { listingsUsed: 2, listingsMax: 500, draftsUsed: 0, draftsMax: 100 },
      items: [
        {
          handle: 'vintage-hoodie',
          title: 'Heavyweight Washed Hoodie',
          description: 'Super soft fleece.',
          category: 'Apparel',
          taxonomy: 3,
          kind: 'physical',
          condition: 'new',
          vendor: 'StreetCo',
          specifics: { brand: 'StreetCo' },
          price: 6500,
          compareAt: 8000,
          stock: 14,
          weightG: 650,
          axes: [{ name: 'Size', values: ['M', 'L'] }],
          variants: [
            { options: ['M'], sku: 'HD-M', price: 6500, compareAt: 8000, stock: 8, weightG: 650, imageUrl: 'https://cdn.shopify.com/h.jpg', requiresShipping: true, existingVariantId: '0102030405060708' },
            { options: ['L'], sku: 'HD-L', price: 6500, compareAt: 8000, stock: 6, weightG: 680, imageUrl: 'https://cdn.shopify.com/h.jpg', requiresShipping: true, existingVariantId: '0807060504030201' }
          ],
          imageUrls: ['https://cdn.shopify.com/h.jpg'],
          uploadedHashes: [],
          giftCard: false,
          stockUnknown: false,
          stockConfirmed: true,
          digitalNeedsConfirmation: false,
          digitalConfirmed: true,
          errors: [],
          warnings: [],
          dropped: ['Barcodes', 'Product tags', 'Tax settings'],
          diffKind: 'updated',
          diffChanges: ['Price 60.00 USD -> 65.00 USD', 'Stock 10 -> 14'],
          existingListingId: '11'.repeat(16),
          selected: true,
          status: 'pending',
          publishedListingId: null,
          draftId: null,
          lastError: null,
          canPublish: true
        },
        {
          handle: 'charizard-psa10',
          title: 'Charizard Holo PSA 10',
          description: 'Gem Mint slab.',
          category: 'Trading Cards',
          taxonomy: 12,
          kind: 'physical',
          condition: 'like-new',
          vendor: 'Wizards',
          specifics: { brand: 'Wizards' },
          price: 45000,
          compareAt: 50000,
          stock: 0,
          weightG: 120,
          axes: [],
          variants: [],
          imageUrls: ['https://cdn.shopify.com/zard.jpg'],
          uploadedHashes: [],
          giftCard: false,
          stockUnknown: true,
          stockConfirmed: false,
          digitalNeedsConfirmation: false,
          digitalConfirmed: true,
          errors: [],
          warnings: ['Stock is not in this feed. Confirm stock quantities before publishing.'],
          dropped: ['Metafields'],
          diffKind: 'new',
          diffChanges: [],
          existingListingId: null,
          selected: true,
          status: 'pending',
          publishedListingId: null,
          draftId: null,
          lastError: null,
          canPublish: false
        },
        {
          handle: 'no-photo-card',
          title: 'Unphotographed Card',
          description: 'Needs a photo.',
          category: 'Trading Cards',
          taxonomy: 12,
          kind: 'physical',
          condition: 'good',
          vendor: '',
          specifics: {},
          price: 2500,
          compareAt: null,
          stock: 1,
          weightG: 50,
          axes: [],
          variants: [],
          imageUrls: [],
          uploadedHashes: [],
          giftCard: false,
          stockUnknown: false,
          stockConfirmed: true,
          digitalNeedsConfirmation: false,
          digitalConfirmed: true,
          errors: ['Add at least one image before publishing.'],
          warnings: [],
          dropped: [],
          diffKind: 'new',
          diffChanges: [],
          existingListingId: null,
          selected: false,
          status: 'pending',
          publishedListingId: null,
          draftId: null,
          lastError: null,
          canPublish: false
        }
      ]
    }
    return route.fulfill({ json: session })
  })

  await page.route('**/store/import/confirm-item', async route => {
    const body = route.request().postDataJSON()
    const item = session.items.find((i: any) => i.handle === body.handle)
    if (body.stock !== undefined) item.stock = body.stock
    if (body.stockConfirmed !== undefined) item.stockConfirmed = body.stockConfirmed
    if (body.selected !== undefined) item.selected = body.selected
    item.canPublish = item.errors.length === 0 && (!item.stockUnknown || item.stockConfirmed)
    return route.fulfill({ json: { item } })
  })

  await page.route('**/store/import/publish-one', async route => {
    const body = route.request().postDataJSON()
    const item = session.items.find((i: any) => i.handle === body.handle)
    item.status = 'published'
    item.publishedListingId = '22'.repeat(16)
    session.progress.published += 1
    session.progress.pending -= 1
    session.progress.ready = Math.max(0, session.progress.ready - 1)
    return route.fulfill({
      json: {
        item,
        listing: { listingId: item.publishedListingId, title: item.title },
        progress: session.progress
      }
    })
  })

  await page.route('**/store/export/csv', route => {
    exported = true
    return route.fulfill({
      status: 200,
      contentType: 'text/csv; charset=utf-8',
      body: 'Listing ID,Title,Price\r\n1111,Heavyweight Washed Hoodie,65.00\r\n'
    })
  })

  return { wasExported: () => exported }
}

test('catalog import flow renders cleanly on desktop and mobile', async ({ page }) => {
  await mockSellerStore(page)
  await page.goto('/')
  await page.getByRole('navigation', { name: 'Your store' }).getByRole('button', { name: 'Listings' }).click()

  await expect(page.getByRole('button', { name: 'Import' })).toBeVisible()
  await page.getByRole('button', { name: 'Import' }).click()

  await expect(page.getByRole('heading', { name: 'Import catalog' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Shopify CSV' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Shopify store URL' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Generic CSV (eBay / TCGplayer)' })).toBeVisible()

  if (SHOT_DIR) {
    fs.mkdirSync(SHOT_DIR, { recursive: true })
    await page.screenshot({ path: path.join(SHOT_DIR, 'catalog-import-setup-desktop.png'), fullPage: true })
  }

  // Upload fixture Shopify CSV and preview
  await page.locator('input[aria-label="Shopify products CSV"]').setInputFiles({
    name: 'shopify-export.csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('Handle,Title,Variant Price\nvintage-hoodie,Heavyweight Washed Hoodie,65.00\n')
  })
  await page.getByRole('button', { name: 'Preview import' }).click()

  await expect(page.getByText('3 products')).toBeVisible()
  await expect(page.getByText('Heavyweight Washed Hoodie')).toBeVisible()
  await expect(page.getByText('Diff: Price 60.00 USD -> 65.00 USD · Stock 10 -> 14')).toBeVisible()
  await expect(page.getByText('Not imported: Barcodes, Product tags, Tax settings')).toBeVisible()
  await expect(page.getByText('Add at least one image before publishing.')).toBeVisible()

  // Confirm unknown stock on Charizard
  await page.getByLabel('Confirm stock', { exact: true }).fill('1')
  await page.getByRole('button', { name: 'Confirm stock' }).click()
  await expect(page.getByRole('button', { name: 'Publish selected (2)' })).toBeVisible()

  if (SHOT_DIR) {
    await page.screenshot({ path: path.join(SHOT_DIR, 'catalog-import-preview-desktop.png'), fullPage: true })

  }

  // Privacy consent required before publishing remote images
  await page.getByRole('button', { name: 'Publish selected (2)' }).click()
  await expect(page.getByText('Confirm the privacy notice before fetching images')).toBeVisible()

  // Accept privacy notice and publish selected
  await page.locator('.ob-import-consent input[type="checkbox"]').check()
  await page.getByRole('button', { name: 'Publish selected (2)' }).click()
  await expect(page.getByText('Published 2 imported listings')).toBeVisible()
})

test('catalog import preview renders cleanly on mobile viewport', async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 390, height: 844 } })
  const page = await context.newPage()
  await mockSellerStore(page)
  await page.goto('/')
  const opener = page.getByRole('button', { name: 'Open navigation', exact: true })
  if (await opener.isVisible()) await opener.click()
  await page.getByRole('complementary', { name: 'Main navigation', exact: true }).getByRole('button', { name: 'Listings', exact: true }).click()
  await page.getByRole('button', { name: 'Import' }).click()
  await page.locator('input[aria-label="Shopify products CSV"]').setInputFiles({
    name: 'shopify-export.csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('Handle,Title,Variant Price\nvintage-hoodie,Heavyweight Washed Hoodie,65.00\n')
  })
  await page.getByRole('button', { name: 'Preview import' }).click()
  await expect(page.getByText('Heavyweight Washed Hoodie')).toBeVisible()
  if (SHOT_DIR) {
    fs.mkdirSync(SHOT_DIR, { recursive: true })
    await page.screenshot({ path: path.join(SHOT_DIR, 'catalog-import-preview-mobile.png'), fullPage: true })
  }
  await context.close()
})

