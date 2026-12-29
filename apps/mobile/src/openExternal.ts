// Open a URL in the user's system browser. Coinbase Onramp and similar
// providers block embedded WebViews, so the desktop shell must hand off to
// the OS browser — never an iframe or in-app WebView.

type Invoke = (command: string, args?: Record<string, unknown>) => Promise<unknown>
type Internals = { invoke?: Invoke }

function shellInternals(): Internals | null {
  const internals = (globalThis as { __TAURI_INTERNALS__?: Internals }).__TAURI_INTERNALS__
  return typeof internals?.invoke === 'function' ? internals : null
}

/** True inside the Tauri desktop shell. */
export function isDesktopShell(): boolean {
  return shellInternals() !== null
}

function refusal(err: unknown): Error {
  if (err instanceof Error) return err
  return new Error(typeof err === 'string' && err ? err : 'The browser could not be opened.')
}

/** http(s) only; rejects javascript:, data:, and empty strings. */
export function isExternalHttpUrl(url: string): boolean {
  try {
    const parsed = new URL(url)
    return parsed.protocol === 'https:' || parsed.protocol === 'http:'
  } catch {
    return false
  }
}

/**
 * Open `url` in the system browser.
 * - Desktop (Tauri): `open_external_url` command (xdg-open / open / start).
 * - Plain browser: `window.open` with noopener.
 * Rejects non-http(s) URLs before any handoff.
 */
export async function openExternalUrl(url: string): Promise<void> {
  if (!isExternalHttpUrl(url)) {
    throw new Error('Only http(s) links can be opened in the system browser.')
  }
  const internals = shellInternals()
  if (internals?.invoke) {
    try {
      await internals.invoke('open_external_url', { url })
      return
    } catch (err) {
      throw refusal(err)
    }
  }
  const opened = typeof globalThis.open === 'function' ? globalThis.open(url, '_blank', 'noopener,noreferrer') : null
  if (opened == null && typeof document !== 'undefined') {
    // Popup blockers: fall back to a transient anchor click.
    const anchor = document.createElement('a')
    anchor.href = url
    anchor.target = '_blank'
    anchor.rel = 'noopener noreferrer'
    anchor.click()
  }
}
