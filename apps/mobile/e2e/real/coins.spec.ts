import { test, expect, type Page } from './harness.ts'

function settingsToggle(page: Page) {
  return page.getByRole('complementary', { name: 'Main navigation', exact: true }).getByRole('button', { name: 'Settings', exact: true })
}

async function openCoins(page: Page) {
  const settings = page.getByRole('navigation', { name: 'Settings', exact: true })
  if (!(await settings.isVisible())) await settingsToggle(page).click()
  await settings.getByRole('button', { name: 'Coins', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Coins', exact: true })).toBeVisible()
}

test('coin settings persist, hide Bitcoin, and refuse turning the last coin off', async ({ page, buyer }) => {
  await page.goto(buyer.ui)
  await openCoins(page)
  await expect(page.getByRole('switch', { name: 'Bitcoin', exact: true })).toBeChecked()
  await expect(page.getByRole('switch', { name: 'Monero', exact: true })).toBeChecked()

  await page.getByRole('switch', { name: 'Bitcoin', exact: true }).uncheck()
  await expect(page.getByRole('switch', { name: 'Bitcoin', exact: true })).not.toBeChecked()
  await expect(page.getByRole('switch', { name: 'Lightning', exact: true })).not.toBeChecked()
  await expect(page.getByText('Restart the node to apply the network change.')).toBeVisible()

  const saved = await buyer.api<{ bitcoin: boolean; lightning: boolean; monero: boolean; restartRequired: boolean }>('GET', '/coins')
  expect(saved.bitcoin).toBe(false)
  expect(saved.lightning).toBe(false)
  expect(saved.monero).toBe(true)
  expect(saved.restartRequired).toBe(true)

  await page.getByRole('button', { name: 'Wallet', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Your wallet', exact: true })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Fund your wallet', exact: true })).toHaveCount(0)
  await expect(page.getByText('Bitcoin · Testnet4')).toHaveCount(0)

  await settingsToggle(page).click()
  await expect(page.getByRole('navigation', { name: 'Settings', exact: true }).getByRole('button', { name: 'Lightning', exact: true })).toHaveCount(0)

  await openCoins(page)
  await page.getByRole('switch', { name: 'Zcash', exact: true }).uncheck()
  await expect(page.getByRole('switch', { name: 'Zcash', exact: true })).not.toBeChecked()
  await expect(page.getByRole('switch', { name: 'Monero', exact: true })).toBeDisabled()
  await expect(page.getByText('Keep at least one of Bitcoin, Monero, or Zcash on.')).toBeVisible()

  await page.reload()
  await openCoins(page)
  await expect(page.getByRole('switch', { name: 'Bitcoin', exact: true })).not.toBeChecked()
  await expect(page.getByRole('switch', { name: 'Monero', exact: true })).toBeChecked()
})
