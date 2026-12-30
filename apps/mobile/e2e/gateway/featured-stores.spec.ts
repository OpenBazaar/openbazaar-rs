import { test, expect, type Page } from '@playwright/test'
import { spawn, type ChildProcess } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { createServer, type Server } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { schnorr } from '@noble/curves/secp256k1.js'
import { sha256 } from '@noble/hashes/sha2.js'
import { fakeStore } from '../store-records'

// The real gateway binary, backed by a local node that answers with signed
// fixture records. Nothing here connects to the live directory.
type Store = { key: string; name: string; record: string }
type Entry = { store: string; listings: string[] }

const root = resolve(__dirname, '../../../..')
const binary = resolve(root, process.env.OB_GATEWAY_BIN || 'target/debug/ob-gateway')
const catalog = JSON.parse(readFileSync(resolve(__dirname, '../../src/catalog.json'), 'utf8')) as {
  stores: Store[]
  listings: { storeId: string; record: string }[]
}

const fixture = (name: string): Store => {
  const store = catalog.stores.find(s => s.name === name)
  if (!store) throw new Error('Missing fixture store ' + name)
  return store
}
const entries = (stores: Store[]): Entry[] =>
  stores.map(s => ({
    store: s.record,
    listings: catalog.listings.filter(l => l.storeId === s.key).map(l => l.record)
  }))

function extraStore(name: string, seed: number): Store {
  return { name, ...fakeStore({ name, seed, region: 'Maine', tagline: 'A test store that should stay hidden.' }) }
}

// Move a signed fixture listing to another store and sign it with that store's throwaway key.
function listingFor(store: Store, seed: number): string {
  const original = Buffer.from(catalog.listings[0].record, 'hex')
  const body = Buffer.from(original.subarray(0, original.length - 64))
  Buffer.from(store.key, 'hex').copy(body, 5)
  const tag = sha256(new TextEncoder().encode('ob/listing/v1'))
  const digest = sha256(Uint8Array.from([...tag, ...tag, ...body]))
  const signature = schnorr.sign(digest, new Uint8Array(32).fill(seed))
  return Buffer.concat([body, Buffer.from(signature)]).toString('hex')
}

const marlow = fixture('Marlow Goods')
const hale = fixture('Hale Paper')
const north = fixture('North Kitchen')
const blocked = extraStore('Blocked Store', 21)
const empty = extraStore('Empty Store', 22)
const hiddenId = 'f'.repeat(64)

const media = new Map<string, Buffer>()
const mediaDir = resolve(root, 'crates/protocol/fixtures/media')
for (const file of readdirSync(mediaDir)) {
  if (!file.endsWith('.png')) continue
  const bytes = readFileSync(join(mediaDir, file))
  media.set(createHash('sha256').update(bytes).digest('hex'), bytes)
}

let upstream: Server | undefined
let gateway: ChildProcess | undefined
let dataDir: string | undefined
let base = ''

async function listen(server: Server): Promise<number> {
  await new Promise<void>(r => server.listen(0, '127.0.0.1', r))
  const address = server.address()
  if (!address || typeof address === 'string') throw new Error('No TCP address')
  return address.port
}

async function freePort(): Promise<number> {
  const server = createServer()
  const port = await listen(server)
  await close(server)
  return port
}

function close(server: Server): Promise<void> {
  server.closeAllConnections()
  return new Promise(r => server.close(() => r()))
}

const defaultCatalog = (): Entry[] => [
  ...entries([marlow, hale, north]),
  { store: blocked.record, listings: [listingFor(blocked, 21)] },
  { store: empty.record, listings: [] }
]

async function start(featured: string | undefined, stores: Entry[] = defaultCatalog(), blockedIds = blocked.key) {
  upstream = createServer((req, res) => {
    if (req.url === '/public/catalog') {
      res.writeHead(200, { 'content-type': 'application/json' })
      res.end(JSON.stringify({ stores }))
      return
    }
    const match = req.url?.match(/^\/public\/media\/([a-f0-9]{64})$/)
    const image = match ? media.get(match[1]) : undefined
    if (image) {
      res.writeHead(200, { 'content-type': 'image/png' })
      res.end(image)
      return
    }
    res.writeHead(404)
    res.end()
  })
  const nodePort = await listen(upstream)
  const port = await freePort()
  base = 'http://127.0.0.1:' + port
  dataDir = mkdtempSync(join(tmpdir(), 'ob-featured-'))
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    OB_BLOCK_STORES: blockedIds,
    OB_GATEWAY_MEDIA_DIR: dataDir
  }
  delete env.OB_FEATURED_STORES
  if (featured !== undefined) env.OB_FEATURED_STORES = featured
  let log = ''
  gateway = spawn(binary, [
    '--node-url', 'http://127.0.0.1:' + nodePort,
    '--origin', base,
    '--listen', '127.0.0.1:' + port,
    '--network', 'testnet4'
  ], { env, stdio: ['ignore', 'pipe', 'pipe'] })
  gateway.on('error', error => { log += String(error) })
  gateway.stdout?.on('data', chunk => { log += String(chunk) })
  gateway.stderr?.on('data', chunk => { log += String(chunk) })
  await expect.poll(async () => {
    try {
      const health = await fetch(base + '/health')
      const body = await health.json() as { stores: number }
      return body.stores
    } catch {
      if (gateway?.exitCode !== null && gateway?.exitCode !== undefined) throw new Error(log)
      return -1
    }
  }, { message: 'gateway should load the mocked catalog; build it with cargo build -p ob-gateway', timeout: 15000 }).toBeGreaterThan(0)
}

test.afterEach(async ({ page }) => {
  await page.unrouteAll({ behavior: 'ignoreErrors' })
  if (gateway && gateway.exitCode === null && gateway.signalCode === null && gateway.pid) {
    const child = gateway
    await new Promise<void>(r => {
      child.once('exit', () => r())
      child.kill('SIGTERM')
    })
  }
  gateway = undefined
  if (upstream) await close(upstream)
  upstream = undefined
  if (dataDir) rmSync(dataDir, { recursive: true, force: true })
  dataDir = undefined
})

test.beforeEach(async ({ page }) => {
  // Keep the test offline and independent of the font CDN.
  await page.route(/https?:\/\/(?!127\.0\.0\.1)/, route => route.abort())
})

async function noOverflow(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true)
}

for (const viewport of [
  { name: 'desktop', width: 1366, height: 900 },
  { name: 'mobile', width: 390, height: 844 }
]) {
  test.describe(viewport.name, () => {
    test.use({ viewport: { width: viewport.width, height: viewport.height } })

    test('shows configured featured stores first in operator order', async ({ page }) => {
      await start([north.key, blocked.key, empty.key, hiddenId, marlow.key.toUpperCase(), north.key].join(', '))
      const response = await fetch(base + '/api/stores')
      const body = await response.json() as {
        stores: { storeId: string; featured: boolean; featuredOrder: number | null }[]
      }
      expect(body.stores.map(s => [s.storeId, s.featured, s.featuredOrder])).toEqual([
        [north.key, true, 0],
        [marlow.key, true, 4],
        [hale.key, false, null]
      ])

      for (const path of ['/', '/?view=stores']) {
        await page.goto(base + path)
        const row = page.getByRole('region', { name: 'Featured' })
        await expect(row).toBeVisible()
        await expect(row.locator('h3')).toHaveText(['North Kitchen', 'Marlow Goods'])
        await expect(row.locator('.featured-badge')).toHaveText(['Featured', 'Featured'])
        for (const hidden of ['Blocked Store', 'Empty Store']) {
          await expect(page.getByText(hidden, { exact: true })).toHaveCount(0)
        }
        const rowBox = await row.boundingBox()
        const toolbar = await page.locator('.toolbar').boundingBox()
        expect(rowBox!.y).toBeLessThan(toolbar!.y)
        await noOverflow(page)
      }

      await expect(page.locator('.store-tile h2')).toHaveText(['Hale Paper'])
      await expect(page.locator('a[href="/store/' + north.key + '"]')).toHaveCount(1)
      await page.getByRole('region', { name: 'Featured' }).getByRole('link').first().click()
      await expect(page).toHaveURL(base + '/store/' + north.key)
      await expect(page.getByRole('heading', { name: 'North Kitchen' }).first()).toBeVisible()
    })

    test('shows no featured row when the list is empty', async ({ page }) => {
      await start('')
      for (const path of ['/', '/?view=stores']) {
        await page.goto(base + path)
        await expect(page.getByTestId('featured-stores')).toHaveCount(0)
        await expect(page.locator('.featured-badge')).toHaveCount(0)
        await noOverflow(page)
      }
      await expect(page.locator('.store-tile h2')).toHaveText(['Hale Paper', 'Marlow Goods', 'North Kitchen'])
      const body = await (await fetch(base + '/api/stores')).json() as {
        stores: { featured: boolean; featuredOrder: number | null }[]
      }
      expect(body.stores).toHaveLength(3)
      expect(body.stores.every(s => !s.featured && s.featuredOrder === null)).toBe(true)
    })
  })
}

test('handles missing, unavailable, and all-featured stores', async ({ page }) => {
  await start([blocked.key, empty.key, hiddenId].join(','))
  await page.goto(base + '/?view=stores')
  await expect(page.getByTestId('featured-stores')).toHaveCount(0)
  await expect(page.locator('.store-tile')).toHaveCount(3)
  await expect(page.getByText('No stores match this search.')).toHaveCount(0)
})

test('does not show an empty-search message when every store is featured', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await start([marlow.key, hale.key].join(','), entries([marlow, hale]))
  await page.goto(base + '/?view=stores')
  await expect(page.getByTestId('featured-stores').locator('h3')).toHaveText(['Marlow Goods', 'Hale Paper'])
  await expect(page.locator('.store-tile')).toHaveCount(0)
  await expect(page.getByText('No stores match this search.')).toHaveCount(0)

  await page.goto(base + '/?view=stores&q=' + encodeURIComponent('Hale Paper'))
  await expect(page.getByTestId('featured-stores').locator('h3')).toHaveText(['Hale Paper'])
  await page.goto(base + '/?view=stores&q=zzzz-no-such-store')
  await expect(page.getByTestId('featured-stores')).toHaveCount(0)
  await expect(page.getByText('No stores match this search.')).toBeVisible()
  await noOverflow(page)
})
