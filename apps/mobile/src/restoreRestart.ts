// Coordinates node requests while a restore saved on this page waits for the
// node to restart. Outside that window every request behaves as before.
export type RestoreRestartState = 'idle' | 'pending' | 'restarting' | 'reloading' | 'timedout'

type Waiter = { resolve: () => void; reject: (error: unknown) => void }
type ProbeResult = { pending: boolean }

const POLL_PENDING_MS = 1000
const POLL_RESTART_MS = 300
export const RESTORE_RESTART_TIMEOUT_MS = 60000

let state: RestoreRestartState = 'idle'
let generation = 0
let timer: ReturnType<typeof setTimeout> | undefined
let deadline = 0
let waiters = new Set<Waiter>()
let desktopRestart = false
let cancelling = false
const listeners = new Set<() => void>()
let probe: (() => Promise<ProbeResult>) | null = null

const web = () => typeof window !== 'undefined' && typeof document !== 'undefined'

function setState(next: RestoreRestartState) {
  if (state === next) return
  state = next
  for (const listener of listeners) listener()
}

export function restoreRestartState(): RestoreRestartState {
  return state
}
export function subscribeRestoreRestart(listener: () => void): () => void {
  listeners.add(listener)
  return () => { listeners.delete(listener) }
}

export class RestoreRestartError extends Error {
  constructor(message = 'Your node has not finished restarting.') {
    super(message)
    this.name = 'RestoreRestartError'
  }
}

export function configureRestoreProbe(fn: () => Promise<ProbeResult>) {
  probe = fn
}

function clearTimer() {
  if (timer !== undefined) clearTimeout(timer)
  timer = undefined
}

function schedule(ms: number) {
  clearTimer()
  if (!web() || !probe || state === 'idle' || state === 'reloading') return
  timer = setTimeout(() => {
    timer = undefined
    void check()
  }, ms)
}

function release(error?: Error) {
  const current = waiters
  waiters = new Set()
  for (const waiter of current) {
    if (error) waiter.reject(error)
    else waiter.resolve()
  }
}

export function finishRestoreRestart() {
  if (!web() || state === 'idle' || state === 'reloading') return
  clearTimer()
  generation++
  setState('reloading')
  // Keep the old page's reads waiting: it is about to be discarded, and its
  // components must not mix the previous wallet with the restored one.
  window.location.reload()
}

export function expectRestoreRestart() {
  if (state !== 'idle') return
  generation++
  desktopRestart = false
  cancelling = false
  setState('pending')
  schedule(POLL_PENDING_MS)
}

export function resetRestoreRestart() {
  clearTimer()
  generation++
  desktopRestart = false
  cancelling = false
  setState('idle')
  release()
}

export function setRestoreCancelling(value: boolean) {
  cancelling = value
  // Discard a monitor answer requested before the cancellation began or ended.
  generation++
  if (state !== 'idle' && state !== 'reloading') schedule(state === 'pending' ? POLL_PENDING_MS : POLL_RESTART_MS)
}

export function beginDesktopRestoreRestart() {
  expectRestoreRestart()
  clearTimer()
  generation++
  desktopRestart = true
  setState('restarting')
}

export function failDesktopRestoreRestart() {
  desktopRestart = false
  if (state === 'restarting') {
    deadline = Date.now() + RESTORE_RESTART_TIMEOUT_MS
    schedule(0)
  }
}

export function noteRestoreInterruption() {
  if (state === 'idle' || state === 'reloading') return
  if (state === 'pending') {
    deadline = Date.now() + RESTORE_RESTART_TIMEOUT_MS
    setState('restarting')
    if (!desktopRestart) schedule(POLL_RESTART_MS)
  }
}

export function unavailableDuringRestart(status: number): boolean {
  return status === 502 || status === 503 || status === 504
}

export function retryRestoreRestart() {
  if (state !== 'timedout') return
  deadline = Date.now() + RESTORE_RESTART_TIMEOUT_MS
  setState('restarting')
  schedule(0)
}

let checking: number | null = null
async function check() {
  if (!probe || state === 'idle' || state === 'reloading') return
  if (desktopRestart || cancelling) {
    schedule(POLL_RESTART_MS)
    return
  }
  const current = generation
  if (checking === current) return
  checking = current
  try {
    const result = await probe()
    if (current !== generation) return
    if (!result.pending) {
      finishRestoreRestart()
      return
    }
    // The node is still running the previous wallet: only a brief interruption.
    if (state === 'restarting' || state === 'timedout') {
      setState('pending')
      release()
    }
    schedule(POLL_PENDING_MS)
  } catch {
    if (current !== generation) return
    noteRestoreInterruption()
    if (state === 'restarting' && Date.now() >= deadline) {
      setState('timedout')
      release(new RestoreRestartError('Your node has not finished restarting. Your recovery phrase is still saved on the node.'))
    }
    // After a timeout, keep checking slowly so a later manual start recovers too.
    schedule(state === 'timedout' ? 5000 : POLL_RESTART_MS)
  } finally {
    if (checking === current) checking = null
  }
}

function abortError(signal: AbortSignal): unknown {
  return signal.reason ?? new DOMException('The operation was aborted.', 'AbortError')
}

function waitForResume(signal?: AbortSignal | null): Promise<void> {
  if (signal?.aborted) return Promise.reject(abortError(signal))
  if (state === 'timedout') return Promise.reject(new RestoreRestartError('Your node has not finished restarting. Your recovery phrase is still saved on the node.'))
  if (state !== 'restarting' && state !== 'reloading') return Promise.resolve()
  return new Promise<void>((resolve, reject) => {
    const cleanup = () => {
      waiters.delete(waiter)
      signal?.removeEventListener('abort', aborted)
    }
    const waiter: Waiter = {
      resolve: () => { cleanup(); resolve() },
      reject: error => { cleanup(); reject(error) }
    }
    const aborted = () => { cleanup(); reject(abortError(signal!)) }
    waiters.add(waiter)
    signal?.addEventListener('abort', aborted, { once: true })
  })
}

const paused = () => state === 'restarting' || state === 'reloading' || state === 'timedout'

/**
 * Hold reads while the node restarts to finish a restore. The coordinator uses
 * one status request to detect recovery. Writes are never sent again.
 */
export async function fetchDuringRestore(
  init: RequestInit,
  send: () => Promise<Response>,
  ownNode: boolean
): Promise<Response> {
  if (!ownNode || state === 'idle') return send()
  const method = (init.method ?? 'GET').toUpperCase()
  const read = method === 'GET' || method === 'HEAD'
  for (;;) {
    if (paused()) {
      if (!read) throw new RestoreRestartError('Your node is restarting to finish restoring your wallet. Try again when it is ready.')
      await waitForResume(init.signal)
    }
    if (init.signal?.aborted) throw abortError(init.signal)

    try {
      const response = await send()
      if (restoreRestartState() !== 'idle' && unavailableDuringRestart(response.status)) {
        noteRestoreInterruption()
        if (!read) return response
        void response.body?.cancel().catch(() => undefined)
        await waitForResume(init.signal)
        continue
      }
      return response
    } catch (error) {
      if (init.signal?.aborted || restoreRestartState() === 'idle') throw error
      // Only network failures mean the node went away; pairing errors pass through.
      if (!(error instanceof TypeError)) throw error
      noteRestoreInterruption()
      if (!read) throw error
      await waitForResume(init.signal)
    }
  }
}
