import { test, expect } from '@playwright/test'
import { spawn, type ChildProcess } from 'node:child_process'
import { createHash } from 'node:crypto'
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs'
import { createServer, type Server } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'

// Real gateway binary backed by local signed fixture data.
const root = resolve(__dirname, '../../../..')
const binary = resolve(root, process.env.OB_GATEWAY_BIN || 'target/debug/ob-gateway')
const catalog = JSON.parse(readFileSync(resolve(__dirname, '../../src/catalog.json'), 'utf8')) as {
  stores: { key: string; name: string; record: string }[]
  listings: { storeId: string; record: string; title: string }[]
}

const cases = [
  { token: '1'.repeat(64), currency: 'USD', total: 4205, code: 'usd', amount: '42.05' },
  { token: '2'.repeat(64), currency: 'EUR', total: 1999, code: 'eur', amount: '19.99' },
  { token: '3'.repeat(64), currency: 'GBP', total: 3050, code: 'gbp', amount: '30.50' },
  { token: '4'.repeat(64), currency: 'JPY', total: 15000, code: 'jpy', amount: '15000' },
  { token: '5'.repeat(64), currency: null, total: 0, code: '', amount: '' }
]

let upstream: Server
let gateway: ChildProcess
let mediaDir: string
let base = ''

test.beforeAll(async () => {
  const media = new Map<string, Buffer>()
  const dir = resolve(root, 'crates/protocol/fixtures/media')
  for (const file of readdirSync(dir)) {
    if (!file.endsWith('.png')) continue
    const bytes = readFileSync(join(dir, file))
    media.set(createHash('sha256').update(bytes).digest('hex'), bytes)
  }
  upstream = createServer((req, res) => {
    const json = (body: unknown) => {
      res.writeHead(200, { 'content-type': 'application/json' })
      res.end(JSON.stringify(body))
    }
    const path = (req.url || '').split('?')[0]
    if (path === '/public/catalog') {
      json({
        stores: catalog.stores.map(s => ({
          store: s.record,
          listings: catalog.listings.filter(l => l.storeId === s.key).map(l => l.record)
        }))
      })
      return
    }
    const order = cases.find(c => path === '/public/guest-order/' + c.token)
    if (order) {
      json({
        token: order.token, title: 'Paperback novel', storeName: 'Marlow Goods',
        rail: 'btc', railLabel: 'Bitcoin', address: 'tb1qxy2kgdygjrsqtzq2n0yrf2493p83kkfjhx0wlh',
        amountSats: 25000, amountPrimary: '0.00025 BTC', amountCopy: '25000',
        status: 'awaiting_payment', statusLabel: 'Waiting for payment', quantity: 1,
        quote: order.currency ? { currency: order.currency, total: order.total } : null
      })
      return
    }
    const image = path.startsWith('/public/media/') ? media.get(path.slice('/public/media/'.length)) : undefined
    if (image) {
      res.writeHead(200, { 'content-type': 'image/png' })
      res.end(image)
      return
    }
    res.writeHead(404)
    res.end()
  })
  const listen = (server: Server) => new Promise<number>(r => {
    server.listen(0, '127.0.0.1', () => {
      const a = server.address()
      if (!a || typeof a === 'string') throw new Error('No TCP address')
      r(a.port)
    })
  })
  const nodePort = await listen(upstream)
  const probe = createServer()
  const port = await listen(probe)
  await new Promise<void>(r => probe.close(() => r()))
  base = 'http://127.0.0.1:' + port
  mediaDir = mkdtempSync(join(tmpdir(), 'ob-gateway-web-'))
  gateway = spawn(binary, [
    '--node-url', 'http://127.0.0.1:' + nodePort,
    '--origin', base, '--listen', '127.0.0.1:' + port, '--network', 'testnet4'
  ], {
    env: { ...process.env, OB_BLOCK_STORES: '', OB_GATEWAY_MEDIA_DIR: mediaDir },
    stdio: 'ignore'
  })
  await expect.poll(async () => {
    try { return ((await (await fetch(base + '/health')).json()) as { stores: number }).stores }
    catch { return -1 }
  }, { message: 'Build the gateway with cargo build -p ob-gateway', timeout: 15000 }).toBe(catalog.stores.length)
})

test.afterAll(async () => {
  if (gateway && gateway.exitCode === null && gateway.signalCode === null) {
    await new Promise<void>(r => { gateway.once('exit', () => r()); gateway.kill('SIGTERM') })
  }
  if (upstream) {
    upstream.closeAllConnections()
    await new Promise<void>(r => upstream.close(() => r()))
  }
  if (mediaDir) rmSync(mediaDir, { recursive: true, force: true })
})

for (const c of cases) {
  test('MoonPay handoff uses the correct ' + (c.currency || 'BTC') + ' amount', async ({ page }) => {
    await page.goto(base + '/checkout/' + c.token + '?pay=fiat')
    const href = await page.locator('a[href^="https://buy.moonpay.com/"]').first().getAttribute('href')
    const url = new URL(href!)
    expect(url.searchParams.get('currencyCode')).toBe('btc')
    if (c.currency) {
      expect(url.searchParams.get('baseCurrencyCode')).toBe(c.code)
      expect(url.searchParams.get('baseCurrencyAmount')).toBe(c.amount)
      expect(url.searchParams.has('quoteCurrencyAmount')).toBe(false)
    } else {
      expect(url.searchParams.get('quoteCurrencyAmount')).toBe('0.00025')
      expect(url.searchParams.has('baseCurrencyAmount')).toBe(false)
    }
    await page.evaluate(() => document.fonts.ready)
    await expect(page.locator('meta[name="robots"]')).toHaveAttribute('content', 'noindex, nofollow')
  })
}

for (const viewport of [{ name: 'desktop', width: 1366, height: 900 }, { name: 'mobile', width: 390, height: 844 }]) {
  test('serves fonts locally and publishes SEO metadata on ' + viewport.name, async ({ page }) => {
    await page.setViewportSize({ width: viewport.width, height: viewport.height })
    const requests: string[] = []
    const fonts: { url: string; status: number; type: string }[] = []
    page.on('request', r => requests.push(r.url()))
    page.on('response', r => {
      if (r.url().includes('/assets/fonts/')) {
        fonts.push({ url: r.url(), status: r.status(), type: r.headers()['content-type'] || '' })
      }
    })

    const store = catalog.stores[0]
    const detail = await (await fetch(base + '/api/store/' + store.key)).json() as {
      listings: { title: string; slug: string }[]
    }
    const listing = detail.listings[0]
    const storePath = '/store/' + store.key
    const listingPath = storePath + '/listing/' + listing.slug

    for (const path of ['/', '/?view=stores', storePath, listingPath]) {
      const response = await page.goto(base + path)
      const csp = response!.headers()['content-security-policy']
      expect(csp).toContain("font-src 'self'")
      expect(csp).not.toMatch(/googleapis|gstatic/)
      await expect(page.locator('link[rel="canonical"]')).toHaveAttribute('href', base + path)
      await expect(page.locator('meta[property="og:url"]')).toHaveAttribute('content', base + path)
      await expect(page.locator('meta[name="description"]')).toHaveAttribute('content', /.+/)
      const loaded = await page.evaluate(async () => {
        await document.fonts.ready
        const faces = await document.fonts.load('600 16px "Instrument Sans"')
        return faces.length > 0 && faces.every(f => f.status === 'loaded')
      })
      expect(loaded).toBe(true)
    }


        await expect(page).toHaveTitle(listing.title + ' · ' + store.name + ' · OpenBazaar')
    await expect(page.locator('meta[property="og:type"]')).toHaveAttribute('content', 'product')
    const product = JSON.parse((await page.locator('script[type="application/ld+json"]').textContent())!)
    expect(product['@type']).toBe('Product')
    expect(product.name).toBe(listing.title)
    expect(product.offers['@type']).toBe('Offer')

    const robots = await (await fetch(base + '/robots.txt')).text()
    expect(robots).toContain('Sitemap: ' + base + '/sitemap.xml')
    const sitemapResponse = await fetch(base + '/sitemap.xml')
    expect(sitemapResponse.status).toBe(200)
    const sitemap = await sitemapResponse.text()
    const parsed = await page.evaluate(xml => {
      const doc = new DOMParser().parseFromString(xml, 'application/xml')
      return {
        errors: doc.querySelectorAll('parsererror').length,
        urls: Array.from(doc.querySelectorAll('loc')).map(n => n.textContent)
      }
    }, sitemap)
    expect(parsed.errors).toBe(0)
    expect(parsed.urls).toContain(base + storePath)
    expect(parsed.urls).toContain(base + listingPath)

    expect(fonts.length).toBeGreaterThan(0)
    for (const f of fonts) {
      expect(f.url.startsWith(base + '/')).toBe(true)
      expect(f.status).toBe(200)
      expect(f.type).toBe('font/woff2')
    }
    expect(requests.filter(u => /fonts\.(googleapis|gstatic)\.com/.test(u))).toEqual([])
    expect(requests.filter(u => /^https?:/.test(u) && !u.startsWith(base + '/'))).toEqual([])
  })
}
