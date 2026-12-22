import assert from 'node:assert/strict'
import { afterEach, test } from 'node:test'

import { isDesktopShell, isExternalHttpUrl, openExternalUrl } from './openExternal.ts'

const scope = globalThis as { __TAURI_INTERNALS__?: unknown; open?: typeof globalThis.open }

afterEach(() => {
  delete scope.__TAURI_INTERNALS__
})

test('isDesktopShell follows the Tauri invoke bridge', () => {
  assert.equal(isDesktopShell(), false)
  scope.__TAURI_INTERNALS__ = { invoke: async () => null }
  assert.equal(isDesktopShell(), true)
})

test('openExternalUrl invokes open_external_url in the desktop shell', async () => {
  const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
  scope.__TAURI_INTERNALS__ = {
    invoke: async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
    }
  }
  await openExternalUrl('https://buy.moonpay.com/?walletAddress=bc1q')
  assert.deepEqual(calls, [
    { command: 'open_external_url', args: { url: 'https://buy.moonpay.com/?walletAddress=bc1q' } }
  ])
})

test('openExternalUrl refuses non-http schemes before invoke', async () => {
  const calls: string[] = []
  scope.__TAURI_INTERNALS__ = {
    invoke: async (command: string) => {
      calls.push(command)
    }
  }
  await assert.rejects(() => openExternalUrl('javascript:alert(1)'), /http\(s\)/)
  assert.deepEqual(calls, [])
})

test('outside the shell, openExternalUrl uses window.open', async () => {
  const opened: Array<[string, string, string]> = []
  const previous = scope.open
  scope.open = ((url: string, target?: string, features?: string) => {
    opened.push([url, target ?? '', features ?? ''])
    return null
  }) as typeof globalThis.open
  try {
    await openExternalUrl('https://strike.me')
    assert.deepEqual(opened, [['https://strike.me', '_blank', 'noopener,noreferrer']])
  } finally {
    scope.open = previous
  }
})

test('isExternalHttpUrl matches the shell allowlist', () => {
  assert.equal(isExternalHttpUrl('https://example.com/path'), true)
  assert.equal(isExternalHttpUrl('http://localhost:3000'), true)
  assert.equal(isExternalHttpUrl('file:///tmp/x'), false)
})
