import type { NetworkName } from './catalog'
import { ORDER_STATUS } from './orderState.ts'

// The node does not expose a fee estimate, so the client keeps this much back
// for the network fee before it offers to pay from the node wallet. It covers
// a one-recipient payment of a few inputs at a generous rate for each network.
// The node still builds the transaction and refuses if the real fee does not fit.
export const FEE_RESERVE_SATS: Record<NetworkName, number> = {
  testnet4: 500,
  mainnet: 10_000
}

export type PaymentStatusInput = {
  network: NetworkName
  status: string
  confirmations: number
  /** What the node has seen arrive; above zero means it saw the payment. */
  receivedSats?: number
  requiredConfirmations?: number
  dueSats: number
  sending: boolean
  payTxid?: string | null
  wallet?: { spendableSats: number; totalSats: number; heldBackSats?: number } | null
}

/**
 * Why the node wallet cannot pay yet. `pending` clears once coins confirm.
 * `heldback` means the wallet holds enough change from earlier payments, but
 * spending it would link this payment to the one that created it.
 */
export type BalanceNote = { kind: 'pending' | 'short' | 'heldback'; message: string }

export type PaymentStatusView = {
  confirmations: string
  progress: string | null
  balance: BalanceNote | null
}

const sats = (value: number) => value.toLocaleString('en-US')

export function paymentStatusView(input: PaymentStatusInput): PaymentStatusView {
  return {
    confirmations: confirmationsText(input),
    progress: progressText(input),
    balance: balanceNote(input)
  }
}

function confirmationsText({ status, confirmations, requiredConfirmations }: PaymentStatusInput): string {
  if (status === 'Shipped' || status === ORDER_STATUS.completed)
    return confirmations > 0 ? `Confirmations: ${confirmations}` : 'Local confirmation details unavailable'
  if (status === ORDER_STATUS.paid) return 'Confirmed'
  return requiredConfirmations === undefined
    ? `Confirmations: ${confirmations}`
    : `Confirmations: ${confirmations} / ${requiredConfirmations}`
}

function progressText({ status, confirmations, receivedSats = 0, requiredConfirmations, sending, payTxid }: PaymentStatusInput): string | null {
  if (status === 'Shipped' || status === ORDER_STATUS.completed) return null
  if (sending) return 'Sending payment from your node wallet…'
  if (status === ORDER_STATUS.paid) return null
  if (status === ORDER_STATUS.paymentSeen) {
    if (requiredConfirmations === undefined) return 'Payment seen. Waiting for confirmations.'
    const left = Math.max(1, requiredConfirmations - confirmations)
    return `Payment seen. Waiting for ${left} more confirmation${left === 1 ? '' : 's'}.`
  }
  if (payTxid && confirmations === 0 && receivedSats === 0) return 'Payment sent. Waiting for the node to see it on the chain.'
  return null
}

function balanceNote({ network, status, dueSats, wallet }: PaymentStatusInput): BalanceNote | null {
  if (status === ORDER_STATUS.paid || status === 'Shipped' || status === ORDER_STATUS.completed) return null
  if (!wallet || dueSats <= 0) return null
  const reserve = FEE_RESERVE_SATS[network]
  const needed = dueSats + reserve
  if (wallet.spendableSats >= needed) return null
  // Coins from other wallets count only once they confirm; the wallet's own
  // unconfirmed change is already part of the spendable balance, and change
  // held back for privacy will not confirm into it.
  const heldBack = wallet.heldBackSats ?? 0
  const unconfirmed = Math.max(0, wallet.totalSats - wallet.spendableSats - heldBack)
  if (wallet.spendableSats + unconfirmed >= needed)
    return {
      kind: 'pending',
      message: `${sats(unconfirmed)} sats are waiting for a confirmation. You can pay once they confirm.`
    }
  // Enough change exists, and it is only the privacy rule standing in the way.
  // The order screen offers to spend it when the user chooses to link.
  const shortfall = needed - wallet.spendableSats
  if (heldBack > 0 && heldBack >= shortfall)
    return {
      kind: 'heldback',
      message: `Your wallet has ${sats(wallet.spendableSats)} spendable sats and this payment needs about ${sats(needed)}. ${sats(heldBack)} sats of change from earlier payments would cover the ${sats(shortfall)} you are short, but spending it links this payment to the earlier one.`
    }
  const waiting = (unconfirmed > 0 ? ` ${sats(unconfirmed)} more sats are waiting for a confirmation.` : '')
    + (heldBack > 0 ? ` ${sats(heldBack)} sats of change from earlier payments is held back so those payments stay unlinked on chain.` : '')
  return {
    kind: 'short',
    message: `Your wallet has ${sats(wallet.spendableSats)} spendable sats. This payment needs about ${sats(needed)}, including up to ${sats(reserve)} sats kept for the network fee.${waiting}`
  }
}
