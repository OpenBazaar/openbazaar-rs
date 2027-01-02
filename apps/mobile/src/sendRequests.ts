// Owner-approved sends. A paired device may not send Lightning or Monero out
// of the wallet itself. When the node has owner actions on (a StartOS
// install), the device can ask the owner to send instead. The owner approves
// or rejects the request on the server, and enters the wallet passphrase
// there, so the device never gains spend authority and never sends the
// passphrase.
import { paired } from './catalog.ts'
import { parseXmrAmount } from './xmrSend.ts'
import { parseSats } from './walletSend.ts'
import type { SendInput } from './marketplace/SendDialog.tsx'

export type SendRequestKind = 'xmr-send' | 'ln-send' | 'ln-withdraw'

export type DeviceSendRequest = {
  id: string
  kind: SendRequestKind
  status: string
  createdAt: number
  address?: string
  invoice?: string
  amountPiconero?: string
  amountSats?: number
  max?: boolean
}

/** The request body for what the user typed, or null when it cannot be asked for. */
export function requestBody(kind: SendRequestKind, input: SendInput): Record<string, unknown> | null {
  const destination = input.destination.trim()
  if (!destination) return null
  if (kind === 'ln-send') return { kind, invoice: destination }
  if (kind === 'xmr-send') {
    const amount = parseXmrAmount(input.amount)
    return amount ? { kind, address: destination, amountPiconero: amount.toString() } : null
  }
  if (input.max) return { kind, address: destination, max: true }
  const sats = parseSats(input.amount)
  return sats && sats > 0 ? { kind, address: destination, amountSats: sats } : null
}

/** Whether this node lets paired devices ask the owner to send. */
export async function ownerActionsOn(): Promise<boolean> {
  try {
    const value = (await paired('/remote/send-requests')) as { ownerActions?: boolean }
    return value?.ownerActions === true
  } catch {
    return false
  }
}

export async function createSendRequest(body: Record<string, unknown>): Promise<DeviceSendRequest> {
  const value = (await paired('/remote/send-requests', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })) as { request: DeviceSendRequest }
  return value.request
}

export async function listSendRequests(): Promise<DeviceSendRequest[]> {
  const value = (await paired('/remote/send-requests')) as { requests?: DeviceSendRequest[] }
  return value?.requests ?? []
}

export async function cancelSendRequest(id: string): Promise<void> {
  await paired('/remote/send-requests/' + encodeURIComponent(id), { method: 'DELETE' })
}

export function describeSendRequest(r: DeviceSendRequest): string {
  if (r.kind === 'ln-send') return 'Pay Lightning invoice ' + (r.invoice ?? '')
  if (r.kind === 'ln-withdraw')
    return (r.max ? 'Withdraw all Lightning on-chain funds' : 'Withdraw ' + (r.amountSats ?? 0).toLocaleString('en-US') + ' sats from Lightning on chain') + ' to ' + (r.address ?? '')
  const xmr = Number(BigInt(r.amountPiconero ?? '0')) / 1e12
  return 'Send ' + xmr.toLocaleString('en-US', { maximumFractionDigits: 12 }) + ' XMR to ' + (r.address ?? '')
}

export const OWNER_SEND_NOTE =
  'Sending Lightning or Monero out of the wallet needs the owner. Ask the owner to send this. The owner approves or rejects it in the StartOS actions of the server that runs your node, and enters the wallet passphrase there. Nothing is sent until the owner approves.'

export const NODE_ONLY_NOTE =
  'Sending coins out of the wallet works only on the machine that runs the node.'
