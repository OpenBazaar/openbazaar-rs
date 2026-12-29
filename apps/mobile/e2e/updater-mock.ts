import type { Page } from '@playwright/test'
import type { UpdateStatus } from '../src/updater'

export const MB = 1024 * 1024

export function mockStatus(patch: Partial<UpdateStatus> = {}): UpdateStatus {
  return {
    stage: 'available',
    current_version: '0.1.0-alpha.1',
    available_version: '0.2.0',
    release_notes: '• Faster search over Tor\n• Direct-order reliability fixes\n• In-app update verification',
    downloaded_bytes: 0,
    total_bytes: 43.8 * MB,
    bytes_per_sec: null,
    checked_at: 1764100000,
    error: null,
    automatic: true,
    location_problem: null,
    can_check: true,
    ...patch
  }
}

type ShellBuild = {
  version: string
  commit: string
  dirty: boolean
  buildDate: string
  buildKind: string
}

/** The mock shell must report the same build as the node under test. A stale
 *  version makes the shop show the reinstall alert, which is a real warning. */
async function nodeShellBuild(page: Page): Promise<ShellBuild> {
  const html = await (await page.request.get('/')).text()
  const token = html.match(/__OB_PAIR_TOKEN__="([0-9a-f]{64})"/)?.[1]
  if (!token) throw new Error('The test page did not include a pairing token.')
  const response = await page.request.get('/version', { headers: { 'X-Ob-Pair': token } })
  if (!response.ok()) throw new Error(`The node version could not be read (${response.status()}).`)
  const body = (await response.json()) as Record<string, unknown>
  if (
    typeof body.version !== 'string' ||
    typeof body.commit !== 'string' ||
    typeof body.dirty !== 'boolean' ||
    typeof body.buildDate !== 'string' ||
    typeof body.buildKind !== 'string'
  )
    throw new Error('The node version could not be read.')
  return {
    version: body.version,
    commit: body.commit,
    dirty: body.dirty,
    buildDate: body.buildDate,
    buildKind: body.buildKind
  }
}

export async function setupMockUpdater(page: Page, initial: Partial<UpdateStatus> = {}) {
  const status = mockStatus(initial)
  const shellBuild = await nodeShellBuild(page)
  await page.addInitScript(({ initStatus, shellBuild }) => {
    ;(window as unknown as { __OB_SHELL_BUILD__: unknown }).__OB_SHELL_BUILD__ = shellBuild

    const MB_SIZE = 1024 * 1024
    let currentStatus = { ...initStatus }
    const calls: Array<{ command: string; args?: Record<string, unknown> }> = []
    const listeners = new Map<number, (event: unknown) => void>()
    let nextCallbackId = 1
    let nextInstallStatus: UpdateStatus | null = null
    let nextCancelStatus: UpdateStatus | null = null
    let nextCheckStatus: UpdateStatus | null = null

    function broadcast(next: UpdateStatus) {
      currentStatus = { ...next }
      for (const listener of listeners.values()) {
        try {
          listener({ event: 'ob://update-status', payload: currentStatus })
        } catch {}
      }
    }

    const invoke = async (command: string, args?: Record<string, unknown>) => {
      calls.push({ command, args })
      switch (command) {
        case 'update_status':
          return currentStatus
        case 'check_for_updates': {
          broadcast({ ...currentStatus, stage: 'checking' })
          if (nextCheckStatus) {
            const reply = nextCheckStatus
            setTimeout(() => broadcast(reply), 150)
          } else {
            setTimeout(() => {
              broadcast({
                ...currentStatus,
                stage: 'up_to_date',
                checked_at: Math.floor(Date.now() / 1000)
              })
            }, 150)
          }
          return { ...currentStatus, stage: 'checking' }
        }
        case 'install_available_update': {
          if (nextInstallStatus) {
            broadcast(nextInstallStatus)
            return nextInstallStatus
          }
          const downloadingStatus: UpdateStatus = {
            ...currentStatus,
            stage: 'downloading',
            downloaded_bytes: Math.round(18.4 * MB_SIZE),
            total_bytes: Math.round(43.8 * MB_SIZE),
            bytes_per_sec: Math.round(1.2 * MB_SIZE)
          }
          broadcast(downloadingStatus)
          return downloadingStatus
        }
        case 'cancel_update_download': {
          if (nextCancelStatus) {
            broadcast(nextCancelStatus)
            return nextCancelStatus
          }
          const availableStatus: UpdateStatus = {
            ...currentStatus,
            stage: 'available',
            downloaded_bytes: 0,
            bytes_per_sec: null
          }
          broadcast(availableStatus)
          return availableStatus
        }
        case 'set_automatic_updates': {
          const enabled = Boolean(args?.enabled)
          const updated: UpdateStatus = { ...currentStatus, automatic: enabled }
          broadcast(updated)
          return updated
        }
        case 'open_external_url': {
          // Desktop shell handoff for on-ramp providers (system browser).
          return null
        }
        case 'desktop_bitcoin': {
          return {
            network: 'mainnet',
            savedNetwork: 'mainnet',
            envOverride: false,
            esplora: null
          }
        }
        case 'set_desktop_network': {
          const network = args?.network === 'testnet4' ? 'testnet4' : 'mainnet'
          // Mimic a short sidecar restart so the UI can show "Switching…".
          await new Promise(resolve => setTimeout(resolve, 250))
          return {
            network,
            savedNetwork: network,
            envOverride: false,
            esplora: null
          }
        }
        case 'set_desktop_esplora': {
          const urls = typeof args?.urls === 'string' && args.urls.trim() ? args.urls.trim() : null
          return {
            network: 'mainnet',
            savedNetwork: 'mainnet',
            envOverride: false,
            esplora: urls
          }
        }
        case 'plugin:event|listen': {
          const handlerId = args?.handler as number
          return handlerId
        }
        case 'plugin:event|unlisten': {
          return null
        }
        default:
          return null
      }
    }

    ;(window as unknown as { __TAURI_INTERNALS__: unknown }).__TAURI_INTERNALS__ = {
      invoke,
      transformCallback: (callback: (event: unknown) => void) => {
        const id = nextCallbackId++
        listeners.set(id, callback)
        return id
      },
      unregisterCallback: (id: number) => {
        listeners.delete(id)
      }
    }

    ;(window as unknown as { __MOCK_SHELL__: unknown }).__MOCK_SHELL__ = {
      getStatus: () => currentStatus,
      setStatus: (patch: Partial<UpdateStatus>) => {
        broadcast({ ...currentStatus, ...patch })
        return currentStatus
      },
      setNextInstallStatus: (next: UpdateStatus | null) => {
        nextInstallStatus = next
      },
      setNextCancelStatus: (next: UpdateStatus | null) => {
        nextCancelStatus = next
      },
      setNextCheckStatus: (next: UpdateStatus | null) => {
        nextCheckStatus = next
      },
      getCalls: () => calls,
      clearCalls: () => {
        calls.length = 0
      }
    }
  }, { initStatus: status, shellBuild })
}
