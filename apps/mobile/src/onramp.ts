// Non-custodial fiat→crypto on-ramp handoff. OpenBazaar never holds fiat or
// crypto: it only shows a self-custody receive address (or Lightning invoice)
// and opens the chosen provider in the system browser.
//
// Provider URLs and optional partner keys live in ONRAMP_PROVIDERS so they can
// be toggled or filled in without touching the Wallet / Checkout UI.

import { FEE_RESERVE_SATS } from './paymentStatus.ts'

/** Local copy of catalog NetworkName so unit tests do not load the catalog graph. */
export type OnrampNetwork = 'testnet4' | 'mainnet'
export type OnrampCurrency = 'USD' | 'EUR' | 'GBP' | 'JPY'
/** Minimal rate shape (matches walletFiat.CoinRate currencies). */
export type OnrampRate = {
  currencies: Partial<Record<OnrampCurrency, number>>
  asOf: number | null
  fixed: boolean
}

function formatFiatAmount(value: number, currency: OnrampCurrency): string {
  return new Intl.NumberFormat('en-US', { style: 'currency', currency }).format(value)
}

export type OnrampCategory = 'kyc' | 'privacy' | 'faucet'
export type OnrampAsset = 'btc' | 'xmr' | 'ln'
export type OnrampProviderId =
  | 'coinbase'
  | 'moonpay'
  | 'strike'
  | 'cashapp'
  | 'robosats'
  | 'bisq'
  | 'retoswap'
  | 'trocador'
  | 'testnet4-faucet'

/** Inputs the page already has when building a provider handoff URL. */
export type OnrampHandoff = {
  address: string
  /** Prefill amount in whole fiat units when the provider accepts it. */
  fiatAmount?: number | null
  /** Prefill amount in sats when the provider accepts BTC amounts. */
  sats?: number | null
  /** Optional Lightning BOLT11 invoice for LN-capable providers. */
  invoice?: string | null
  currency?: OnrampCurrency
}

export type OnrampProviderConfig = {
  /** When false the provider is hidden from the UI. */
  enabled: boolean
  /**
   * Partner / public keys Brian can fill later. Empty means the handoff opens
   * the provider's public page and the user pastes the address.
   */
  appId?: string
  apiKey?: string
  baseUrl: string
}

export type OnrampProvider = {
  id: OnrampProviderId
  name: string
  category: OnrampCategory
  /** Networks where this provider appears. */
  networks: readonly OnrampNetwork[]
  assets: readonly OnrampAsset[]
  feeNote: string
  flowNote: string
  /** Plain-language guidance shown beside the open button. */
  guidance: string
  config: OnrampProviderConfig
  buildUrl: (ctx: OnrampHandoff, config: OnrampProviderConfig) => string | null
}

/** Extra sats added on top of the fee reserve when pre-targeting a shortfall buy. */
export const ONRAMP_BUFFER_SATS = 2_000

export const CARD_PRIVACY_DISCLOSURE =
  'Buying with a card or bank opens the provider in your system browser over clearnet. That provider will verify your identity (KYC) and can link it to the Bitcoin address you paste. OpenBazaar never sees your card or fiat and never holds the coins.'

export const EXTERNAL_ONRAMP_NOTE =
  "Opens in your system browser. A browser does not inherit this node's Tor or proxy settings."

function coinbaseUrl(ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  const base = config.baseUrl.replace(/\/$/, '')
  if (!config.appId) {
    // Public buy entry; user pastes the address after KYC.
    return `${base}/buy/bitcoin`
  }
  const wallets = encodeURIComponent(
    JSON.stringify([{ address: ctx.address, blockchains: ['bitcoin'] }])
  )
  const params = new URLSearchParams({
    appId: config.appId,
    defaultAsset: 'BTC',
    destinationWallets: wallets
  })
  if (ctx.fiatAmount && ctx.fiatAmount > 0) {
    params.set('presetFiatAmount', String(Math.ceil(ctx.fiatAmount)))
    if (ctx.currency) params.set('fiatCurrency', ctx.currency)
  }
  return `${base}/buy/select-asset?${params}`
}

function moonpayUrl(ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  const base = config.baseUrl.replace(/\/$/, '')
  const params = new URLSearchParams({ currencyCode: 'btc', walletAddress: ctx.address })
  if (config.apiKey) params.set('apiKey', config.apiKey)
  if (ctx.fiatAmount && ctx.fiatAmount > 0) {
    params.set('baseCurrencyAmount', String(Math.ceil(ctx.fiatAmount * 100) / 100))
    if (ctx.currency) params.set('baseCurrencyCode', ctx.currency.toLowerCase())
  }
  return `${base}?${params}`
}

function strikeUrl(_ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  return config.baseUrl
}

function cashAppUrl(_ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  return config.baseUrl
}

function robosatsUrl(_ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  return config.baseUrl
}

function bisqUrl(_ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  return config.baseUrl
}

function retoswapUrl(_ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  return config.baseUrl
}

function trocadorUrl(ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  const base = config.baseUrl.replace(/\/$/, '')
  const params = new URLSearchParams({
    ticker_from: 'xmr',
    ticker_to: 'btc',
    address: ctx.address
  })
  if (ctx.sats && ctx.sats > 0) {
    params.set('amount_to', (ctx.sats / 100_000_000).toFixed(8))
  }
  return `${base}/?${params}`
}

function faucetUrl(_ctx: OnrampHandoff, config: OnrampProviderConfig): string | null {
  return config.baseUrl
}

/**
 * Typed provider registry. Toggle `config.enabled`, or set `appId` / `apiKey`,
 * without changing Wallet or Checkout screens.
 */
export const ONRAMP_PROVIDERS: readonly OnrampProvider[] = [
  {
    id: 'coinbase',
    name: 'Coinbase Onramp',
    category: 'kyc',
    networks: ['mainnet'],
    assets: ['btc'],
    feeNote: 'Card / Apple Pay · provider fees apply',
    flowNote: 'KYC buy → BTC sent to your address',
    // Opens the public buy page; with appId set it can also prefill amount + address.
    guidance: 'Opens Coinbase in your browser so you can buy BTC and send it straight to your OpenBazaar address.',
    config: {
      enabled: true,
      // Brian: Coinbase Onramp app ID (optional; without it the public buy page opens).
      appId: '',
      baseUrl: 'https://pay.coinbase.com'
    },
    buildUrl: coinbaseUrl
  },
  {
    id: 'moonpay',
    name: 'MoonPay',
    category: 'kyc',
    networks: ['mainnet'],
    assets: ['btc'],
    feeNote: 'Card / Apple Pay · provider fees apply',
    flowNote: 'KYC buy → BTC sent to your address',
    // Set apiKey in the registry for production; walletAddress is always passed when present.
    guidance: 'Opens MoonPay in your browser with your receive address ready, so bought BTC can land in this wallet.',
    config: {
      enabled: true,
      // Brian: MoonPay public key (optional; handoff still opens with walletAddress prefilled).
      apiKey: '',
      baseUrl: 'https://buy.moonpay.com'
    },
    buildUrl: moonpayUrl
  },
  {
    id: 'strike',
    name: 'Strike',
    category: 'kyc',
    networks: ['mainnet'],
    assets: ['btc', 'ln'],
    feeNote: 'Bank / card · often low fees for BTC',
    flowNote: 'KYC buy → withdraw on-chain or Lightning',
    guidance: 'Copy your address or Lightning invoice, buy on Strike, then withdraw to it.',
    config: {
      enabled: true,
      baseUrl: 'https://strike.me'
    },
    buildUrl: strikeUrl
  },
  {
    id: 'cashapp',
    name: 'Cash App',
    category: 'kyc',
    networks: ['mainnet'],
    assets: ['btc', 'ln'],
    feeNote: 'Card / balance · Cash App fees apply',
    flowNote: 'KYC buy in Cash App → send to your address',
    guidance: 'Copy your Bitcoin address, buy BTC in Cash App, then send it here.',
    config: {
      enabled: true,
      baseUrl: 'https://cash.app'
    },
    buildUrl: cashAppUrl
  },
  {
    id: 'robosats',
    name: 'RoboSats',
    category: 'privacy',
    networks: ['mainnet'],
    assets: ['btc', 'ln'],
    feeNote: 'P2P over Tor · escrow bond',
    flowNote: 'No KYC · BTC or Lightning',
    guidance: 'Open RoboSats over Tor, create a buy order, and paste your on-chain address or Lightning invoice as the payout destination.',
    config: {
      enabled: true,
      // Clearnet mirror for browsers that cannot open onions; prefer the onion in Tor Browser.
      baseUrl: 'https://unsafe.robosats.org'
    },
    buildUrl: robosatsUrl
  },
  {
    id: 'bisq',
    name: 'Bisq 2 / Bisq Easy',
    category: 'privacy',
    networks: ['mainnet'],
    assets: ['btc'],
    feeNote: 'P2P desktop app · trading fees',
    flowNote: 'No KYC · BTC via Bisq Easy',
    guidance: 'Install Bisq 2, start a Bisq Easy buy, and send the BTC to your OpenBazaar receive address.',
    config: {
      enabled: true,
      baseUrl: 'https://bisq.network/downloads/'
    },
    buildUrl: bisqUrl
  },
  {
    id: 'retoswap',
    name: 'RetoSwap / Haveno',
    category: 'privacy',
    networks: ['mainnet'],
    assets: ['xmr'],
    feeNote: 'P2P Monero desktop · trading fees',
    flowNote: 'No KYC · XMR, then swap to BTC if needed',
    guidance: 'Buy XMR in RetoSwap / Haveno with no KYC. Use Trocador (below) to swap XMR → BTC into your address.',
    config: {
      enabled: true,
      baseUrl: 'https://retoswap.com'
    },
    buildUrl: retoswapUrl
  },
  {
    id: 'trocador',
    name: 'Trocador',
    category: 'privacy',
    networks: ['mainnet'],
    assets: ['btc', 'xmr'],
    feeNote: 'Non-custodial swap aggregator · partner fees',
    flowNote: 'Swap XMR → BTC to your address',
    guidance: 'Paste your BTC address (prefilled when supported). Swap from XMR bought elsewhere.',
    config: {
      enabled: true,
      baseUrl: 'https://trocador.app'
    },
    buildUrl: trocadorUrl
  },
  {
    id: 'testnet4-faucet',
    name: 'Testnet4 faucet',
    category: 'faucet',
    networks: ['testnet4'],
    assets: ['btc'],
    feeNote: 'Free test coins · no value',
    flowNote: 'Paste your testnet4 address at the faucet',
    guidance: 'Copy your receive address, open the faucet, and request test coins.',
    config: {
      enabled: true,
      baseUrl: 'https://mempool.space/testnet4/faucet'
    },
    buildUrl: faucetUrl
  }
]

/**
 * Providers for a network. Pass `preview: true` on testnet4 to also list
 * mainnet KYC / privacy providers so the Wallet UI can be reviewed without
 * switching networks (they still open mainnet provider URLs).
 */
export function providersForNetwork(
  network: OnrampNetwork,
  category?: OnrampCategory,
  opts: { preview?: boolean } = {}
): OnrampProvider[] {
  return ONRAMP_PROVIDERS.filter(provider => {
    if (!provider.config.enabled) return false
    if (category != null && provider.category !== category) return false
    if (provider.networks.includes(network)) return true
    // Preview mainnet on-ramps while developing against testnet4.
    return !!(opts.preview && network === 'testnet4' && provider.networks.includes('mainnet'))
  })
}

/** Build the handoff URL for a provider, or null when it cannot be built. */
export function providerHandoffUrl(provider: OnrampProvider, ctx: OnrampHandoff): string | null {
  if (!provider.config.enabled) return null
  try {
    return provider.buildUrl(ctx, provider.config)
  } catch {
    return null
  }
}

export type PaymentShortfall = {
  dueSats: number
  reserveSats: number
  bufferSats: number
  neededSats: number
  /** Amount to request from an on-ramp (needed − spendable, never negative). */
  shortfallSats: number
  spendableSats: number
  /** Prefill target including a small buffer so network fee variance is covered. */
  buySats: number
}

/**
 * Exact shortfall for checkout: order due + fee reserve − spendable.
 * Returns null when the wallet can already pay (or there is nothing due).
 */
export function paymentShortfall(input: {
  network: OnrampNetwork
  dueSats: number
  spendableSats: number
  bufferSats?: number
}): PaymentShortfall | null {
  if (input.dueSats <= 0) return null
  const reserveSats = FEE_RESERVE_SATS[input.network]
  const bufferSats = input.bufferSats ?? ONRAMP_BUFFER_SATS
  const neededSats = input.dueSats + reserveSats
  if (input.spendableSats >= neededSats) return null
  const shortfallSats = neededSats - input.spendableSats
  return {
    dueSats: input.dueSats,
    reserveSats,
    bufferSats,
    neededSats,
    shortfallSats,
    spendableSats: input.spendableSats,
    buySats: shortfallSats + bufferSats
  }
}

/** Whole BTC for display / provider amount fields. */
export function satsToBtc(sats: number): number {
  return Math.max(0, sats) / 100_000_000
}

/** Estimated fiat for a sat amount, or null when no usable rate. */
export function shortfallFiatEstimate(
  sats: number,
  rate: OnrampRate | null | undefined,
  currency: OnrampCurrency
): string | null {
  const amount = satsToFiatAmount(sats, rate, currency)
  if (amount == null) return null
  return formatFiatAmount(amount, currency)
}

/** Numeric fiat amount for provider query params, or null when no usable rate. */
export function satsToFiatAmount(
  sats: number,
  rate: OnrampRate | null | undefined,
  currency: OnrampCurrency
): number | null {
  const price = rate?.currencies[currency]
  if (!price || !(sats > 0)) return null
  return Math.round(satsToBtc(sats) * price * 100) / 100
}

/** Whether the wallet balance now covers the payment (deposit watcher). */
export function depositReady(input: {
  network: OnrampNetwork
  dueSats: number
  spendableSats: number
}): boolean {
  return paymentShortfall(input) == null && input.dueSats > 0
}

/**
 * Compact-filter tip lookups fail with a "…are syncing…" message while the
 * scan is still catching up. Treat that as progress, not a hard wallet error.
 */
export function isWalletSyncInProgress(
  syncError: string | null | undefined,
  chainSyncing = false
): boolean {
  if (chainSyncing) return true
  if (!syncError) return false
  return /syncing/i.test(syncError)
}


// ---------------------------------------------------------------------------
// Hosted Card / Apple Pay -> Exact Crypto Checkout (FEATURE-FLAGGED, OFF BY DEFAULT)
// ---------------------------------------------------------------------------

/** Master app-side feature flag. Remains false until a real provider is approved. */
export const HOSTED_FIAT_CHECKOUT_ENABLED = false

export type HostedFiatPaymentState =
  | 'pending'
  | 'sent'
  | 'confirming'
  | 'paid'
  | 'underpaid'
  | 'overpaid'
  | 'expired'
  | 'late_payment'
  | 'cancelled'
  | 'failed'
  | 'refund_pending'
  | 'refunded'

export type HostedFiatCheckoutConfig = {
  /** Must be explicitly true to show hosted Card / Apple Pay exact-crypto UI. */
  enabled: boolean
  /** Gateway origin serving /api/fiat-checkout/* (e.g. http://127.0.0.1:8080). */
  gatewayOrigin: string
  /** Provider identifier ('mock' in test mode; 'none' when disabled). */
  provider: string
  /** True when backed by MockFiatProvider (UI must show Test Mode badge). */
  isMock: boolean
}

export type HostedFiatQuote = {
  quoteId: string
  provider: string
  isMock: boolean
  fiatCurrency: OnrampCurrency
  currencyScale: number
  fiatSubtotalMinor: number
  providerFeeMinor: number
  networkFeeMinor: number
  fiatTotalMinor: number
  exactCryptoSats: number
  destinationAddress: string
  rail: 'btc'
  lockedRate: number
  createdAt: number
  expiresAt: number
  feeBreakdownNote: string
}

export type HostedFiatSession = {
  sessionId: string
  providerSessionId: string
  provider: string
  isMock: boolean
  orderToken: string
  state: HostedFiatPaymentState
  stateLabel: string
  hostedUrl: string
  returnUrl: string
  cancelUrl: string
  quote: HostedFiatQuote
  receivedSats: number
  shortfallSats: number
  excessSats: number
  txid: string | null
  confirmations: number
  failureReason: string | null
  refundId: string | null
  refundedFiatMinor: number
  privacyDisclosure: string
}

export const DEFAULT_HOSTED_FIAT_CONFIG: HostedFiatCheckoutConfig = {
  enabled: HOSTED_FIAT_CHECKOUT_ENABLED,
  gatewayOrigin: '',
  provider: 'none',
  isMock: false
}

export function formatHostedFiatMinor(amountMinor: number, currency: OnrampCurrency): string {
  const scale = currency === 'JPY' ? 1 : 100
  const major = amountMinor / scale
  return `${formatFiatAmount(major, currency)} ${currency}`
}

export function hostedFiatStatusCopy(
  state: HostedFiatPaymentState,
  details?: { shortfallSats?: number; excessSats?: number; failureReason?: string | null }
): { tone: 'neutral' | 'positive' | 'warning' | 'danger'; summary: string } {
  switch (state) {
    case 'pending':
      return { tone: 'neutral', summary: 'Quote locked. Complete card or Apple Pay checkout to settle exact BTC.' }
    case 'sent':
      return { tone: 'neutral', summary: 'Card charged and exact BTC broadcast to the seller address.' }
    case 'confirming':
      return { tone: 'neutral', summary: 'Bitcoin transaction seen on-chain; awaiting confirmations.' }
    case 'paid':
      return { tone: 'positive', summary: 'Paid — exact crypto amount confirmed to the seller.' }
    case 'underpaid': {
      const short = details?.shortfallSats ?? 0
      return {
        tone: 'warning',
        summary:
          short > 0
            ? `Underpaid by ${short.toLocaleString()} sats. Top up the remainder or request a refund.`
            : 'Underpaid. Top up the remainder or request a refund.'
      }
    }
    case 'overpaid': {
      const excess = details?.excessSats ?? 0
      return {
        tone: 'positive',
        summary:
          excess > 0
            ? `Order paid (overpaid by ${excess.toLocaleString()} sats). Excess refund available.`
            : 'Order paid (overpaid). Excess refund available.'
      }
    }
    case 'expired':
      return { tone: 'warning', summary: 'Fiat quote expired. Lock a fresh quote to try again.' }
    case 'late_payment':
      return { tone: 'warning', summary: 'Payment arrived after quote expiry. Request a fiat refund.' }
    case 'cancelled':
      return { tone: 'neutral', summary: 'Card checkout was cancelled. Retry or pay directly with crypto.' }
    case 'failed':
      return {
        tone: 'danger',
        summary: details?.failureReason || 'Card payment failed. Retry or pay directly with crypto.'
      }
    case 'refund_pending':
      return { tone: 'neutral', summary: 'Fiat refund requested and pending with the provider.' }
    case 'refunded':
      return { tone: 'positive', summary: 'Fiat payment refunded.' }
  }
}

export async function fetchHostedFiatQuote(
  config: HostedFiatCheckoutConfig,
  orderToken: string,
  currency?: OnrampCurrency,
  fetchImpl: typeof fetch = fetch
): Promise<HostedFiatQuote> {
  if (!config.enabled || !config.gatewayOrigin) {
    throw new Error('Hosted fiat checkout is disabled.')
  }
  const base = config.gatewayOrigin.replace(/\/$/, '')
  const res = await fetchImpl(`${base}/api/fiat-checkout/quote`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
    body: JSON.stringify({ orderToken, currency })
  })
  const data = (await res.json()) as HostedFiatQuote & { error?: string }
  if (!res.ok) {
    throw new Error(data.error || `Quote request failed (${res.status})`)
  }
  return data
}

export async function createHostedFiatSession(
  config: HostedFiatCheckoutConfig,
  orderToken: string,
  currency?: OnrampCurrency,
  fetchImpl: typeof fetch = fetch
): Promise<HostedFiatSession> {
  if (!config.enabled || !config.gatewayOrigin) {
    throw new Error('Hosted fiat checkout is disabled.')
  }
  const base = config.gatewayOrigin.replace(/\/$/, '')
  const res = await fetchImpl(`${base}/api/fiat-checkout/session`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', Accept: 'application/json' },
    body: JSON.stringify({ orderToken, currency })
  })
  const data = (await res.json()) as HostedFiatSession & { error?: string }
  if (!res.ok) {
    throw new Error(data.error || `Session request failed (${res.status})`)
  }
  return data
}
