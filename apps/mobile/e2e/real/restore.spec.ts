import { mkdir } from 'node:fs/promises'
import { join } from 'node:path'
import type { Page } from '@playwright/test'
import { test, expect, PASSPHRASE, type TestNode } from './harness.ts'

// Restoring a node wallet from its recovery phrase, on fresh throwaway
// testnet4 nodes and the simulated chain. Set OB_RESTORE_SHOTS to a folder to
// keep screenshots; none of them may show a phrase.

const SHOTS = process.env.OB_RESTORE_SHOTS

async function shot(page: Page, words: string[], name: string) {
  const text = await page.locator('body').innerText()
  for (let i = 0; i + 1 < words.length; i++) expect(text).not.toContain(`${words[i]} ${words[i + 1]}`)
  for (const input of await page.locator('input[name="ob-recovery-phrase"]').all())
    await expect(input).toHaveAttribute('type', 'password')
  if (!SHOTS) return
  await mkdir(SHOTS, { recursive: true })
  await page.screenshot({ path: join(SHOTS, `${name}.png`), fullPage: false })
}

/** A wallet with coins and a store with a listing, to restore elsewhere. */
async function original(spawn: (name: string) => Promise<TestNode>, chain: { fund(a: string, s: number): string }) {
  const node = await spawn('original')
  const words = await node.setupWallet()
  await node.openStore('Brook and Pine')
  await node.addListing({ title: 'Stoneware mug', images: [await node.uploadImage()] })
  chain.fund(await node.receiveAddress(), 150000)
  await expect.poll(async () => (await node.balance()).confirmedSats, { timeout: 20000 }).toBe(150000)
  const store = (await node.api('GET', '/store/profile')).storeKey as string
  expect(store).toBeTruthy()
  const wallet = await node.api('GET', '/wallet')
  return { node, words, store, wallet }
}

async function optional(node: TestNode, path: string, key: string): Promise<string | null> {
  try {
    return ((await node.api('GET', path)) as Record<string, string>)[key] ?? null
  } catch {
    return null
  }
}

async function restoreFromSetup(page: Page, fresh: TestNode, words: string[], prefix: string) {
  await page.goto(fresh.ui)
  await expect(page.getByText('Step 1 of 2')).toBeVisible()
  await page.getByRole('button', { name: 'Restore from a recovery phrase' }).click()
  await expect(page.getByRole('heading', { name: 'Restore from a recovery phrase' })).toBeVisible()
  await expect(page.getByText('Listings, store name, and profile')).toBeVisible()
  const field = page.getByLabel('Recovery phrase')
  await expect(field).toHaveAttribute('type', 'password')

  const typo = [...words]
  typo[4] = 'zzzz'
  await field.fill(typo.join(' '))
  await page.getByRole('button', { name: 'Restore wallet' }).click()
  await expect(page.getByRole('alert')).toHaveText('Word 5 is not in the recovery word list. Check its spelling.')
  await field.fill(words.slice(0, 11).join(' '))
  await page.getByRole('button', { name: 'Restore wallet' }).click()
  await expect(page.getByRole('alert')).toContainText('This has 11.')
  await shot(page, words, `${prefix}-02-invalid-phrase`)

  await field.fill(words.map((w, i) => (i === 0 ? w.toUpperCase() : w)).join('  '))
  await expect(page.getByText('12 words')).toBeVisible()
  await shot(page, words, `${prefix}-01-restore-form`)
  await page.getByRole('button', { name: 'Restore wallet' }).click()
  await expect(page.getByRole('heading', { name: 'Restart to finish restoring' })).toBeVisible()
  await page.getByRole('button', { name: 'I restarted it' }).click()
  await expect(page.getByRole('alert')).toHaveText('The node has not restarted yet.')
  await shot(page, words, `${prefix}-03-restart-to-finish`)

  const restarting = page.getByRole('dialog', { name: 'Restoring your wallet' })
  await fresh.restart(async () => {
    await expect(restarting).toBeVisible()
    await expect(restarting).toContainText('This page will open the restored wallet automatically when your node is ready.')
    await shot(page, words, `${prefix}-03b-restarting`)
  })
  await expect(page.getByRole('heading', { name: 'Protect your restored wallet' })).toBeVisible()
  await expect(restarting).toHaveCount(0)
  await shot(page, words, `${prefix}-04-protect-restored-wallet`)
  await page.getByLabel('Wallet passphrase', { exact: true }).fill(PASSPHRASE)
  await page.getByLabel('Repeat passphrase', { exact: true }).fill(PASSPHRASE)
  await page.getByRole('button', { name: 'Set passphrase' }).click()
  await expect(page.getByRole('heading', { name: 'How will you use OpenBazaar?' })).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Write down your backup phrase' })).toHaveCount(0)
}

test('a fresh install restores the wallet and store from the recovery phrase', async ({ page, spawn, chain }) => {
  const before = await original(spawn, chain)
  const xmr = await optional(before.node, '/xmr/wallet', 'primaryAddress')
  const zec = await optional(before.node, '/zec/wallet', 'receiveAddress')
  const fresh = await spawn('fresh')
  expect((await fresh.api('GET', '/wallet/restore')).confirmReplace).toBe(false)

  await restoreFromSetup(page, fresh, before.words, 'desktop')
  const lock = await fresh.lockState()
  expect(lock.state).toBe('unlocked')
  expect((lock as unknown as { backupConfirmed: boolean }).backupConfirmed).toBe(true)
  const phrase = await fresh.api('POST', '/wallet/phrase', { passphrase: PASSPHRASE })
  expect(phrase.phrase === before.words.join(' ')).toBe(true)

  // Wallet: the same coins and addresses. Store: the same key, nothing else.
  await expect.poll(async () => (await fresh.balance()).confirmedSats, { timeout: 30000 }).toBe(150000)
  const wallet = await fresh.api('GET', '/wallet')
  expect(wallet.silentPaymentCode ?? null).toBe(before.wallet.silentPaymentCode ?? null)
  expect((await fresh.api('GET', '/store/profile')).storeKey).toBe(before.store)
  // Monero and Zcash keys come from the same phrase.
  expect(xmr && zec).toBeTruthy()
  expect(await optional(fresh, '/xmr/wallet', 'primaryAddress')).toBe(xmr)
  expect(await optional(fresh, '/zec/wallet', 'receiveAddress')).toBe(zec)
  expect(await fresh.api('GET', '/store/listings').then(l => (Array.isArray(l) ? l : l.listings ?? []).length)).toBe(0)

  await page.getByRole('button', { name: /^Shop/ }).click()
  await page.getByRole('button', { name: 'Skip' }).click()
  await page.getByRole('navigation', { name: 'Orders and wallet' }).getByRole('button', { name: 'Wallet' }).click()
  const balance = page.getByRole('region', { name: 'Wallet balance' })
  await balance.getByRole('button', { name: 'Refresh wallet' }).click()
  await expect(balance.getByRole('article').filter({ hasText: 'spendable balance' })).toContainText('150,000', { timeout: 20000 })
  await shot(page, before.words, 'desktop-05-restored-wallet')
})

test('replacing a wallet in use asks for the passphrase and a confirmation, and can be cancelled', async ({ page, spawn, chain, buyer }) => {
  const before = await original(spawn, chain)
  await page.goto(buyer.ui)
  await page.getByRole('navigation', { name: 'Orders and wallet' }).getByRole('button', { name: 'Wallet' }).click()
  await page.getByRole('button', { name: 'Wallet settings' }).click()
  const dialog = page.getByRole('dialog', { name: 'Wallet settings' })
  await dialog.getByText('Restore a different wallet').click()
  await expect(dialog.getByText('This replaces the wallet your node uses now.')).toBeVisible()
  await dialog.getByLabel('Recovery phrase').fill(before.words.join(' '))
  const restore = dialog.getByRole('button', { name: 'Restore wallet' })
  await expect(restore).toBeDisabled()
  await dialog.getByLabel('Current wallet passphrase').fill(PASSPHRASE)
  await expect(restore).toBeDisabled()
  await dialog.getByRole('checkbox', { name: /Replace the current wallet/ }).check()
  await shot(page, before.words, 'desktop-06-replace-wallet')
  await restore.click()
  await expect(dialog.getByRole('heading', { name: 'Restart to finish restoring' })).toBeVisible()
  await dialog.getByRole('button', { name: 'Cancel restore' }).click()
  await expect(dialog.getByRole('heading', { name: 'Restore from a recovery phrase' })).toBeVisible()
  expect((await buyer.api('GET', '/wallet/restore')).pending).toBe(false)

  await dialog.getByLabel('Recovery phrase').fill(before.words.join(' '))
  await dialog.getByLabel('Current wallet passphrase').fill(PASSPHRASE)
  await dialog.getByRole('checkbox', { name: /Replace the current wallet/ }).check()
  await restore.click()
  await expect(dialog.getByRole('heading', { name: 'Restart to finish restoring' })).toBeVisible()
  await dialog.getByRole('button', { name: 'Done' }).click()
  let automaticReloads = 0
  page.on('load', () => { automaticReloads++ })
  await buyer.restart(async () => {
    const restarting = page.getByRole('dialog', { name: 'Restoring your wallet' })
    await expect(restarting).toBeVisible()
    await expect(page.getByText('The shop cannot be reached because your node is offline.')).toHaveCount(0)
    await expect(page.getByRole('dialog', { name: 'Wallet settings' })).toHaveCount(0)
  })
  expect((await buyer.lockState()).state).toBe('locked')
  await buyer.unlock()
  expect((await buyer.api('POST', '/wallet/phrase', { passphrase: PASSPHRASE })).phrase === before.words.join(' ')).toBe(true)
  expect((await buyer.api('GET', '/store/profile')).storeKey).toBe(before.store)
  await expect.poll(async () => (await buyer.balance()).confirmedSats, { timeout: 30000 }).toBe(150000)
  await expect.poll(() => automaticReloads).toBe(1)
  await expect(page.getByRole('region', { name: 'Wallet balance' })).toContainText('150,000')
  await expect(page.getByText('The shop cannot be reached because your node is offline.')).toHaveCount(0)
  await expect(page.getByRole('dialog', { name: 'Restoring your wallet' })).toHaveCount(0)
})

test('the restore flow fits a phone screen', async ({ page, spawn, chain }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const before = await original(spawn, chain)
  const fresh = await spawn('fresh')
  await restoreFromSetup(page, fresh, before.words, 'mobile')
  await page.getByRole('button', { name: /^Shop/ }).click()
  await page.getByRole('button', { name: 'Skip' }).click()
  await expect.poll(async () => (await fresh.balance()).confirmedSats, { timeout: 30000 }).toBe(150000)
})
