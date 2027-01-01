import {
  createContext,
  useContext,
  useEffect,
  useRef,
  useState,
  type ReactNode
} from 'react'
import QRCode from 'qrcode'
import {
  fetchOrder, releaseOrder,
  fetchOrders,
  type BuyerOrder,
  type CurrencyCode,
  type SellerOrder
} from '../catalog'
import {
  amountDue,
  bitcoinAmount,
  bitcoinUri,
  fetchNetwork,
  fetchWallet,
  newWalletAddress,
  payOrder,
  privacyStatus,
  EXTERNAL_TX_NOTE,
  type NetworkInfo,
  type WalletActivity
} from '../nodeWallet'
import { chainHeightLabel, networkInfo } from '../networkInfo'
import { connectionRows } from '../walletConnection'
import { paymentStatusView } from '../paymentStatus'
import {
  canOfferBitcoinPay,
  confirmationTarget,
  directPayWarning,
  sellerZcashNote,
  moneroDue,
  zcashDue,
  ORDER_STATUS,
  orderPollingDone,
  payKind
} from '../orderState'
import { useNodeResource } from '../useNodeResource'
import { fetchWalletRates } from '../walletFiat'
import { LightningOrderPayment } from './LightningPayment'
import { FiatEstimate } from './FiatEstimate'
import { isLocked, lockWallet, quotePayment, type LockStatus, type Quote, type Ticket } from '../walletLock'
import { RailMark } from './RailMark'
import { Dialog, SpendConfirmDialog, UnlockDialog, WalletLockPanel, useLockState } from './WalletLock'
import { isWalletSyncInProgress } from '../onramp'
import { CheckoutOnrampBridge, OnrampPanel } from './OnrampPanel'
import { fetchLnStatus } from '../lightning'
import { ShieldedPay } from './ShieldedPay'
import { PageHeading } from './PageHeading'
import { onThisComputer, pairShop, shopPairingMessage } from '../catalog'
import { copyValueLabel } from '../copyControl'
import { InfoTip } from './InfoTip'
import { CopyAddress, CopyButton } from './CopyAddress'
import { pairingKind, pairingWalletPrompt } from '../pairingUi'
import { SpeedUpPayment } from './SpeedUpPayment'
import { BitcoinSendButton } from './BitcoinSend'
import { DisputePanel } from './DisputePanel'

function usePaymentState(activeWallet: boolean, onWallet: () => void, enabled: boolean) {
  const network = useNodeResource(fetchNetwork, 30000, enabled)
  const wallet = useNodeResource(fetchWallet, 15000, activeWallet && enabled)
  const rates = useNodeResource(fetchWalletRates, 60000, activeWallet && enabled)
  const lock = useLockState(enabled)
  return { network, wallet, rates, lock, onWallet }
}
type PaymentState = ReturnType<typeof usePaymentState>
const NodeContext = createContext<PaymentState | null>(null)
export function usePairedNode() {
  const node = useContext(NodeContext)
  if (!node) throw new Error('Missing paired node context')
  return node
}
export function NodePaymentsProvider({
  activeWallet,
  onWallet,
  enabled = true,
  children
}: {
  activeWallet: boolean
  onWallet: () => void
  enabled?: boolean
  children: ReactNode
}) {
  return (
    <NodeContext.Provider value={usePaymentState(activeWallet, onWallet, enabled)}>
      {children}
    </NodeContext.Provider>
  )
}
export function NetworkBadge() {
  const { network } = usePairedNode()
  const info = network.data ? networkInfo(network.data) : null
  const warning = network.data ? privacyStatus(network.data) : ''
  const shortLabel = network.error
    ? 'Offline'
    : !info
      ? 'Checking…'
      : info.network === 'testnet4'
        ? 'Testnet4'
        : 'Mainnet'
  const detailTitle = info
    ? info.network === 'testnet4'
      ? 'Testnet4 · test coins, no value'
      : 'Mainnet'
    : shortLabel
  const networkClass = info?.network === 'testnet4' ? 'is-testnet' : info?.network === 'mainnet' ? 'is-mainnet' : ''
  return (
    <details
      className={`ob-network-pill ${networkClass} ${network.error ? 'is-offline' : !network.data ? 'is-loading' : ''}`.trim()}
    >
      <summary title={info ? `${detailTitle} · ${chainHeightLabel(info)}` : shortLabel}>
        <span className='ob-status-dot' aria-hidden='true' />
        <span>{shortLabel}</span>
      </summary>
      <div className='ob-network-pill-panel' role='status'>
        <strong>{detailTitle}</strong>
        {network.error
          ? <p>Network unavailable · payments disabled</p>
          : !info
            ? <p>Checking bitcoin network…</p>
            : <p>{chainHeightLabel(info)}</p>}
        {warning ? <p>{warning}</p> : null}
      </div>
    </details>
  )
}
function ConnectionCard({ info }: { info: NetworkInfo }) {
  const rows = connectionRows(info)
  return (
    <details className='ob-wallet-connection'>
      <summary>Connection and privacy<span>{privacyStatus(info) || 'Connection details'}</span></summary>
      <dl className='ob-privacy-rows'>
        {rows.map(row => (
          <div key={row.label}>
            <dt>{row.label}</dt>
            <dd>{row.value}</dd>
          </div>
        ))}
      </dl>
    </details>
  )
}
export function WalletAmount({
  sats,
  currency,
  testCoins
}: {
  sats: number
  currency: CurrencyCode
  testCoins: boolean
}) {
  const { rates } = usePairedNode()
  return (
    <div className='ob-wallet-amount'>
      <strong>
        {sats.toLocaleString('en-US')} <small>sats</small>
      </strong>
      <span>{bitcoinAmount(sats)} BTC</span>
      <FiatEstimate coins={sats / 1e8} rate={rates.data?.btc} currency={currency} testCoins={testCoins} />
    </div>
  )
}
export function CopyPaymentValue({
  label,
  value,
  help,
  children,
  button = false,
  onCopied
}: {
  label: string
  value: string
  help?: ReactNode
  children?: ReactNode
  button?: boolean
  onCopied?: () => void
}) {
  return (
    <div className='ob-copy-value'>
      <span className='ob-copy-label'>{label}{help && <InfoTip label='Transaction privacy'>{help}</InfoTip>}</span>
      <code>{value}</code>
      <div className='ob-copy-actions'>
        <CopyButton value={value} label={copyValueLabel(label)} className={button ? 'ob-secondary' : 'ob-text-link'} onCopied={onCopied}/>
        {children}
      </div>
    </div>
  )
}
export function PaymentQr({ value, paper = false, label = 'Bitcoin payment QR code' }: { value: string; paper?: boolean; label?: string }) {
  const [src, setSrc] = useState('')
  const [error, setError] = useState(false)
  useEffect(() => {
    let active = true
    setSrc('')
    setError(false)
    void QRCode.toString(value, {
      type: 'svg',
      margin: paper ? 2 : 4,
      errorCorrectionLevel: 'M',
      color: { dark: '#071824', light: paper ? '#fbfaf7' : '#ffffff' }
    }).then(
      svg => {
        if (active) setSrc(`data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`)
      },
      () => {
        if (active) setError(true)
      }
    )
    return () => {
      active = false
    }
  }, [value, paper])
  return error ? (
    <p role='alert'>QR code unavailable. Copy the address instead.</p>
  ) : src ? (
    <img
      className={paper ? 'ob-payment-qr is-paper' : 'ob-payment-qr'}
      width={224}
      height={224}
      src={src}
      alt={label}
      data-payment-uri={value}
    />
  ) : (
    <p role='status'>Preparing QR code…</p>
  )
}
export function WalletPanel({ currency, onOrders, embedded = false }: {
  currency: CurrencyCode
  onOrders?: () => void
  embedded?: boolean
}) {
  const { wallet, network, rates, lock } = usePairedNode()
  const orders = useNodeResource(fetchOrders, 15000, !!onOrders)
  const lightning = useNodeResource(fetchLnStatus, 20000)
  const [busy, setBusy] = useState(false)
  const [refreshing, setRefreshing] = useState(false)
  const [checkedAt, setCheckedAt] = useState<number | null>(null)
  const [error, setError] = useState('')
  const [settings, setSettings] = useState(false)
  const [receive, setReceive] = useState(false)
  const [locking, setLocking] = useState(false)
  const [freshAddress, setFreshAddress] = useState<{ network: string; address: string } | null>(null)
  const [watchSignal, setWatchSignal] = useState(0)
  const current = wallet.data
  const status = lock.data
  const mismatch = !!current && !!network.data && current.network !== network.data.network
  const pairing = [error, wallet.error, network.error, lock.error].some(message => !!message && shopPairingMessage(message))
  const pairingPrompt = pairingWalletPrompt(pairingKind(onThisComputer()))
  const address = current && freshAddress?.network === current.network ? freshAddress.address : current?.receiveAddress
  const testCoins = current?.network !== 'mainnet'
  const needsBackup = !!status && (status.state === 'setup' || !status.backupConfirmed)
  const receiveBlocked = !address || mismatch || !!wallet.error || !!network.error || pairing
    || (current?.network === 'mainnet' && needsBackup)
  const dueOrders = (orders.data ?? []).filter(order =>
    order.status === ORDER_STATUS.awaitingPayment && payKind(order) === 'btc' && !order.payTxid && !order.paying && amountDue(order.totalSats, order.receivedSats) > 0)
  async function refresh() {
    if (refreshing) return
    setRefreshing(true)
    try { await Promise.all([wallet.refresh(), network.refresh(), rates.refresh(), lock.refresh(), orders.refresh()]) }
    finally { setRefreshing(false); setCheckedAt(Date.now()) }
  }
  async function nextAddress() {
    if (busy || receiveBlocked) return
    setBusy(true)
    setError('')
    try {
      setFreshAddress(await newWalletAddress())
      await wallet.refresh()
    } catch (e) { setError(e instanceof Error ? e.message : 'A new address could not be created.') }
    finally { setBusy(false) }
  }
  async function enterPairingCode() {
    setError('')
    try { await pairShop(); await refresh() }
    catch (e) {
      if (!(e instanceof Error && shopPairingMessage(e.message)))
        setError(e instanceof Error ? e.message : 'The shop could not be paired.')
    }
  }
  async function lockNow() {
    if (locking) return
    setLocking(true)
    setError('')
    try { lock.update(await lockWallet()) }
    catch (e) { setError(e instanceof Error ? e.message : 'The wallet could not be locked.') }
    finally { setLocking(false) }
  }
  const syncing = isWalletSyncInProgress(current?.syncError, network.data?.chainBackend?.syncing)
  const hardSyncError = !!current?.syncError && !syncing
  const stale = !!wallet.error || hardSyncError || mismatch || !current?.lastSync
  return (
    <section className='ob-wallet-page ob-wallet-overview'>
      {!embedded && <PageHeading title="Your wallet" description="Pay for purchases. Store proceeds are held separately." action={
        <button type='button' className='ob-secondary' aria-label='Wallet settings' onClick={() => setSettings(true)}>Settings</button>
      } />}
      {pairing ? <div className='ob-wallet-alert' role='status'><p>{pairingPrompt.text}</p><button className='ob-secondary' onClick={() => void enterPairingCode()}>{pairingPrompt.action}</button></div>
        : (error || wallet.error || network.error || lock.error) && <p className='ob-form-error' role='alert'>{error || wallet.error || network.error || lock.error}{current && wallet.error ? ' Showing the last available balance.' : ''}</p>}
      {mismatch && <p className='ob-form-error' role='alert'>Wallet and node networks do not match. Payments are disabled.</p>}
      <section className='ob-wallet-summary' aria-label='Wallet balance'>
        <div className='ob-wallet-toolbar'>
          <span className='ob-wallet-account'><RailMark rail='bitcoin' /> Bitcoin · {current?.network === 'testnet4' ? 'Testnet4' : current?.network === 'mainnet' ? 'Mainnet' : 'Node wallet'}</span>
          <div className='ob-wallet-security'>
            <span>{!status ? (lock.error ? 'Lock state unavailable' : 'Checking lock…') : status.state === 'unlocked' ? 'Unlocked · payments require passphrase' : status.state === 'locked' ? 'Locked · receiving available' : 'Wallet setup required'}</span>
            {status?.state === 'unlocked' ? <button type='button' className='ob-text-link' disabled={locking} onClick={() => void lockNow()}>{locking ? 'Locking…' : 'Lock now'}</button>
              : status && <button type='button' className='ob-text-link' onClick={() => setSettings(true)}>{status.state === 'locked' ? 'Unlock wallet' : 'Set up wallet'}</button>}
          </div>
        </div>
        <div className='ob-wallet-balance-grid'>
          <article className='ob-wallet-spendable'>
            <h2>{stale && current ? 'Last known spendable balance' : 'Spendable balance'}</h2>
            {current ? <WalletAmount sats={current.balance.spendableSats} currency={currency} testCoins={testCoins} />
              : <p className='ob-wallet-loading' role='status'>{wallet.loading ? 'Loading balance…' : 'Balance unavailable'}</p>}
            {!!current?.balance.heldBackSats && <p>{current.balance.heldBackSats.toLocaleString('en-US')} sats of change from earlier payments is held back so those payments stay unlinked on chain. An order payment or a send can include it if you choose to link those payments on chain.</p>}
          </article>
          <article className='ob-wallet-pending'>
            <h2>Pending confirmation</h2>
            {current ? <WalletAmount sats={current.balance.pendingSats} currency={currency} testCoins={testCoins} /> : <span>—</span>}
            <p>Available to spend after confirmation.</p>
          </article>
        </div>
        <div className='ob-wallet-summary-footer'>
          <div className='ob-wallet-actions'>
            <button type='button' className='ob-primary' disabled={receiveBlocked} onClick={() => setReceive(true)}>Receive bitcoin</button>
            {!pairing && <BitcoinSendButton />}
            {onOrders && <button type='button' className='ob-secondary' onClick={onOrders}>Your orders{dueOrders.length ? ` · ${dueOrders.length} unpaid` : ''}</button>}
          </div>
          <div className='ob-wallet-sync'>
            <span className={`ob-status-dot ${stale ? 'is-loading' : ''}`} aria-hidden='true' />
            <span>{current?.lastSync ? `Last synced ${new Date(current.lastSync * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })} · updates automatically` : 'Not synced yet'}</span>
            <button type='button' className='ob-text-link' disabled={refreshing || wallet.loading} onClick={() => void refresh()}>{refreshing ? 'Refreshing…' : 'Refresh wallet'}</button>
          </div>
        </div>
        {syncing && <p className='ob-wallet-sync-progress' role='status'>Syncing wallet…{current?.syncError ? ` ${current.syncError}` : ''}{checkedAt ? ` Checked again at ${new Date(checkedAt).toLocaleTimeString(undefined, { timeStyle: 'short' })}.` : ''}</p>}
        {hardSyncError && <p className='ob-wallet-sync-error' role='alert'>Balance may be out of date. {current?.syncError}{checkedAt ? ` Checked again at ${new Date(checkedAt).toLocaleTimeString(undefined, { timeStyle: 'short' })}.` : ''} <button type='button' className='ob-text-link' disabled={refreshing || wallet.loading} onClick={() => void refresh()}>Try again</button></p>}
      </section>
      {needsBackup && <div className='ob-wallet-alert' role='status'>
        <p>{current?.network === 'mainnet'
          ? (status?.state === 'setup'
            ? 'Protect your wallet and confirm your recovery phrase backup before receiving real bitcoin.'
            : 'Confirm your recovery phrase backup before receiving real bitcoin.')
          : (status?.state === 'setup' ? 'Protect your wallet before making a payment.' : 'Your wallet backup has not been confirmed.')}</p>
        <button type='button' className='ob-secondary' onClick={() => setSettings(true)}>{status?.state === 'setup' ? 'Protect wallet' : 'Back up wallet'}</button>
      </div>}
      {dueOrders.length > 0 && onOrders && <div className='ob-wallet-attention'>
        <div><strong>{dueOrders.length} {dueOrders.length === 1 ? 'order awaits' : 'orders await'} payment</strong><p>Review and pay each seller separately from your orders.</p></div>
        <button type='button' className='ob-text-link' onClick={onOrders}>Review orders</button>
      </div>}
      <div className='ob-wallet-workspace'>
        <WalletActivityList activity={current?.activity ?? []} available={!!current} stale={!!wallet.error || hardSyncError} />
        <aside className='ob-wallet-receive-panel' aria-labelledby='ob-receive-title'>
          <h2 id='ob-receive-title'>Fund your wallet</h2>
          <p>{current?.network === 'testnet4' ? 'Receive testnet4 bitcoin from a faucet or another testnet4 wallet.' : 'Transfer bitcoin here from another wallet to pay for purchases.'}</p>
          {address && !mismatch && !pairing && !(current?.network === 'mainnet' && needsBackup) ? <div className='ob-wallet-receive'>
            <CopyPaymentValue label='Receive address' value={address} button onCopied={() => setWatchSignal(tick => tick + 1)} />
            <div className='ob-wallet-receive-actions'>
              <button className='ob-secondary' type='button' disabled={receiveBlocked} onClick={() => setReceive(true)}>Show QR code</button>
              <button className='ob-text-link' type='button' disabled={busy || receiveBlocked} onClick={() => void nextAddress()}>{busy ? 'Creating address…' : 'New address'}</button>
            </div>
          </div> : <p className='ob-wallet-note'>{current?.network === 'mainnet' && needsBackup ? 'Confirm your recovery phrase backup before a receive address is shown.' : 'The receive address is unavailable until your node connects.'}</p>}
          {current?.network === 'testnet4' && <p className='ob-wallet-faucet'>Need test coins? <a className='ob-inline-link' href='https://mempool.space/testnet4/faucet' target='_blank' rel='noreferrer'>Mempool faucet ↗</a>, <a className='ob-inline-link' href='https://testnet4.info/' target='_blank' rel='noreferrer'>testnet4.info ↗</a>, or <a className='ob-inline-link' href='https://bitcoinfaucet.uo1.net/' target='_blank' rel='noreferrer'>uo1 faucet ↗</a><small>These open external websites. Test coins have no value.</small></p>}
          {current?.network && address && !mismatch && !pairing && !(current?.network === 'mainnet' && needsBackup) && (
            <OnrampPanel
              mode='wallet'
              network={current.network}
              address={address}
              lightning={lightning.data}
              currency={currency}
              btcRate={rates.data?.btc}
              spendableSats={current.balance.spendableSats}
              onRefreshWallet={() => void wallet.refresh()}
              watchSignal={watchSignal}
            />
          )}
        </aside>
      </div>
      {network.data && <ConnectionCard info={network.data} />}
      {settings && <Dialog label='Wallet settings' className='ob-wallet-dialog' onCancel={() => setSettings(false)}><h2>Wallet settings</h2><WalletLockPanel lock={lock} /><div className='ob-form-actions'><button type='button' className='ob-secondary' onClick={() => setSettings(false)}>Done</button></div></Dialog>}
      {receive && !receiveBlocked && address && <Dialog label='Receive bitcoin' className='ob-wallet-dialog' onCancel={() => setReceive(false)}>
        <div className='ob-wallet-receive-dialog'><h2>Receive bitcoin</h2><p>{current?.network === 'testnet4' ? 'Testnet4 only · test coins, no value' : 'Bitcoin mainnet only'}</p><PaymentQr value={bitcoinUri(address)} paper /><CopyAddress value={address} label='Copy receive address'/><p>Scan this code from the wallet sending your funds.</p></div>
        <div className='ob-form-actions'><button className='ob-secondary' type='button' onClick={() => setReceive(false)}>Done</button></div>
      </Dialog>}
    </section>
  )
}
function WalletActivityList({ activity, available, stale }: { activity: WalletActivity[]; available: boolean; stale: boolean }) {
  const [filter, setFilter] = useState('all')
  const visible = activity.filter(tx => filter === 'all' || tx.direction === filter)
  return <section className='ob-wallet-ledger' aria-labelledby='ob-wallet-activity'>
    <header><h2 id='ob-wallet-activity'>Activity</h2><label>Show<select aria-label='Filter wallet activity' value={filter} onChange={event => setFilter(event.target.value)}><option value='all'>All activity</option><option value='in'>Received</option><option value='out'>Sent</option></select></label></header>
    {!available ? <p className='ob-wallet-empty'>Activity is unavailable until your node connects.</p>
      : visible.length === 0 ? <p className='ob-wallet-empty'>{activity.length ? 'No activity matches this filter.' : stale ? 'No activity in the last available wallet data.' : 'No transactions yet. Fund your wallet to get started.'}</p>
      : <ul className='ob-wallet-activity'>{visible.map(tx => <li key={tx.txid}>
        <details><summary><span className={`ob-wallet-direction ${tx.direction === 'in' ? 'is-incoming' : ''}`} aria-hidden='true'>{tx.direction === 'in' ? '↙' : '↗'}</span><span className='ob-wallet-transaction'><strong>{tx.label}</strong><span className='ob-activity-meta'>{tx.confirmed ? 'Confirmed' : 'Pending'}{tx.time ? ` · ${new Date(tx.time * 1000).toLocaleDateString(undefined, { month: 'short', day: 'numeric' })}` : ''}</span></span><span className='ob-activity-amount'>{tx.direction === 'in' ? '+' : '−'}{tx.sats.toLocaleString('en-US')} sats</span><span className='ob-wallet-expand' aria-hidden='true'>⌄</span></summary>
          <div className='ob-wallet-transaction-details'><CopyPaymentValue label='Transaction ID' value={tx.txid} help={<>{tx.direction === 'out' && <p>Net wallet movement includes network fees.</p>}<p>{EXTERNAL_TX_NOTE}</p></>} /></div>
        </details>
      </li>)}</ul>}
  </section>
}
export function OrderPayment({
  id,
  initial,
  hideStatus = false
}: {
  id: string
  initial: BuyerOrder | SellerOrder
  hideStatus?: boolean
}) {
  const { network, wallet, rates, lock, onWallet } = usePairedNode()
  const [onrampAddress, setOnrampAddress] = useState<string | null>(null)
  const [onrampBusy, setOnrampBusy] = useState(false)
  const [error, setError] = useState(''),
    [sending, setSending] = useState(false),
    [step, setStep] = useState<
      | { kind: 'unlock'; link: boolean }
      | { kind: 'confirm'; quote: Quote; link: boolean }
      | null
    >(null)
  const submitting = useRef(false)
  // Hooks must run in the same order before and after a Lightning invoice arrives.
  const [releasing, setReleasing] = useState(false)
  const [releaseError, setReleaseError] = useState('')
  // Spending change the wallet held back is the user's call. The choice is
  // carried by the step it produced, never by long lived state, so a refused
  // or superseded attempt cannot leave it armed behind the user's back. The
  // consequence is stated in the dialog that asks for the passphrase.
  // Poll faster while waiting for chain/payment confirmation; slow down once settled.
  const resource = useNodeResource(
    () => fetchOrder(id),
    order => {
      if (!order) return 3000
      if (orderPollingDone(order)) return 30000
      const status = order.status
      if (
        status === 'Awaiting payment' ||
        status === 'Payment seen' ||
        status === 'Awaiting funding' ||
        status === 'Funding seen' ||
        status === 'Awaiting vendor terms'
      ) {
        return 3000
      }
      return 8000
    },
    true,
    orderPollingDone
  )
  const order = resource.data ?? initial
  // A Lightning order has no invoice until the seller's node answers.
  if (order.payment?.ln) return <LightningOrderPayment id={id} initial={order} invoice={order.payment.ln} hideStatus={hideStatus} />
  const fulfilled = order.status === 'Shipped' || order.status === ORDER_STATUS.completed
  const kind = payKind(order)
  const due =
    kind === 'escrow' && order.escrow?.fundingSats
      ? order.escrow.fundingSats
      : amountDue(order.totalSats, order.receivedSats)
  const monero = moneroDue(order.payment)
  const zcash = zcashDue(order.payment)
  const escrow = kind === 'escrow'
  const xmrEscrow = escrow && (order.escrow?.rail === 'xmr' || !!monero)
  const xmrEscrowDue =
    xmrEscrow && order.escrow?.address
      ? {
          network: (order.network === 'mainnet' ? 'mainnet' : 'stagenet') as 'stagenet' | 'mainnet',
          subaddress: order.escrow.address,
          remainingXmr: order.escrow.fundingXmr ?? '',
          uri: `monero:${order.escrow.address}${order.escrow.fundingXmr ? `?tx_amount=${order.escrow.fundingXmr}` : ''}`,
          awaiting: order.status === ORDER_STATUS.awaitingFunding,
          confirmationsNeeded: 10,
        }
      : null
  const xmrInfo = monero ?? xmrEscrowDue
  const payAddress = escrow ? order.escrow?.address : order.payment?.address
  const offerBitcoinPay = xmrEscrow ? false : canOfferBitcoinPay(order, kind, due)
  const directWarning = directPayWarning(order, kind)
  const net = network.data?.network
  const orderNetwork = order.network ?? order.payment?.network
  const mismatch =
    (kind === 'btc' || kind === 'escrow') &&
    !!net &&
    ((!!orderNetwork && orderNetwork !== net) ||
      (!!wallet.data && wallet.data.network !== net))
  const view = paymentStatusView({
    network: orderNetwork ?? net ?? 'testnet4',
    status: order.status,
    confirmations: order.confirmations,
    receivedSats: order.receivedSats,
    requiredConfirmations: confirmationTarget(
      kind,
      (monero ?? zcash)?.confirmationsNeeded,
      network.data?.confirmations
    ),
    dueSats: due,
    sending: order.paying || sending,
    payTxid: order.payTxid,
    wallet: kind === 'btc' || kind === 'escrow' ? wallet.data?.balance : null
  })
  // The held-back balance is the only block the user may lift, and only by
  // choosing to link. Everything else here is a condition they cannot skip.
  const balanceShort = !!view.balance
  const walletSyncing = isWalletSyncInProgress(
    wallet.data?.syncError,
    network.data?.chainBackend?.syncing
  )
  const walletSyncFailed = !!wallet.data?.syncError && !walletSyncing
  const blocked =
    !offerBitcoinPay ||
    !net ||
    !orderNetwork ||
    mismatch ||
    !!network.error ||
    !!wallet.error ||
    !wallet.data ||
    wallet.loading ||
    !!resource.error ||
    resource.loading ||
    walletSyncFailed ||
    walletSyncing ||
    sending ||
    order.paying
  // Unlock if needed, then ask the node for the exact terms and step up.
  async function start(status = lock.data, useLink = false) {
    if (submitting.current || !net || blocked) return
    // A plain click never links. The note's choice only counts while the note
    // still says the held-back change is what the payment is missing.
    const link = useLink && view.balance?.kind === 'heldback'
    if (balanceShort && !link) {
      // The note can change while the unlock step is open (a deposit lands,
      // a payment starts elsewhere). Say so if that dropped the choice.
      if (useLink)
        setError('The wallet balance changed while this was open. Check the wallet, then choose again.')
      return
    }
    setError('')
    if (status?.state !== 'unlocked') {
      setStep({ kind: 'unlock', link })
      return
    }
    submitting.current = true
    try {
      setStep({ kind: 'confirm', quote: await quotePayment(id, link), link })
    } catch (e) {
      if (isLocked(e)) {
        await lock.refresh()
        setStep({ kind: 'unlock', link })
      } else
        setError(e instanceof Error ? e.message : 'Payment could not be quoted.')
    } finally {
      submitting.current = false
    }
  }
  function unlocked(status: LockStatus) {
    const link = step?.kind === 'unlock' ? step.link : false
    lock.update(status)
    setStep(null)
    if (status.state === 'unlocked') void start(status, link)
  }
  async function send(ticket: Ticket, link: boolean) {
    setStep(null)
    if (submitting.current || !net) return
    if (blocked) {
      setError('The wallet is not ready to pay just now. Check the wallet panel and try again.')
      return
    }
    // A deposit can land while this dialog is open. Then the reason for
    // linking is gone, and the quoted fee cap was priced with those coins,
    // so this quote is abandoned rather than paid with or without the link.
    if (link && view.balance?.kind !== 'heldback') {
      setError('The wallet balance changed while this was open, so nothing was sent. Review the payment and try again.')
      return
    }
    submitting.current = true
    setSending(true)
    setError('')
    try {
      resource.update(await payOrder(id, net, ticket.ticket, link))
    } catch (e) {
      if (isLocked(e)) void lock.refresh()
      setError(e instanceof Error ? e.message : 'Payment could not be started.')
    } finally {
      await resource.refresh()
      await wallet.refresh()
      submitting.current = false
      setSending(false)
    }
  }
  const txids = [
    ...new Set([...order.txids, ...(order.payTxid ? [order.payTxid] : [])])
  ]
  return (
    <section
      className='ob-order-payment'
      aria-label={`Payment for ${order.seller}`}
    >
      <div className='ob-payment-progress' aria-live='polite'>
        {(!hideStatus || order.status !== initial.status) && <strong>{xmrEscrow && order.escrow?.stage === 'released' ? 'Released to the seller' : xmrEscrow && order.escrow?.winner === 'buyer' ? 'Refunded to the buyer' : xmrEscrow && order.escrow?.winner === 'vendor' ? 'Paid to the seller by moderator ruling' : order.status}</strong>}
        {monero ? (
          <span>
            Received {monero.receivedXmr} / {monero.amountXmr} XMR
          </span>
        ) : zcash ? (
          <span>
            Received {zcash.receivedZec} / {zcash.amountZec} ZEC
          </span>
        ) : xmrEscrow ? (
          <span>
            {order.escrow?.fundingXmr ? `${order.escrow.fundingXmr} XMR in escrow` : 'Monero escrow'}
          </span>
        ) : !fulfilled || order.receivedSats > 0 ? (
          <span>
            Received {order.receivedSats.toLocaleString()} /{' '}
            {order.totalSats.toLocaleString()} sats
          </span>
        ) : null}
        {(kind === 'btc' || kind === 'escrow') && (order.status === ORDER_STATUS.awaitingPayment || order.status === ORDER_STATUS.paymentSeen || order.status === ORDER_STATUS.awaitingFunding) && (
          <span>
            Still owed: {due.toLocaleString()} sats ({bitcoinAmount(due)} BTC)
          </span>
        )}
        <span>{view.confirmations}</span>
      </div>
      {order.status === ORDER_STATUS.declined && (
        <p role='alert' className='ob-form-error'>
          {('remote' in order && order.remote?.reason) || 'The seller declined this order.'} Nothing was paid.
        </p>
      )}
      {txids.map(txid => (
        <CopyPaymentValue
          key={txid}
          label={order.payTxid === txid ? 'Sent transaction' : 'Transaction'}
          value={txid}
          help={EXTERNAL_TX_NOTE}
        />
      ))}
      {(error || order.payError || resource.error) && (
        <p role='alert' className='ob-form-error'>
          {error || order.payError || resource.error}
        </p>
      )}
      {directWarning && (
        <p role='note' className='ob-form-error ob-direct-pay-warning'>
          {directWarning}
        </p>
      )}
      {escrow ? (
        <>
          {order.escrow?.moderator ? (
            <p className='ob-page-intro'>
              Moderator: {order.escrow.moderator.name || 'Unnamed moderator'}{order.escrow.moderator.builtIn ? ' (built-in test moderator)' : ''}, key <code title={order.escrow.moderator.id}>{order.escrow.moderator.id.slice(0, 8)}…{order.escrow.moderator.id.slice(-6)}</code>. A dispute on this order goes to this moderator only.
            </p>
          ) : null}
          {order.escrow?.moderatorFeeSats && order.escrow.feeKind !== 'filing' ? (
            <p className='ob-page-intro'>
              Moderator fee {order.escrow.moderatorFeeSats.toLocaleString()} sats, paid from the escrow to the moderator key in the terms.
            </p>
          ) : null}
          {xmrEscrow && order.escrow?.warning ? (
            <p role='note' className='ob-settings-footnote'>
              {order.escrow.warning}
            </p>
          ) : null}
          {xmrEscrow && order.status === ORDER_STATUS.funded && 'checkoutId' in order ? (
            <div className='ob-payment-options'>
              <button
                type='button'
                className='ob-primary'
                disabled={releasing}
                onClick={async () => {
                  setReleasing(true)
                  setReleaseError('')
                  try {
                    await releaseOrder(id)
                    void resource.refresh()
                  } catch (err) {
                    setReleaseError(err instanceof Error ? err.message : 'Could not release escrow funds.')
                  } finally {
                    setReleasing(false)
                  }
                }}
              >
                {releasing ? 'Releasing funds…' : 'Release funds to seller'}
              </button>
              {releaseError && <p role='alert' className='ob-form-error'>{releaseError}</p>}
            </div>
          ) : null}
          {xmrEscrow && (order.escrow?.releaseTxid || order.escrow?.settlementTxid) ? (
            <CopyPaymentValue label='Settlement txid' value={order.escrow.releaseTxid || order.escrow.settlementTxid || ''} />
          ) : null}
          {order.escrow && 'checkoutId' in order ? (
            <DisputePanel id={id} status={order.status} escrow={order.escrow} onChange={() => void resource.refresh()} />
          ) : null}
          {order.status === ORDER_STATUS.awaitingTerms && (
            <p className='ob-page-intro'>
              Waiting for the seller to name the escrow address and amounts. You can pay from this node or another wallet once those terms arrive.
            </p>
          )}
        </>
      ) : null}
      {escrow && order.status === ORDER_STATUS.awaitingTerms ? null : (kind === 'xmr' || xmrEscrow) ? (
        <>
          {view.progress && !xmrEscrow && <p role='status'>{view.progress}</p>}
          {xmrInfo && xmrInfo.awaiting && (order.status === ORDER_STATUS.awaitingPayment || (xmrEscrow && order.status === ORDER_STATUS.awaitingFunding)) && !order.payTxid ? (
            <div className='ob-payment-options'>
              <PaymentQr value={xmrInfo.uri} label='Monero payment QR code' />
              <CopyPaymentValue label={xmrEscrow ? 'Monero escrow address' : 'Monero subaddress'} value={xmrInfo.subaddress} />
              {xmrInfo.remainingXmr && <CopyPaymentValue label='Amount in XMR' value={xmrInfo.remainingXmr} />}
              <p className='ob-page-intro'>
                Send only {xmrInfo.network} Monero to this {xmrEscrow ? '2-of-3 escrow address' : 'subaddress'}. The QR code requests the remaining amount.
              </p>
              <ShieldedPay id={id} seller={order.seller} rail='xmr' paying={order.paying} disabled={!!order.payTxid} onDone={() => void resource.refresh()} />
            </div>
          ) : xmrInfo ? null : (
            <p className='ob-page-intro'>This Monero payment could not be read.</p>
          )}
        </>
      ) : kind === 'zec' ? (
        <>
          {view.progress && !xmrEscrow && <p role='status'>{view.progress}</p>}
          {zcash?.expired ? (
            <p className='ob-form-error' role='alert'>
              This Zcash quote has expired. Do not pay it. Place the order again for a new one.
              {zcash.receivedZec !== '0' ? ` ${zcash.receivedZec} ZEC arrived and is recorded on this order, but the order was not marked paid.` : ''}
            </p>
          ) : zcash && zcash.awaiting && order.status === ORDER_STATUS.awaitingPayment ? (
            <div className='ob-payment-options'>
              <PaymentQr value={zcash.uri} label='Zcash payment QR code' />
              <CopyPaymentValue label='Zcash address' value={zcash.address} />
              <CopyPaymentValue label='Amount in ZEC' value={zcash.remainingZec} />
              <p className='ob-page-intro'>
                Send only {zcash.network} Zcash to this shielded address, from any Zcash wallet. It has no transparent receiver, so the wallet sends shielded and the payment lands in Ironwood. The QR code requests the remaining amount.
                {zcash.expiresAt != null ? ` The quote expires ${new Date(zcash.expiresAt * 1000).toLocaleTimeString(undefined, { timeStyle: 'short' })}.` : ''}
              </p>
              {sellerZcashNote(order) && <p className='ob-page-intro'>{sellerZcashNote(order)}</p>}
              <ShieldedPay id={id} seller={order.seller} rail='zec' paying={order.paying} disabled={!!order.payTxid || zcash.expired} onDone={() => void resource.refresh()} />
            </div>
          ) : zcash ? (
            zcash.overpaidZec && <p className='ob-page-intro'>{zcash.overpaidZec} ZEC more than the price arrived.</p>
          ) : (
            <p className='ob-page-intro'>This Zcash payment could not be read.</p>
          )}
        </>
      ) : (
        <>
          {mismatch && (
            <p className='ob-form-error' role='alert'>
              Order, wallet, and node networks must match before paying.
            </p>
          )}
          {(network.error || wallet.error) && (
            <p className='ob-form-error' role='alert'>
              {network.error || wallet.error}
            </p>
          )}
          {view.progress && !xmrEscrow && <p role='status'>{view.progress}</p>}
          {offerBitcoinPay && (
            <div className='ob-payment-options'>
              <div className='ob-pay-wallet'>
                <p className='ob-rail'><RailMark rail='bitcoin' /> Bitcoin on-chain</p>
                <button
                  className='ob-primary'
                  disabled={blocked || balanceShort}
                  onClick={() => void start()}
                >
                  Pay from your node wallet
                </button>
                {view.balance && (
                  <p className='ob-pay-note is-blocking'>
                    {view.balance.message}{' '}
                    {view.balance.kind === 'heldback' && (
                      <>
                        <button
                          className='ob-text-link'
                          disabled={blocked}
                          onClick={() => void start(lock.data, true)}
                        >
                          Use that change anyway
                        </button>{' '}
                      </>
                    )}
                    {/* Funding instead of linking stays available in every state. */}
                    <button className='ob-text-link' onClick={onWallet}>
                      {view.balance.kind === 'heldback' || view.balance.kind === 'short'
                        ? 'Fund your node wallet'
                        : 'Open wallet'}
                    </button>
                  </p>
                )}
                {view.balance?.kind === 'short' && (orderNetwork ?? net) && (
                  <CheckoutOnrampBridge
                    network={orderNetwork ?? net!}
                    address={onrampAddress ?? wallet.data?.receiveAddress ?? null}
                    dueSats={due}
                    spendableSats={wallet.data?.balance.spendableSats ?? 0}
                    currency={'USD'}
                    btcRate={rates.data?.btc}
                    onFreshAddress={() => {
                      if (onrampBusy) return
                      setOnrampBusy(true)
                      void newWalletAddress()
                        .then(fresh => setOnrampAddress(fresh.address))
                        .catch(() => {})
                        .finally(() => setOnrampBusy(false))
                    }}
                    onRefreshWallet={() => void wallet.refresh()}
                    onReadyToPay={() => void wallet.refresh()}
                  />
                )}
                {walletSyncing && (
                  <p className='ob-pay-note ob-pay-note-syncing' role='status'>
                    Syncing wallet… Balance updates when the compact block filter scan finishes.
                  </p>
                )}
                {walletSyncFailed && (
                  <p className='ob-pay-note is-blocking'>
                    Wallet sync failed.{' '}
                    <button className='ob-text-link' onClick={onWallet}>
                      Open wallet
                    </button>
                  </p>
                )}
                <p className='ob-pay-note'>
                  This pays only {order.seller}. Network fees are additional.
                </p>
              </div>
              <details className='ob-external-payment'>
                <summary>Pay from another wallet</summary>
                {payAddress &&
                  !mismatch &&
                  orderNetwork &&
                  net &&
                  !network.error && (
                    <>
                      <PaymentQr
                        value={bitcoinUri(payAddress, due)}
                      />
                      <CopyPaymentValue
                        label='Payment address'
                        value={payAddress}
                      />
                      <CopyPaymentValue
                        label='Amount in BTC'
                        value={bitcoinAmount(due)}
                      />
                      <p className='ob-page-intro'>
                        Send only{' '}
                        {orderNetwork === 'testnet4'
                          ? 'testnet4 coins'
                          : 'mainnet bitcoin'}{' '}
                        to this address. The QR code requests the remaining
                        amount.
                      </p>
                    </>
                  )}
              </details>
            </div>
          )}
        </>
      )}
      {kind === 'btc' &&
        orderNetwork &&
        order.payTxid &&
        order.confirmations === 0 &&
        (order.status === ORDER_STATUS.awaitingPayment ||
          order.status === ORDER_STATUS.paymentSeen) && (
          <SpeedUpPayment
            orderId={id}
            network={orderNetwork}
            lock={lock.data ?? null}
            onLock={status => lock.update(status)}
            onDone={() => void resource.refresh()}
          />
        )}
      {step?.kind === 'unlock' && lock.data && (
        <UnlockDialog
          status={lock.data}
          onCancel={() => {
            setStep(null)
                }}
          onUnlocked={unlocked}
        />
      )}
      {step?.kind === 'confirm' && (
        <SpendConfirmDialog
          quote={step.quote}
          seller={order.seller}
          link={step.link}
          onCancel={() => {
            setStep(null)
                }}
          onTicket={ticket => void send(ticket, step.link)}
        />
      )}
    </section>
  )
}
