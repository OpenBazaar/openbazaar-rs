import { validateMnemonic } from '@scure/bip39'
import { wordlist } from '@scure/bip39/wordlists/english.js'

import { paired } from './catalog.ts'
import { expectRestoreRestart, resetRestoreRestart, restoreRestartState, setRestoreCancelling } from './restoreRestart.ts'

let restoreChanges = 0

/** Word counts a BIP 39 recovery phrase can have. */
export const PHRASE_WORD_COUNTS = [12, 15, 18, 21, 24]

export type RestoreInfo = {
  /** A restore is saved and waits for the node to start again. */
  pending: boolean
  /** The running wallet came from a restore and still needs its passphrase. */
  restored: boolean
  state: 'setup' | 'locked' | 'unlocked'
  network: string
  /** Replacing the current wallet needs an explicit confirmation. */
  confirmReplace: boolean
  current: {
    balanceSats: number
    transactions: number
    listings: number
    hasPassphrase: boolean
    backupConfirmed: boolean
  }
}

const words = new Set(wordlist)

/**
 * The words of a typed or pasted phrase: lowercase, single spaces, list
 * numbering ("1." or "1)") and commas dropped. Mirrors the node's check.
 */
export function phraseWords(text: string): string[] {
  return text
    .split(/[\s,]+/)
    .map(token => token.replace(/^[.()]+|[.()]+$/g, ''))
    .filter(token => token && !/^\d+$/.test(token))
    .map(token => token.toLowerCase())
}

/**
 * Why the phrase cannot be restored, or null when it can. Names a word by its
 * position only, so the message never repeats part of the phrase.
 */
export function phraseProblem(text: string): string | null {
  const list = phraseWords(text)
  if (!list.length) return 'Enter your recovery phrase.'
  if (!PHRASE_WORD_COUNTS.includes(list.length))
    return `A recovery phrase has 12 or 24 words. This has ${list.length}.`
  const bad = list.findIndex(word => !words.has(word))
  if (bad >= 0) return `Word ${bad + 1} is not in the recovery word list. Check its spelling.`
  if (!validateMnemonic(list.join(' '), wordlist))
    return 'Every word is in the list, but the words do not form a valid recovery phrase. Check their order and spelling.'
  return null
}

function count(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

export function parseRestoreInfo(value: unknown): RestoreInfo {
  if (!value || typeof value !== 'object' || Array.isArray(value))
    throw new Error('The node returned an unreadable restore answer.')
  const r = value as Record<string, unknown>
  const current = (r.current && typeof r.current === 'object' ? r.current : {}) as Record<string, unknown>
  const state = r.state === 'locked' || r.state === 'unlocked' ? r.state : 'setup'
  return {
    pending: r.pending === true,
    restored: r.restored === true,
    state,
    network: typeof r.network === 'string' ? r.network : '',
    // Unknown answers ask for confirmation rather than skip it.
    confirmReplace: r.confirmReplace !== false,
    current: {
      balanceSats: count(current.balanceSats),
      transactions: count(current.transactions),
      listings: count(current.listings),
      hasPassphrase: current.hasPassphrase === true,
      backupConfirmed: current.backupConfirmed === true
    }
  }
}

function send(method: string, body?: object) {
  return paired('/wallet/restore', {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: body ? JSON.stringify(body) : undefined
  })
}

export async function fetchRestoreInfo(): Promise<RestoreInfo> {
  const before = restoreChanges
  const info = parseRestoreInfo(await paired('/wallet/restore'))
  if (before === restoreChanges && info.pending) expectRestoreRestart()
  return info
}

/**
 * Save the phrase on the node for its next start. The phrase goes only to
 * the node, in the request body; nothing here stores or logs it.
 */
export async function stageRestore(request: {
  phrase: string
  passphrase?: string
  confirmReplace?: boolean
}): Promise<void> {
  await send('POST', {
    phrase: phraseWords(request.phrase).join(' '),
    ...(request.passphrase ? { passphrase: request.passphrase } : {}),
    ...(request.confirmReplace ? { confirmReplace: true } : {})
  })
  restoreChanges++
  expectRestoreRestart()
}

export async function cancelRestore(): Promise<RestoreInfo> {
  restoreChanges++
  setRestoreCancelling(true)
  try {
    const info = parseRestoreInfo(await send('DELETE'))
    restoreChanges++
    if (!info.pending) resetRestoreRestart()
    return info
  } finally {
    if (restoreRestartState() !== 'idle' && restoreRestartState() !== 'reloading') setRestoreCancelling(false)
  }
}
