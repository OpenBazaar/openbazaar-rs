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
  type OnrampProvider,
  type PaymentShortfall
} from '../onramp'
import { openExternalUrl } from '../openExternal'
import type { CoinRate } from '../walletFiat'
import { bitcoinAmount } from '../nodeWallet'
import { CopyPaymentValue, PaymentQr } from './NodePayments'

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
          <p className='ob-onramp-note'>Configure this provider’s key in the on-ramp registry to enable a direct handoff.</p>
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
  onRefreshWallet
}: Props) {
  const [tab, setTab] = useState<OnrampCategory>(network === 'testnet4' ? 'faucet' : 'kyc')
  const [receiveMode, setReceiveMode] = useState<ReceiveMode>('onchain')
  const [amountSats, setAmountSats] = useState(targetSats && targetSats > 0 ? String(targetSats) : '')
  const [invoice, setInvoice] = useState<LnReceiveInvoice | null>(null)
  const [busy, setBusy] = useState(false)
  const [opening, setOpening] = useState('')
  const [error, setError] = useState('')
  const [watching, setWatching] = useState(mode === 'checkout')
  const readySent = useRef(false)

  const lnAvailable =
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
  const fiatHint = effectiveSats ? shortfallFiatEstimate(effectiveSats, btcRate, currency) : null

  useEffect(() => {
    if (network === 'testnet4') setTab('faucet')
    else if (tab === 'faucet') setTab('kyc')
  }, [network]) // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (targetSats && targetSats > 0) setAmountSats(String(targetSats))
  }, [targetSats])

  // Live deposit watcher: poll the local wallet until spendable covers the due.
  useEffect(() => {
    if (mode !== 'checkout' || !watching || dueSats <= 0) return
    if (depositReady({ network, dueSats, spendableSats })) {
      if (!readySent.current) {
        readySent.current = true
        setWatching(false)
        onReadyToPay?.()
      }
      return
    }
    readySent.current = false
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
      if (mode === 'checkout') setWatching(true)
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

  return (
    <section className={`ob-onramp${mode === 'checkout' ? ' is-checkout' : ''}`} aria-label={title}>
      {mode === 'wallet' && <h3>{title}</h3>}
      {mode === 'checkout' && shortfall && (
        <div className='ob-onramp-shortfall' role='status'>
          <p>
            You need <strong>{shortfall.shortfallSats.toLocaleString('en-US')} sats</strong>
            {' '}({bitcoinAmount(shortfall.shortfallSats)} BTC)
            {fiatHint ? <> · about {fiatHint}</> : null} more, including network fee reserve.
          </p>
          <p className='ob-onramp-note'>
            Buy about {shortfall.buySats.toLocaleString('en-US')} sats so a small fee buffer is covered.
          </p>
        </div>
      )}

      {/* Checkout shows destination + QR; Wallet already has the receive address above. */}
      {(mode === 'checkout' || lnAvailable) && (
        <div className='ob-onramp-destination'>
          {lnAvailable && (
            <div className='ob-onramp-receive-modes' role='tablist' aria-label='Receive method'>
              <button
                type='button'
                role='tab'
                aria-selected={receiveMode === 'onchain'}
                className={receiveMode === 'onchain' ? 'is-active' : ''}
                onClick={() => setReceiveMode('onchain')}
              >
                On-chain BTC
              </button>
              <button
                type='button'
                role='tab'
                aria-selected={receiveMode === 'lightning'}
                className={receiveMode === 'lightning' ? 'is-active' : ''}
                onClick={() => setReceiveMode('lightning')}
              >
                Lightning
              </button>
            </div>
          )}

          {receiveMode === 'onchain' && mode === 'checkout' ? (
            <div className='ob-onramp-receive'>
              <CopyPaymentValue label='Receive address' value={address} button />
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
                  <CopyPaymentValue label='Lightning invoice' value={invoice.invoice} button />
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
            fiatAmount={effectiveSats ? satsToFiatAmount(effectiveSats, btcRate, currency) : null}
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

      {mode === 'checkout' && watching && shortfall && (
        <p className='ob-onramp-watching' role='status'>
          Waiting for deposit to arrive… Refreshing your local wallet balance.
        </p>
      )}
      {mode === 'checkout' && !shortfall && dueSats > 0 && (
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
  const shortfall = paymentShortfall({ network, dueSats, spendableSats })
  const [open, setOpen] = useState(false)
  if (!shortfall) return null
  const fiat = shortfallFiatEstimate(shortfall.shortfallSats, btcRate, currency)
  return (
    <div className='ob-checkout-onramp'>
      <p className='ob-pay-note is-blocking'>
        Short by <strong>{shortfall.shortfallSats.toLocaleString('en-US')} sats</strong>
        {' '}({bitcoinAmount(shortfall.shortfallSats)} BTC)
        {fiat ? <> · about {fiat}</> : null}.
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
