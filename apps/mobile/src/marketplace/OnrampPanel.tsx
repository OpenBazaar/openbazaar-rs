import { useEffect, useRef, useState } from 'react'
import type { CurrencyCode, NetworkName } from '../catalog'
import { createLnReceiveInvoice, type LnReceiveInvoice, type LnStatus } from '../lightning'
import {
  CARD_PRIVACY_DISCLOSURE,
  EXTERNAL_ONRAMP_NOTE,
  depositReady,
  paymentShortfall,
  providerHandoffUrl,
  providersForNetwork,
  satsToFiatAmount,
  shortfallFiatEstimate,
  type OnrampCategory,
  formatHostedFiatMinor,
  type HostedFiatCheckoutConfig,
  type HostedFiatQuote,
  type OnrampProvider,
  type PaymentShortfall
} from '../onramp'
import { openExternalUrl } from '../openExternal'
import type { CoinRate } from '../walletFiat'
import { bitcoinAmount } from '../nodeWallet'
import { CopyPaymentValue, PaymentQr, usePairedNode } from './NodePayments'

type ReceiveMode = 'onchain' | 'lightning'

type Props = {
  network: NetworkName
  address: string | null
  /** When true, Lightning receive (invoice) is offered. */
  lightning?: LnStatus | null
  currency: CurrencyCode
  btcRate?: CoinRate | null
  /** Prefill buy amount in sats (checkout shortfall). */
  targetSats?: number | null
  /** Compact checkout variant with deposit watcher. */
  mode?: 'wallet' | 'checkout'
  /** Live spendable balance for the deposit watcher. */
  spendableSats?: number
  dueSats?: number
  onFreshAddress?: () => void
  onReadyToPay?: () => void
  onRefreshWallet?: () => Promise<void> | void
  /** Increment to start deposit watching from an external copy/receive action. */
  watchSignal?: number
  /** Feature-flagged hosted Card / Apple Pay -> exact crypto checkout (OFF by default). */
  hostedFiatCheckout?: HostedFiatCheckoutConfig | null
  /** Locked quote preview when hostedFiatCheckout.enabled is true. */
  hostedFiatQuote?: HostedFiatQuote | null
  /** Callback to launch hosted Card / Apple Pay checkout when enabled. */
  onStartHostedFiatCheckout?: () => void
}

function ProviderCard({
  provider,
  address,
  invoice,
  fiatAmount,
  sats,
  currency,
  onOpen
}: {
  provider: OnrampProvider
  address: string
  invoice: string | null
  fiatAmount: number | null
  sats: number | null
  currency: CurrencyCode
  onOpen: (provider: OnrampProvider, url: string) => void
}) {
  const url = providerHandoffUrl(provider, {
    address,
    invoice,
    fiatAmount,
    sats,
    currency
  })
  return (
    <article className='ob-onramp-provider' data-provider={provider.id}>
      <header>
        <strong>{provider.name}</strong>
        <span>{provider.feeNote}</span>
      </header>
      <p>{provider.flowNote}</p>
      <p className='ob-onramp-guidance'>{provider.guidance}</p>
      <div className='ob-onramp-provider-actions'>
        {url ? (
          <button
            type='button'
            className='ob-secondary'
            data-crawl='skip'
            onClick={() => onOpen(provider, url)}
          >
            Open {provider.name} ↗
          </button>
        ) : (
          <p className='ob-onramp-note'>
            Open this provider in your browser, then paste your OpenBazaar receive address there.
          </p>
        )}
      </div>
    </article>
  )
}

export function OnrampPanel({
  network,
  address,
  lightning,
  currency,
  btcRate,
  targetSats = null,
  mode = 'wallet',
  spendableSats = 0,
  dueSats = 0,
  onFreshAddress,
  onReadyToPay,
  onRefreshWallet,
  watchSignal = 0,
  hostedFiatCheckout = null,
  hostedFiatQuote = null,
  onStartHostedFiatCheckout
}: Props) {
  const [tab, setTab] = useState<OnrampCategory>(network === 'testnet4' ? 'faucet' : 'kyc')
  const [receiveMode, setReceiveMode] = useState<ReceiveMode>('onchain')
  const [amountSats, setAmountSats] = useState(targetSats && targetSats > 0 ? String(targetSats) : '')
  const [invoice, setInvoice] = useState<LnReceiveInvoice | null>(null)
  const [busy, setBusy] = useState(false)
  const [opening, setOpening] = useState('')
  const [error, setError] = useState('')
  // Start watching only after the buyer opens a provider, copies the address, or checks manually.
  const [watching, setWatching] = useState(false)
  const readySent = useRef(false)

  const { network: nodeNetwork } = usePairedNode()
  const coins = nodeNetwork.data?.coins
  const bitcoinOn = coins?.bitcoin !== false
  const lnAvailable =
    bitcoinOn &&
    coins?.lightning !== false &&
    !!lightning?.enabled &&
    !!lightning.running &&
    !lightning.blocked &&
    (network === 'mainnet' ? lightning.network === 'bitcoin' : true)

  const shortfall: PaymentShortfall | null =
    mode === 'checkout' && dueSats > 0
      ? paymentShortfall({ network, dueSats, spendableSats })
      : null

  const parsedSats = (() => {
    const n = Number(amountSats.replace(/,/g, ''))
    return Number.isFinite(n) && n > 0 ? Math.floor(n) : null
  })()
  const effectiveSats = parsedSats ?? targetSats ?? shortfall?.buySats ?? null
  const shortfallFiat = shortfall ? shortfallFiatEstimate(shortfall.shortfallSats, btcRate, currency) : null
  const recommendedFiat = shortfall ? shortfallFiatEstimate(shortfall.buySats, btcRate, currency) : null
  const handoffFiat = effectiveSats ? satsToFiatAmount(effectiveSats, btcRate, currency) : null

  useEffect(() => {
    if (network === 'testnet4') setTab('faucet')
    else if (tab === 'faucet') setTab('kyc')
  }, [network]) // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (targetSats && targetSats > 0) setAmountSats(String(targetSats))
  }, [targetSats])

  useEffect(() => {
    if (watchSignal > 0) setWatching(true)
  }, [watchSignal])

  function beginWatching() {
    setWatching(true)
  }

  // Live deposit watcher: poll the local wallet until spendable covers the due (checkout)
  // or until the buyer stops watching (wallet).
  useEffect(() => {
    if (!watching) return
    if (mode === 'checkout') {
      if (dueSats <= 0) return
      if (depositReady({ network, dueSats, spendableSats })) {
        if (!readySent.current) {
          readySent.current = true
          setWatching(false)
          onReadyToPay?.()
        }
        return
      }
      readySent.current = false
    }
    const id = window.setInterval(() => {
      void onRefreshWallet?.()
    }, 5_000)
    return () => window.clearInterval(id)
  }, [mode, watching, network, dueSats, spendableSats, onRefreshWallet, onReadyToPay])

  const providers = providersForNetwork(
    network,
    tab === 'faucet' ? 'faucet' : tab,
    { preview: network === 'testnet4' && tab !== 'faucet' }
  )

  async function openProvider(provider: OnrampProvider, url: string) {
    setError('')
    setOpening(provider.id)
    try {
      await openExternalUrl(url)
      beginWatching()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'The provider could not be opened.')
    } finally {
      setOpening('')
    }
  }

  async function makeInvoice() {
    if (!lnAvailable || busy || !effectiveSats) return
    setBusy(true)
    setError('')
    try {
      setInvoice(await createLnReceiveInvoice(effectiveSats, 'OpenBazaar wallet receive'))
      setReceiveMode('lightning')
    } catch (e) {
      setError(e instanceof Error ? e.message : 'A Lightning invoice could not be created.')
    } finally {
      setBusy(false)
    }
  }

  if (!bitcoinOn) return null

  if (!address) {
    return (
      <section className='ob-onramp' aria-label='Add funds'>
        <p className='ob-wallet-note'>A receive address is needed before you can buy crypto into this wallet.</p>
      </section>
    )
  }

  const title = mode === 'checkout' ? 'Add funds with card / bank' : 'Add funds / Buy crypto'
  const showKycTabs = network === 'mainnet'
  const showFaucet = network === 'testnet4'
  const showWatching = watching && (mode === 'wallet' || !!shortfall)
  const showReady = mode === 'checkout' && !shortfall && dueSats > 0

  return (
    <section className={`ob-onramp${mode === 'checkout' ? ' is-checkout' : ''}`} aria-label={title}>
      {hostedFiatCheckout?.enabled && hostedFiatQuote ? (
        <div
          className="onramp-card"
          data-testid="hosted-fiat-checkout-panel"
          style={{ border: '1px solid var(--ob-border)', borderRadius: 12, padding: 14, marginBottom: 12 }}
        >
          {hostedFiatCheckout.isMock ? (
            <div style={{ fontSize: 12, fontWeight: 600, color: '#b45309', marginBottom: 6 }}>
              Mock Test Mode — No Real Charge
            </div>
          ) : null}
          <div style={{ fontWeight: 600, marginBottom: 4 }}>
            Pay by Card / Apple Pay (Exact Crypto)
          </div>
          <div style={{ fontSize: 13, opacity: 0.85, marginBottom: 8 }}>
            All-in total:{' '}
            <strong>
              {formatHostedFiatMinor(hostedFiatQuote.fiatTotalMinor, hostedFiatQuote.fiatCurrency)}
            </strong>{' '}
            (delivers exact {hostedFiatQuote.exactCryptoSats.toLocaleString()} sats to the seller)
          </div>
          {onStartHostedFiatCheckout ? (
            <button
              type="button"
              className="btn primary"
              onClick={onStartHostedFiatCheckout}
            >
              {hostedFiatCheckout.isMock
                ? 'Pay with Card / Apple Pay (Mock Test Mode)'
                : 'Pay with Card / Apple Pay'}
            </button>
          ) : null}
          <div style={{ fontSize: 12, opacity: 0.75, marginTop: 8 }}>
            {CARD_PRIVACY_DISCLOSURE}
          </div>
        </div>
      ) : null}
      {mode === 'wallet' && <h3>{title}</h3>}
      {mode === 'checkout' && shortfall && (
        <div className='ob-onramp-shortfall' role='status'>
          <p>
            Short by <strong>{shortfall.shortfallSats.toLocaleString('en-US')} sats</strong>
            {' '}({bitcoinAmount(shortfall.shortfallSats)} BTC)
            {shortfallFiat ? <> · about {shortfallFiat}</> : null}.
          </p>
          <p className='ob-onramp-note'>
            Recommended buy: <strong>{shortfall.buySats.toLocaleString('en-US')} sats</strong>
            {recommendedFiat ? <> · about {recommendedFiat}</> : null}
            {' '}(includes small fee buffer).
          </p>
        </div>
      )}

      {/* Checkout shows destination + QR; Wallet already has the receive address above. */}
      {(mode === 'checkout' || lnAvailable) && (
        <div className='ob-onramp-destination'>
          {lnAvailable && (
            <div className='ob-onramp-receive-modes' role='group' aria-label='Receive method'>
              <button
                type='button'
                aria-pressed={receiveMode === 'onchain'}
                className={receiveMode === 'onchain' ? 'is-active' : ''}
                onClick={() => setReceiveMode('onchain')}
              >
                On-chain BTC
              </button>
              <button
                type='button'
                aria-pressed={receiveMode === 'lightning'}
                className={receiveMode === 'lightning' ? 'is-active' : ''}
                onClick={() => setReceiveMode('lightning')}
              >
                Lightning invoice
              </button>
            </div>
          )}

          {receiveMode === 'onchain' && mode === 'checkout' ? (
            <div className='ob-onramp-receive'>
              <CopyPaymentValue label='Receive address' value={address} button onCopied={beginWatching} />
              <PaymentQr
                value={`bitcoin:${address}${effectiveSats ? `?amount=${bitcoinAmount(effectiveSats)}` : ''}`}
              />
              {onFreshAddress && (
                <div className='ob-wallet-receive-actions'>
                  <button type='button' className='ob-text-link' onClick={onFreshAddress}>
                    New address
                  </button>
                </div>
              )}
            </div>
          ) : null}

          {receiveMode === 'lightning' ? (
            <div className='ob-onramp-receive'>
              <label className='ob-field'>
                Amount (sats)
                <input
                  type='text'
                  inputMode='numeric'
                  value={amountSats}
                  onChange={event => setAmountSats(event.target.value)}
                  placeholder='e.g. 50000'
                  aria-label='Lightning invoice amount in sats'
                />
              </label>
              <div className='ob-wallet-receive-actions'>
                <button type='button' className='ob-secondary' disabled={busy || !effectiveSats} onClick={() => void makeInvoice()}>
                  {busy ? 'Creating invoice…' : invoice ? 'Refresh invoice' : 'Create Lightning invoice'}
                </button>
              </div>
              {invoice && (
                <>
                  <CopyPaymentValue label='Lightning invoice' value={invoice.invoice} button onCopied={beginWatching} />
                  <PaymentQr value={invoice.uri} label='Lightning invoice QR code' />
                  <p className='ob-onramp-note'>
                    Expires {new Date(invoice.expiresAt * 1000).toLocaleString(undefined, { dateStyle: 'short', timeStyle: 'short' })}
                    {invoice.jit ? ' · may open a JIT channel via the LSP' : ''}
                  </p>
                </>
              )}
            </div>
          ) : null}
        </div>
      )}

      {(showKycTabs || showFaucet) && (
        <div className='ob-onramp-tabs' role='tablist' aria-label='Funding method'>
          {showKycTabs && (
            <>
              <button
                type='button'
                role='tab'
                aria-selected={tab === 'kyc'}
                className={tab === 'kyc' ? 'is-active' : ''}
                onClick={() => setTab('kyc')}
              >
                Card / Apple Pay (KYC)
              </button>
              <button
                type='button'
                role='tab'
                aria-selected={tab === 'privacy'}
                className={tab === 'privacy' ? 'is-active' : ''}
                onClick={() => setTab('privacy')}
              >
                Privacy / No KYC
              </button>
            </>
          )}
          {showFaucet && (
            <button
              type='button'
              role='tab'
              aria-selected={tab === 'faucet'}
              className={tab === 'faucet' ? 'is-active' : ''}
              onClick={() => setTab('faucet')}
            >
              Testnet4 faucet
            </button>
          )}
          {/* Keep KYC/privacy previewable on testnet when developing the UI */}
          {showFaucet && (
            <>
              <button
                type='button'
                role='tab'
                aria-selected={tab === 'kyc'}
                className={tab === 'kyc' ? 'is-active' : ''}
                onClick={() => setTab('kyc')}
              >
                Card (preview)
              </button>
              <button
                type='button'
                role='tab'
                aria-selected={tab === 'privacy'}
                className={tab === 'privacy' ? 'is-active' : ''}
                onClick={() => setTab('privacy')}
              >
                Privacy (preview)
              </button>
            </>
          )}
        </div>
      )}

      {tab === 'kyc' && (
        <p className='ob-onramp-disclosure' role='note'>
          {CARD_PRIVACY_DISCLOSURE}
        </p>
      )}
      {tab === 'privacy' && (
        <p className='ob-onramp-disclosure' role='note'>
          These options avoid card KYC. Prefer Tor Browser for RoboSats. OpenBazaar still never holds your coins.
        </p>
      )}

      <div className='ob-onramp-providers' role='list'>
        {providers.map(provider => (
          <ProviderCard
            key={provider.id}
            provider={provider}
            address={address}
            invoice={invoice?.invoice ?? null}
            fiatAmount={handoffFiat}
            sats={effectiveSats}
            currency={currency}
            onOpen={(p, url) => void openProvider(p, url)}
          />
        ))}
        {providers.length === 0 && <p className='ob-wallet-empty'>No providers are enabled for this network.</p>}
      </div>

      {opening && <p className='ob-onramp-note' role='status'>Opening {opening}…</p>}
      {error && <p className='ob-form-error' role='alert'>{error}</p>}
      <p className='ob-onramp-note'>{EXTERNAL_ONRAMP_NOTE}</p>

      {showWatching ? (
        <p className='ob-onramp-watching' role='status'>
          Waiting for deposit to arrive… Refreshing your local wallet balance.
        </p>
      ) : (
        <div className='ob-onramp-watch-idle'>
          <p className='ob-onramp-note'>
            After you buy, this page can watch your wallet for the deposit.
          </p>
          <button type='button' className='ob-text-link' onClick={beginWatching}>
            Check for deposit
          </button>
        </div>
      )}
      {showReady && (
        <p className='ob-onramp-ready' role='status'>
          Funds arrived. You can pay this order from your node wallet.
        </p>
      )}
    </section>
  )
}

/** Checkout shortfall bridge: exact shortfall + on-ramp handoff + deposit watcher. */
export function CheckoutOnrampBridge({
  network,
  address,
  dueSats,
  spendableSats,
  currency,
  btcRate,
  lightning,
  onFreshAddress,
  onRefreshWallet,
  onReadyToPay
}: {
  network: NetworkName
  address: string | null
  dueSats: number
  spendableSats: number
  currency: CurrencyCode
  btcRate?: CoinRate | null
  lightning?: LnStatus | null
  onFreshAddress?: () => void
  onRefreshWallet?: () => Promise<void> | void
  onReadyToPay?: () => void
}) {
  const { network: nodeNetwork } = usePairedNode()
  const shortfall = paymentShortfall({ network, dueSats, spendableSats })
  const [open, setOpen] = useState(false)
  if (nodeNetwork.data?.coins?.bitcoin === false) return null
  if (!shortfall) return null
  const fiat = shortfallFiatEstimate(shortfall.shortfallSats, btcRate, currency)
  const recommendedFiat = shortfallFiatEstimate(shortfall.buySats, btcRate, currency)
  return (
    <div className='ob-checkout-onramp'>
      <p className='ob-pay-note is-blocking'>
        Short by <strong>{shortfall.shortfallSats.toLocaleString('en-US')} sats</strong>
        {' '}({bitcoinAmount(shortfall.shortfallSats)} BTC)
        {fiat ? <> · about {fiat}</> : null}.
        {' '}Recommended buy: {shortfall.buySats.toLocaleString('en-US')} sats
        {recommendedFiat ? <> · about {recommendedFiat}</> : null}
        {' '}(includes small fee buffer).
      </p>
      {!open ? (
        <button type='button' className='ob-secondary' onClick={() => setOpen(true)}>
          Add funds with card / bank
        </button>
      ) : (
        <OnrampPanel
          mode='checkout'
          network={network}
          address={address}
          lightning={lightning}
          currency={currency}
          btcRate={btcRate}
          targetSats={shortfall.buySats}
          spendableSats={spendableSats}
          dueSats={dueSats}
          onFreshAddress={onFreshAddress}
          onRefreshWallet={onRefreshWallet}
          onReadyToPay={onReadyToPay}
        />
      )}
    </div>
  )
}
