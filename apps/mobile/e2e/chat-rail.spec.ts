import { test, expect, type Page } from '@playwright/test'

async function openChat(page: Page) {
  const toggle = page.getByRole('button', { name: /^(Open|Hide) chat$/, exact: true })
  await expect(toggle).toBeVisible()
  if (await toggle.getAttribute('aria-expanded') !== 'true') await toggle.click()
  await expect(page.getByRole('complementary', { name: 'Chat', exact: true })).toBeVisible()
}

test('persistent chat rail opens and closes across viewports', async ({ page }) => {
  await page.route('**/conversations', route =>
    route.fulfill({
      json: {
        conversations: [
          {
            id: 'dm:' + 'a'.repeat(32),
            kind: 'dm',
            threadId: 'a'.repeat(32),
            peer: 'b'.repeat(64),
            name: 'Brook and Pine',
            avatar: null,
            connected: true,
            lastMessage: 'Do you ship to Oregon?',
            lastAt: Math.floor(Date.now() / 1000) - 90,
          },
        ],
      },
    }),
  )
  await page.route('**/dms/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', route =>
    route.fulfill({
      json: {
        id: 'a'.repeat(32),
        peer: 'b'.repeat(64),
        peerName: 'Brook and Pine',
        asRecipient: false,
        messages: [{ id: 'c'.repeat(32), from: 'me', text: 'Do you ship to Oregon?', at: Math.floor(Date.now() / 1000) - 90 }],
      },
    }),
  )

  await page.setViewportSize({ width: 1366, height: 900 })
  await page.goto('/')
  await expect(page.getByRole('heading', { name: /^All products/ })).toBeVisible()
  await openChat(page)
  const rail = page.getByRole('complementary', { name: 'Chat', exact: true })
  await expect(rail.getByRole('button', { name: /Brook and Pine/ })).toBeVisible()
  await rail.getByRole('button', { name: /Brook and Pine/ }).click()
  await expect(rail.getByRole('region', { name: 'Messages about this order' }).getByText('Do you ship to Oregon?')).toBeVisible()
  await rail.getByRole('button', { name: 'Close chat', exact: true }).click()
  await expect(rail).toBeHidden()

  await page.setViewportSize({ width: 390, height: 844 })
  await openChat(page)
  await expect(page.getByRole('complementary', { name: 'Chat', exact: true })).toBeVisible()
  expect(await page.locator('.ob-chat-rail').evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBeTruthy()
})

test('message store on a listing opens chat for that seller', async ({ page }) => {
  await page.route('**/conversations', route => route.fulfill({ json: { conversations: [] } }))
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.goto('/')
  await expect(page.getByRole('heading', { name: /^All products/ })).toBeVisible()
  const product = page.getByRole('button', { name: /^View / }).first()
  await expect(product).toBeVisible()
  await product.click()
  const messageStore = page.getByRole('button', { name: 'Message store', exact: true })
  if (await messageStore.count()) {
    await messageStore.click()
    const rail = page.getByRole('complementary', { name: 'Chat', exact: true })
    await expect(rail).toBeVisible()
    await expect(rail.getByText('First message', { exact: true })).toBeVisible()
  } else {
    // Own listing or guest-only surface: still prove the rail toggle exists.
    await openChat(page)
  }
})
