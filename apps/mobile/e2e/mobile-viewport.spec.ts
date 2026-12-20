import { test, expect, type Page } from '@playwright/test'

async function navigate(page: Page, name: string) {
  const opener = page.getByRole('button', { name: 'Open navigation', exact: true })
  if (await opener.isVisible()) await opener.click()
  await page.getByRole('complementary', { name: 'Main navigation', exact: true }).getByRole('button', { name, exact: true }).click()
}

async function contentFits(page: Page) {
  const layout = await page.locator('.ob-content').evaluate((e) => {
    const inner = e.querySelector('.ob-content-inner')
    const style = inner ? getComputedStyle(inner) : null
    return {
      width: e.clientWidth,
      scroll: e.scrollWidth,
      left: style ? parseFloat(style.paddingLeft) : 0,
      right: style ? parseFloat(style.paddingRight) : 0,
      bottom: style ? parseFloat(style.paddingBottom) : 0,
    }
  })
  expect(layout.scroll).toBeLessThanOrEqual(layout.width + 1)
  expect(layout.left).toBeGreaterThanOrEqual(16)
  expect(layout.right).toBeGreaterThanOrEqual(16)
  expect(layout.bottom).toBeGreaterThanOrEqual(40)

  const pageOverflow = await page.evaluate(() => ({
    docScroll: document.documentElement.scrollWidth,
    docClient: document.documentElement.clientWidth,
  }))
  expect(pageOverflow.docScroll).toBeLessThanOrEqual(pageOverflow.docClient + 1)
}

async function primaryActionsVisible(page: Page, names: string[]) {
  for (const name of names) {
    const control = page.getByRole('button', { name, exact: true }).first()
    if ((await control.count()) === 0) continue
    if (!(await control.isVisible().catch(() => false))) continue
    const box = await control.boundingBox()
    expect(box, `${name} should be on screen`).not.toBeNull()
    if (!box) continue
    expect(box.x + box.width).toBeLessThanOrEqual((await page.viewportSize())!.width + 1)
    expect(box.y).toBeGreaterThanOrEqual(0)
    expect(box.height).toBeGreaterThanOrEqual(32)
  }
}

async function shopFlow(page: Page, width: number, height: number) {
  await page.setViewportSize({ width, height })
  await page.goto('/')
  await expect(page.getByRole('heading', { name: /^All products/ })).toBeVisible()
  await contentFits(page)

  const viewportMeta = await page.locator('meta[name="viewport"]').getAttribute('content')
  expect(viewportMeta ?? '').toContain('viewport-fit=cover')

  const searchFont = await page.getByLabel('Search stores and listings', { exact: true }).evaluate((el) => parseFloat(getComputedStyle(el).fontSize))
  expect(searchFont).toBeGreaterThanOrEqual(16)

  await page.getByLabel('Search stores and listings', { exact: true }).fill('Paperback novel')
  await page.getByRole('button', { name: 'View Paperback novel', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Paperback novel', exact: true })).toBeVisible()
  await contentFits(page)
  await primaryActionsVisible(page, ['Add to bag', 'Buy now', 'Save for later'])

  await page.getByRole('button', { name: 'Add to bag', exact: true }).click()
  await navigate(page, 'Your bag')
  await expect(page.getByRole('heading', { name: 'Your bag', exact: true })).toBeVisible()
  await contentFits(page)
  await primaryActionsVisible(page, ['Continue to checkout'])

  await page.getByRole('button', { name: 'Continue to checkout', exact: true }).click()
  await expect(page.getByRole('heading', { name: /Checkout|Ship to|Place order|Order/i }).first()).toBeVisible()
  await contentFits(page)
  await primaryActionsVisible(page, ['Place order'])
}

for (const [label, width, height] of [
  ['iPhone 390×844', 390, 844],
  ['Android 360×800', 360, 800],
] as const) {
  test(`marketplace browsing, detail, cart, and checkout fit ${label}`, async ({ page }) => {
    await shopFlow(page, width, height)
  })
}
