import assert from 'node:assert/strict'
import { afterEach, beforeEach, test } from 'node:test'

import {
  expectRestoreRestart,
  fetchDuringRestore,
  noteRestoreInterruption,
  resetRestoreRestart,
  restoreRestartState,
  configureRestoreProbe
} from './restoreRestart.ts'

const g = globalThis as unknown as Record<string, unknown>
let reloads = 0
let saved: Record<string, unknown> = {}

beforeEach(() => {
  saved = { window: g.window, document: g.document }
  reloads = 0
  g.window = { location: { reload: () => { reloads++ } } }
  g.document = {}
  configureRestoreProbe(async () => ({ pending: true }))
})
afterEach(() => {
  resetRestoreRestart()
  g.window = saved.window
  g.document = saved.document
})

test('ordinary node errors are returned when no restore is waiting', async () => {
  const response = new Response('', { status: 502 })
  assert.equal(await fetchDuringRestore({}, async () => response, true), response)
  await assert.rejects(fetchDuringRestore({}, async () => { throw new TypeError('Failed to fetch') }, true), TypeError)
  assert.equal(restoreRestartState(), 'idle')
})

test('a read waits through the restore restart and reloads the restored wallet', async () => {
  let up = false
  configureRestoreProbe(async () => {
    if (!up) throw new TypeError('Failed to fetch')
    return { pending: false }
  })
  expectRestoreRestart()
  let calls = 0
  let settled = false
  const read = fetchDuringRestore({}, async () => {
    calls++
    return new Response('', { status: 502 })
  }, true)
  void read.then(() => { settled = true }, () => { settled = true })
  await new Promise(r => setTimeout(r, 20))
  assert.equal(restoreRestartState(), 'restarting')

  let otherCalls = 0
  void fetchDuringRestore({}, async () => {
    otherCalls++
    return new Response('{}')
  }, true).catch(() => undefined)
  await new Promise(r => setTimeout(r, 20))
  assert.equal(calls, 1)
  assert.equal(otherCalls, 0)
  assert.equal(settled, false)

  up = true
  await new Promise(r => setTimeout(r, 650))
  assert.equal(reloads, 1)
  assert.equal(restoreRestartState(), 'reloading')
  assert.equal(settled, false)
})

test('writes are never repeated during a restore restart', async () => {
  configureRestoreProbe(async () => { throw new TypeError('Failed to fetch') })
  expectRestoreRestart()
  let calls = 0
  const response = await fetchDuringRestore({ method: 'POST' }, async () => {
    calls++
    return new Response('', { status: 502 })
  }, true)
  assert.equal(response.status, 502)
  await assert.rejects(fetchDuringRestore({ method: 'POST' }, async () => {
    calls++
    return new Response('{}')
  }, true))
  assert.equal(calls, 1)
})

test('cancelling a restore releases waiting reads and restores normal errors', async () => {
  configureRestoreProbe(async () => { throw new TypeError('Failed to fetch') })
  expectRestoreRestart()
  noteRestoreInterruption()
  const read = fetchDuringRestore({}, async () => new Response('ok'), true)
  resetRestoreRestart()
  assert.equal(await (await read).text(), 'ok')
  const failed = new Response('', { status: 502 })
  assert.equal(await fetchDuringRestore({}, async () => failed, true), failed)
})

test('aborted reads stop waiting for the restart', async () => {
  configureRestoreProbe(async () => { throw new TypeError('Failed to fetch') })
  expectRestoreRestart()
  noteRestoreInterruption()
  const controller = new AbortController()
  const read = fetchDuringRestore({ signal: controller.signal }, async () => new Response('ok'), true)
  controller.abort()
  await assert.rejects(read)
})
