import { test, expect } from '@playwright/test'
import { createServer, type Server } from 'node:http'
import { crawl } from './engine.ts'

// The crawler must find a planted dead button and a planted dialog that will not close.
const PLANTED = `<!doctype html><html><body>
<h1>Planted page</h1>
<p id="count">0</p>
<button onclick="document.getElementById('count').textContent++">Count</button>
<button>Does nothing</button>
<button onclick="document.getElementById('trap').showModal()">Open trap</button>
<dialog id="trap" aria-label="Trap" oncancel="event.preventDefault()"><h2>Trap</h2><p>No way out.</p><button>Cancel</button></dialog>
</body></html>`

let server: Server
let home = ''
test.beforeAll(async () => {
  server = createServer((_, res) => res.writeHead(200, { 'Content-Type': 'text/html' }).end(PLANTED))
  await new Promise<void>(r => server.listen(0, '127.0.0.1', r))
  home = `http://127.0.0.1:${(server.address() as { port: number }).port}/`
})
test.afterAll(() => new Promise<void>(r => server.close(() => r())))

test('the crawler reports a dead button and a dialog that cannot be closed, and nothing else', async ({ page }) => {
  await page.goto(home)
  const findings = await crawl(page, { seed: 7, maxSteps: 25, maxMs: 60000, passphrase: 'x', home })
  const kinds = findings.map(f => `${f.kind}: ${f.control}`)
  expect(kinds).toContain('dead control: Does nothing')
  expect(findings.some(f => f.kind === 'stuck dialog' && f.screen.includes('Trap'))).toBe(true)
  expect(kinds).not.toContain('dead control: Count')
  expect(kinds).not.toContain('dead control: Open trap')
})

test('a number field and a section link are not reported as broken', async ({ page }) => {
  const pageServer = createServer((_, res) => res.writeHead(200, { 'Content-Type': 'text/html' }).end(`<!doctype html><html><body>
<h1>Filters</h1>
<label>Max. price in sats<input type="number" min="0" placeholder="No maximum"></label>
<a href="#photos">Photos</a>
<section id="photos"><h2>Photos</h2></section>
</body></html>`))
  await new Promise<void>(r => pageServer.listen(0, '127.0.0.1', r))
  const url = `http://127.0.0.1:${(pageServer.address() as { port: number }).port}/`
  try {
    await page.goto(url)
    const findings = await crawl(page, { seed: 1, maxSteps: 12, maxMs: 30000, passphrase: 'x', home: url })
    expect(findings).toEqual([])
  } finally {
    await new Promise<void>(r => pageServer.close(() => r()))
  }
})

test('toggling a settings breadcrumb is not a dead control', async ({ page }) => {
  // Mirrors Marketplace: document pointerdown closes the menu unless the
  // breadcrumb stops propagation, and the control toggles open/closed.
  const pageServer = createServer((_, res) => res.writeHead(200, { 'Content-Type': 'text/html' }).end(`<!doctype html><html><body>
<h1>Monero</h1>
<button type="button" class="ob-breadcrumb-link" aria-expanded="false" aria-controls="ob-settings-nav" id="crumb">Settings</button>
<nav id="ob-settings-nav" hidden><button type="button">Addresses</button></nav>
<script>
const crumb = document.getElementById('crumb')
const menu = document.getElementById('ob-settings-nav')
let open = false
const render = () => {
  menu.hidden = !open
  crumb.setAttribute('aria-expanded', open ? 'true' : 'false')
}
document.addEventListener('pointerdown', e => {
  if (!open) return
  if (crumb.contains(e.target) || menu.contains(e.target)) return
  open = false
  render()
})
crumb.addEventListener('pointerdown', e => e.stopPropagation())
crumb.addEventListener('click', () => { open = !open; render() })
</script>
</body></html>`))
  await new Promise<void>(r => pageServer.listen(0, '127.0.0.1', r))
  const url = `http://127.0.0.1:${(pageServer.address() as { port: number }).port}/`
  try {
    await page.goto(url)
    const findings = await crawl(page, { seed: 9, maxSteps: 16, maxMs: 30000, passphrase: 'x', home: url })
    expect(findings.filter(f => f.control === 'Settings')).toEqual([])
  } finally {
    await new Promise<void>(r => pageServer.close(() => r()))
  }
})

test('submitting an incomplete required form is not a dead control', async ({ page }) => {
  // Keep the required field out of the crawl's control list so Save is pressed
  // while the form is still invalid — the Dec 18 nightly failure mode.
  const pageServer = createServer((_, res) => res.writeHead(200, { 'Content-Type': 'text/html' }).end(`<!doctype html><html><body>
<h1>Your addresses</h1>
<form>
  <label data-crawl="skip">Full name<input name="name" required value=""></label>
  <button type="submit">Save address</button>
</form>
</body></html>`))
  await new Promise<void>(r => pageServer.listen(0, '127.0.0.1', r))
  const url = `http://127.0.0.1:${(pageServer.address() as { port: number }).port}/`
  try {
    await page.goto(url)
    const findings = await crawl(page, { seed: 2, maxSteps: 10, maxMs: 30000, passphrase: 'x', home: url })
    expect(findings.filter(f => f.control === 'Save address')).toEqual([])
  } finally {
    await new Promise<void>(r => pageServer.close(() => r()))
  }
})

test('reordering photos by swapping disabled move buttons is not a dead control', async ({ page }) => {
  // Distinct image URLs: with identical srcs the page signature would not change
  // when only order swaps, which is what the release crawl hit on listing photos.
  const pageServer = createServer((_, res) => res.writeHead(200, { 'Content-Type': 'text/html' }).end(`<!doctype html><html><body>
<h1>Draft photos</h1>
<div id="photos"></div>
<script>
const order = [
  'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7',
  'data:image/gif;base64,R0lGODlhAQABAIABAP///wAAACwAAAAAAQABAAACAkQBADs='
]
function render() {
  const root = document.getElementById('photos')
  root.innerHTML = order.map((src, i) => \`
    <figure>
      <img src="\${src}" alt="photo \${i + 1}">
      \${i === 0 ? '<figcaption>Cover</figcaption>' : ''}
      <button aria-label="Move photo \${i + 1} earlier" \${i === 0 ? 'disabled' : ''}>Earlier</button>
      <button aria-label="Move photo \${i + 1} later" \${i === order.length - 1 ? 'disabled' : ''}>Later</button>
    </figure>\`).join('')
  root.querySelectorAll('button').forEach((button, index) => {
    button.onclick = () => {
      const photo = Math.floor(index / 2)
      const direction = index % 2 === 0 ? -1 : 1
      const next = photo + direction
      if (next < 0 || next >= order.length) return
      const [moved] = order.splice(photo, 1)
      order.splice(next, 0, moved)
      render()
    }
  })
}
render()
</script>
</body></html>`))
  await new Promise<void>(r => pageServer.listen(0, '127.0.0.1', r))
  const url = `http://127.0.0.1:${(pageServer.address() as { port: number }).port}/`
  try {
    await page.goto(url)
    const findings = await crawl(page, { seed: 3, maxSteps: 20, maxMs: 30000, passphrase: 'x', home: url })
    expect(findings.filter(f => /Move photo/.test(f.control))).toEqual([])
  } finally {
    await new Promise<void>(r => pageServer.close(() => r()))
  }
})

test('a dialog input replaced by a button mid-step is not reported as a failed click', async ({ page }) => {
  // Mirrors WalletLockPanel inside the Wallet security dialog swapping between
  // UnlockForm (password input) and the unlocked view (buttons) during a poll.
  const pageServer = createServer((_, res) => res.writeHead(200, { 'Content-Type': 'text/html' }).end(`<!doctype html><html><body>
<h1>Moderator desk</h1>
<dialog id="sec" open aria-label="Wallet security">
  <h2>Wallet security</h2>
  <div id="slot"><label>Wallet passphrase<input type="password"></label></div>
  <button type="button" onclick="document.getElementById('sec').close()">Done</button>
</dialog>
<script>
let locked = true
setInterval(() => {
  locked = !locked
  document.getElementById('slot').innerHTML = locked
    ? '<label>Wallet passphrase<input type="password"></label>'
    : '<button type="button" onclick="this.dataset.n = Number(this.dataset.n || 0) + 1">Lock now</button>'
}, 40)
</script>
</body></html>`))
  await new Promise<void>(r => pageServer.listen(0, '127.0.0.1', r))
  const url = `http://127.0.0.1:${(pageServer.address() as { port: number }).port}/`
  try {
    await page.goto(url)
    const findings = await crawl(page, { seed: 5, maxSteps: 10, maxMs: 20000, passphrase: 'x', home: url })
    expect(findings.filter(f => f.kind === 'click failed')).toEqual([])
  } finally {
    await new Promise<void>(r => pageServer.close(() => r()))
  }
})
