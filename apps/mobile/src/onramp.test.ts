import assert from 'node:assert/strict'
import { test } from 'node:test'

import { FEE_RESERVE_SATS } from './paymentStatus.ts'
import {
  CARD_PRIVACY_DISCLOSURE,
  ONRAMP_BUFFER_SATS,
  ONRAMP_PROVIDERS,
  depositReady,
  isWalletSyncInProgress,
  paymentShortfall,
  providerHandoffUrl,
  providersForNetwork,
  satsToBtc,
  satsToFiatAmount,
  shortfallFiatEstimate
} from './onramp.ts'
import { isExternalHttpUrl } from './openExternal.ts'

const rate = {
  currencies: { USD: 100_000, EUR: 90_000, GBP: 80_000, JPY: 15_000_000 },
  asOf: Date.now(),
  fixed: false
}

test('shortfall is null when spendable covers due plus reserve', () => {
  const reserve = FEE_RESERVE_SATS.mainnet
  assert.equal(
    paymentShortfall({ network: 'mainnet', dueSats: 50_000, spendableSats: 50_000 + reserve }),
    null
  )
})

test('shortfall counts due, reserve, and buy buffer', () => {
  const due = 40_000
  const spendable = 10_000
  const result = paymentShortfall({ network: 'mainnet', dueSats: due, spendableSats: spendable })
  assert.ok(result)
  assert.equal(result.reserveSats, FEE_RESERVE_SATS.mainnet)
  assert.equal(result.neededSats, due + FEE_RESERVE_SATS.mainnet)
  assert.equal(result.shortfallSats, result.neededSats - spendable)
  assert.equal(result.buySats, result.shortfallSats + ONRAMP_BUFFER_SATS)
})

test('testnet4 uses the smaller fee reserve', () => {
  const result = paymentShortfall({ network: 'testnet4', dueSats: 2_400, spendableSats: 0 })
  assert.ok(result)
  assert.equal(result.reserveSats, FEE_RESERVE_SATS.testnet4)
  assert.equal(result.shortfallSats, 2_400 + FEE_RESERVE_SATS.testnet4)
})

test('nothing due yields no shortfall', () => {
  assert.equal(paymentShortfall({ network: 'mainnet', dueSats: 0, spendableSats: 0 }), null)
})

test('depositReady mirrors shortfall clearance', () => {
  assert.equal(depositReady({ network: 'testnet4', dueSats: 1_000, spendableSats: 0 }), false)
  assert.equal(
    depositReady({
      network: 'testnet4',
      dueSats: 1_000,
      spendableSats: 1_000 + FEE_RESERVE_SATS.testnet4
    }),
    true
  )
  assert.equal(depositReady({ network: 'testnet4', dueSats: 0, spendableSats: 10_000 }), false)
})

test('mainnet shows KYC and privacy providers; testnet4 shows the faucet', () => {
  const mainnet = providersForNetwork('mainnet')
  assert.ok(mainnet.some(p => p.id === 'coinbase'))
  assert.ok(mainnet.some(p => p.id === 'moonpay'))
  assert.ok(mainnet.some(p => p.id === 'robosats'))
  assert.ok(mainnet.some(p => p.id === 'trocador'))
  assert.ok(!mainnet.some(p => p.id === 'testnet4-faucet'))

  const testnet = providersForNetwork('testnet4')
  assert.deepEqual(
    testnet.map(p => p.id),
    ['testnet4-faucet']
  )
  assert.equal(providersForNetwork('mainnet', 'kyc').every(p => p.category === 'kyc'), true)
  assert.equal(providersForNetwork('mainnet', 'privacy').every(p => p.category === 'privacy'), true)

  const preview = providersForNetwork('testnet4', 'kyc', { preview: true })
  assert.ok(preview.some(p => p.id === 'coinbase'))
  assert.ok(!preview.some(p => p.id === 'testnet4-faucet'))
})

test('MoonPay URL prefills address and fiat amount', () => {
  const moonpay = ONRAMP_PROVIDERS.find(p => p.id === 'moonpay')!
  const url = providerHandoffUrl(moonpay, {
    address: 'bc1qexample',
    fiatAmount: 25.5,
    currency: 'USD'
  })
  assert.ok(url)
  const parsed = new URL(url!)
  assert.equal(parsed.origin, 'https://buy.moonpay.com')
  assert.equal(parsed.searchParams.get('walletAddress'), 'bc1qexample')
  assert.equal(parsed.searchParams.get('currencyCode'), 'btc')
  assert.equal(parsed.searchParams.get('baseCurrencyAmount'), '25.5')
  assert.equal(parsed.searchParams.get('baseCurrencyCode'), 'usd')
})

test('Coinbase without appId opens the public buy page', () => {
  const coinbase = ONRAMP_PROVIDERS.find(p => p.id === 'coinbase')!
  const url = providerHandoffUrl(coinbase, { address: 'bc1qexample', fiatAmount: 50 })
  assert.equal(url, 'https://pay.coinbase.com/buy/bitcoin')
})

test('Coinbase with appId prefills destination wallet', () => {
  const coinbase = ONRAMP_PROVIDERS.find(p => p.id === 'coinbase')!
  const withKey = { ...coinbase, config: { ...coinbase.config, appId: 'test-app' } }
  const url = providerHandoffUrl(withKey, { address: 'bc1qdest', fiatAmount: 40, currency: 'USD' })
  assert.ok(url?.includes('appId=test-app'))
  assert.ok(url?.includes('destinationWallets='))
  assert.ok(decodeURIComponent(url!).includes('bc1qdest'))
})

test('Trocador prefills BTC address and optional amount', () => {
  const trocador = ONRAMP_PROVIDERS.find(p => p.id === 'trocador')!
  const url = providerHandoffUrl(trocador, { address: 'bc1qswap', sats: 150_000 })
  assert.ok(url)
  const parsed = new URL(url!)
  assert.equal(parsed.searchParams.get('address'), 'bc1qswap')
  assert.equal(parsed.searchParams.get('ticker_to'), 'btc')
  assert.equal(parsed.searchParams.get('amount_to'), '0.00150000')
})

test('faucet URL is the mempool testnet4 faucet', () => {
  const faucet = ONRAMP_PROVIDERS.find(p => p.id === 'testnet4-faucet')!
  assert.equal(
    providerHandoffUrl(faucet, { address: 'tb1qtest' }),
    'https://mempool.space/testnet4/faucet'
  )
})

test('fiat helpers convert sats with a usable rate', () => {
  assert.equal(satsToBtc(50_000_000), 0.5)
  assert.equal(satsToFiatAmount(50_000_000, rate, 'USD'), 50_000)
  assert.equal(shortfallFiatEstimate(50_000_000, rate, 'USD'), '$50,000.00')
  assert.equal(satsToFiatAmount(1, null, 'USD'), null)
})

test('card privacy disclosure is plain language', () => {
  assert.match(CARD_PRIVACY_DISCLOSURE, /clearnet/i)
  assert.match(CARD_PRIVACY_DISCLOSURE, /identity/i)
  assert.match(CARD_PRIVACY_DISCLOSURE, /never holds/i)
})

test('buyer-facing provider guidance has no developer notes', () => {
  for (const provider of ONRAMP_PROVIDERS) {
    assert.doesNotMatch(provider.guidance, /app ID|public key|registry|configured/i, provider.id)
  }
  const coinbase = ONRAMP_PROVIDERS.find(p => p.id === 'coinbase')!
  const moonpay = ONRAMP_PROVIDERS.find(p => p.id === 'moonpay')!
  assert.match(coinbase.guidance, /browser/i)
  assert.match(moonpay.guidance, /browser/i)
})

test('isWalletSyncInProgress treats compact-filter sync as progress', () => {
  assert.equal(isWalletSyncInProgress(null), false)
  assert.equal(isWalletSyncInProgress('connection timed out'), false)
  assert.equal(
    isWalletSyncInProgress('compact block filters are syncing (checked through block 120)'),
    true
  )
  assert.equal(isWalletSyncInProgress(null, true), true)
})

test('external URL guard accepts only http(s)', () => {
  assert.equal(isExternalHttpUrl('https://buy.moonpay.com'), true)
  assert.equal(isExternalHttpUrl('http://127.0.0.1/'), true)
  assert.equal(isExternalHttpUrl('javascript:alert(1)'), false)
  assert.equal(isExternalHttpUrl('data:text/html,hi'), false)
  assert.equal(isExternalHttpUrl(''), false)
})

test('every enabled provider builds an http(s) URL', () => {
  for (const provider of ONRAMP_PROVIDERS.filter(p => p.config.enabled)) {
    const url = providerHandoffUrl(provider, { address: 'bc1qtestaddress', sats: 10_000, fiatAmount: 20 })
    assert.ok(url, provider.id)
    assert.equal(isExternalHttpUrl(url!), true, provider.id)
  }
})

import {
  DEFAULT_HOSTED_FIAT_CONFIG,
  HOSTED_FIAT_CHECKOUT_ENABLED,
  createHostedFiatSession,
  fetchHostedFiatQuote,
  formatHostedFiatMinor,
  hostedFiatStatusCopy
} from './onramp.ts'

test('hosted fiat checkout is disabled by default', async () => {
  assert.equal(HOSTED_FIAT_CHECKOUT_ENABLED, false)
  assert.equal(DEFAULT_HOSTED_FIAT_CONFIG.enabled, false)
  await assert.rejects(
    () => fetchHostedFiatQuote(DEFAULT_HOSTED_FIAT_CONFIG, 'tok_1'),
    /disabled/i
  )
  await assert.rejects(
    () => createHostedFiatSession(DEFAULT_HOSTED_FIAT_CONFIG, 'tok_1'),
    /disabled/i
  )
})

test('formatHostedFiatMinor formats USD, EUR, GBP, and JPY accurately', () => {
  assert.equal(formatHostedFiatMinor(5000, 'USD'), '$50.00 USD')
  assert.equal(formatHostedFiatMinor(4650, 'EUR'), '€46.50 EUR')
  assert.equal(formatHostedFiatMinor(3999, 'GBP'), '£39.99 GBP')
  assert.equal(formatHostedFiatMinor(7500, 'JPY'), '¥7,500 JPY')
})

test('hostedFiatStatusCopy covers underpaid, overpaid, expiry, failure, and refund states', () => {
  assert.equal(hostedFiatStatusCopy('paid').tone, 'positive')
  assert.match(hostedFiatStatusCopy('underpaid', { shortfallSats: 12000 }).summary, /12,000 sats/)
  assert.match(hostedFiatStatusCopy('overpaid', { excessSats: 3500 }).summary, /3,500 sats/)
  assert.equal(hostedFiatStatusCopy('expired').tone, 'warning')
  assert.equal(hostedFiatStatusCopy('late_payment').tone, 'warning')
  assert.equal(hostedFiatStatusCopy('failed', { failureReason: 'Card declined' }).summary, 'Card declined')
  assert.equal(hostedFiatStatusCopy('refunded').tone, 'positive')
})
