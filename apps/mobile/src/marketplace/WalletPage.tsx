import { useRef, useState, type KeyboardEvent, type ReactNode } from 'react'
import type { CurrencyCode } from '../catalog'
import { fetchCoins } from '../coins'
import { fetchLnStatus, lnNetworkLabel, type LnStatus } from '../lightning'
import { fetchXmrWallet, formatXmr, newXmrSubaddress, type XmrSubaddress, type XmrBackend, type XmrWallet } from '../xmr'
import type { CoinRate } from '../walletFiat'
import { fetchZecWallet, formatZec, type ZecBackend, type ZecWallet } from '../zec'
import { useNodeResource } from '../useNodeResource'
import { torIndicator, waitingForTor } from '../torStatus'
import { CopyAddress, CopyButton } from './CopyAddress'
import { InfoTip } from './InfoTip'
import { CopyPaymentValue, PaymentQr, usePairedNode, WalletAmount, WalletPanel } from './NodePayments'
import { FiatEstimate } from './FiatEstimate'
import { LightningSendButtons } from './LightningSend'
import { MoneroSendButton } from './MoneroSend'
import { ZcashSendButton } from './ZcashSend'
import { PageHeading } from './PageHeading'
import { RailMark, type Rail } from './RailMark'
import { Dialog, WalletLockPanel } from './WalletLock'

type Props = {
  currency: CurrencyCode
  onOrders: () => void
  onSales?: () => void
  onManage: (rail: 'lightning' | 'monero' | 'zcash') => void
  onTor?: () => void
}
type WalletChoice = { rail: Rail; name: string; network: string; balance: string }

/** One workspace per enabled wallet. Balances on different networks are never added together. */
export function WalletPage({ currency, onOrders, onSales, onManage, onTor }: Props) {
  const { wallet, network, lock } = usePairedNode()
  const waiting = waitingForTor(network.data?.tor)
  const lightning = useNodeResource(fetchLnStatus, 20000)
  const coinSettings = useNodeResource(fetchCoins, 0)
  const coins = coinSettings.data ?? network.data?.coins
  const bitcoinEnabled = coins?.bitcoin !== false
  const lightningEnabled = coins?.lightning !== false && !!lightning.data?.enabled
  const moneroEnabled = coins?.monero !== false && !!network.data?.xmrBackend && network.data.xmrBackend.backend !== 'none'
  const monero = useNodeResource(fetchXmrWallet, 20000, moneroEnabled)
  const zcashEnabled = coins?.zcash !== false && !!network.data?.zecBackend?.enabled
  const zcash = useNodeResource(fetchZecWallet, 20000, zcashEnabled)
  const { rates: fiatRates } = usePairedNode()
  const [selected, setSelected] = useState<Rail>('bitcoin')
  const [settings, setSettings] = useState(false)
  const [refreshing, setRefreshing] = useState(false)
  const tabs = useRef<HTMLDivElement>(null)
  const choices: WalletChoice[] = []
  if (bitcoinEnabled) choices.push({ rail: 'bitcoin', name: 'Bitcoin', network: wallet.data?.network === 'testnet4' ? 'Testnet4' : wallet.data?.network === 'mainnet' ? 'Mainnet' : 'On chain', balance: wallet.data ? `${wallet.data.balance.spendableSats.toLocaleString('en-US')} sats` : 'Balance unavailable' })
  if (lightningEnabled) choices.push({ rail: 'lightning', name: 'Lightning', network: lightning.data!.network === 'signet' ? 'Mutinynet signet' : lightning.data!.network === 'bitcoin' ? 'Mainnet' : lightning.data!.network ?? 'Starting', balance: lightning.data!.balances ? `${lightning.data!.balances.lightningSats.toLocaleString('en-US')} sats` : 'Balance unavailable' })
  if (moneroEnabled) choices.push({ rail: 'monero', name: 'Monero', network: network.data!.xmrBackend!.network === 'stagenet' ? 'Stagenet' : 'Mainnet', balance: monero.data?.balance ? `${formatXmr(monero.data.balance.unlocked)} XMR` : monero.loading ? 'Loading balance…' : 'Balance unavailable' })
  if (zcashEnabled) choices.push({ rail: 'zcash', name: 'Zcash', network: network.data!.zecBackend!.network === 'testnet' ? 'Testnet' : 'Mainnet', balance: zcash.data?.balance ? `${formatZec(zcash.data.balance.confirmed)} ZEC` : zcash.loading ? 'Loading balance…' : 'Balance unavailable' })
  const availableToAdd: Array<{ rail: 'lightning' | 'monero' | 'zcash'; name: string; note: string }> = []
  if (coins?.lightning !== false && coins?.bitcoin !== false && !lightning.data?.enabled) availableToAdd.push({ rail: 'lightning', name: 'Lightning', note: 'Instant Bitcoin payments' })
  if (coins?.monero !== false && !moneroEnabled) availableToAdd.push({ rail: 'monero', name: 'Monero', note: 'Private XMR payments' })
  if (coins?.zcash !== false && !zcashEnabled) availableToAdd.push({ rail: 'zcash', name: 'Zcash', note: 'Shielded ZEC payments' })
  const active = choices.some(choice => choice.rail === selected) ? selected : (choices[0]?.rail ?? 'monero')
  function keyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const next = event.key === 'ArrowRight' ? (index + 1) % choices.length : event.key === 'ArrowLeft' ? (index + choices.length - 1) % choices.length : event.key === 'Home' ? 0 : event.key === 'End' ? choices.length - 1 : null
    if (next == null) return
    event.preventDefault()
    setSelected(choices[next].rail)
    tabs.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus()
  }
  async function refresh() {
    if (refreshing) return
    setRefreshing(true)
    try { await Promise.all([wallet.refresh(), network.refresh(), lightning.refresh(), monero.refresh(), zcash.refresh(), fiatRates.refresh()]) }
    finally { setRefreshing(false) }
  }
  return <section className='ob-wallet-page ob-wallet-overview ob-wallet-hub'>
    <PageHeading title='Your wallet' description='Balances and payments across your enabled wallets.' action={<div className='ob-wallet-heading-actions'>
      {choices.length > 1 && <button type='button' className='ob-wallet-refresh' aria-label='Refresh wallets' title='Refresh wallets' disabled={refreshing} onClick={() => void refresh()}><svg width='18' height='18' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.6' aria-hidden='true'><path d='M20 7v5h-5M4 17v-5h5'/><path d='M6.1 7a7 7 0 0 1 11.7-1L20 9M4 15l2.2 3a7 7 0 0 0 11.7-1'/></svg><span className='ob-sr-only' role='status'>{refreshing ? 'Refreshing wallets…' : ''}</span></button>}
      <button type='button' className='ob-secondary' aria-label='Wallet settings' onClick={() => setSettings(true)}>Settings</button>
    </div>}/>
    {choices.length > 1 && <div className='ob-wallet-selector' role='tablist' aria-label='Wallets' ref={tabs}>
      {choices.map((choice, index) => <button type='button' role='tab' id={`ob-wallet-tab-${choice.rail}`} aria-controls={`ob-wallet-panel-${choice.rail}`} aria-selected={active === choice.rail} tabIndex={active === choice.rail ? 0 : -1} key={choice.rail} onClick={() => setSelected(choice.rail)} onKeyDown={event => keyDown(event, index)}>
        <span className='ob-wallet-choice-name'><RailMark rail={choice.rail}/>{choice.name}<span className='ob-wallet-choice-check' aria-hidden='true'>✓</span></span>
        <strong title={choice.balance}>{choice.balance}</strong><span className='ob-wallet-choice-network'>{choice.network}</span>
      </button>)}
    </div>}
    {waiting && <p className='ob-wallet-discovery-error' role='status'>Waiting for Tor: {torIndicator(network.data?.tor)?.label}. Balances and payments update once it connects. {onTor && <button type='button' className='ob-text-link' onClick={onTor}>Tor status</button>}</p>}
    {lightning.error && !lightning.data && <p className='ob-wallet-discovery-error' role='status'>Lightning status is unavailable. Refresh wallets to try again.</p>}
    {bitcoinEnabled && <div id='ob-wallet-panel-bitcoin' className='ob-wallet-tabpanel' role={choices.length > 1 ? 'tabpanel' : undefined} aria-labelledby={choices.length > 1 ? 'ob-wallet-tab-bitcoin' : undefined} hidden={active !== 'bitcoin'}><WalletPanel currency={currency} onOrders={onOrders} embedded/></div>}
    {lightningEnabled && lightning.data && <div id='ob-wallet-panel-lightning' className='ob-wallet-tabpanel' role='tabpanel' aria-labelledby='ob-wallet-tab-lightning' hidden={active !== 'lightning'}>
      <LightningPanel ln={lightning.data} error={lightning.error} waiting={waiting} currency={currency} onManage={() => onManage('lightning')} onOrders={onOrders}/>
    </div>}
    {moneroEnabled && <div id='ob-wallet-panel-monero' className='ob-wallet-tabpanel' role='tabpanel' aria-labelledby='ob-wallet-tab-monero' hidden={active !== 'monero'}>
      <MoneroPanel resource={monero} waiting={waiting} backend={network.data!.xmrBackend!} fiatRate={fiatRates.data?.xmr} currency={currency} onManage={() => onManage('monero')} onOrders={onOrders}/>
    </div>}
    {zcashEnabled && <div id='ob-wallet-panel-zcash' className='ob-wallet-tabpanel' role='tabpanel' aria-labelledby='ob-wallet-tab-zcash' hidden={active !== 'zcash'}>
      <ZcashPanel resource={zcash} backend={network.data!.zecBackend!} waiting={waiting} onManage={() => onManage('zcash')} onSales={onSales}/>
    </div>}
    {availableToAdd.length > 0 && <section className='ob-wallet-add' aria-label='Add another wallet'>
      <div className='ob-wallet-add-head'>
        <h2>Other wallets</h2>
        <p>Enable additional payment rails for this node.</p>
      </div>
      <div className='ob-wallet-add-grid'>
        {availableToAdd.map(item => <div key={item.rail} className='ob-wallet-add-card'>
          <div className='ob-wallet-add-info'>
            <RailMark rail={item.rail}/>
            <div><strong>{item.name}</strong><span>{item.note}</span></div>
          </div>
          <button type='button' className='ob-secondary' onClick={() => onManage(item.rail)}>Set up</button>
        </div>)}
      </div>
    </section>}
    {settings && <Dialog label='Wallet settings' className='ob-wallet-dialog' onCancel={() => setSettings(false)}><h2>Wallet settings</h2><WalletLockPanel lock={lock}/><div className='ob-form-actions'><button type='button' className='ob-secondary' onClick={() => setSettings(false)}>Done</button></div></Dialog>}
  </section>
}

function WalletHeader({ rail, title, network, status, attention, action }: { rail: Rail; title: string; network: string; status: string; attention?: boolean; action?: ReactNode }) {
  return <header className='ob-wallet-detail-heading'><div><h2><RailMark rail={rail}/>{title}</h2><p>{network}</p></div><div className='ob-wallet-detail-actions'><span className={`ob-wallet-state ${attention ? 'needs-attention' : ''}`}><span className='ob-status-dot' aria-hidden='true'/>{status}</span>{action}</div></header>
}
function Metric({ title, children, note, help }: { title: string; children: ReactNode; note?: ReactNode; help?: ReactNode }) {
  return <article className='ob-wallet-metric'><h3>{title}{help && <InfoTip label={`About ${title.toLowerCase()}`}>{help}</InfoTip>}</h3>{children}{note && <p>{note}</p>}</article>
}

function LightningPanel({ ln, error, waiting, currency, onManage, onOrders }: { ln: LnStatus; error: string; waiting: boolean; currency: CurrencyCode; onManage: () => void; onOrders: () => void }) {
  const usable = ln.channels.filter(channel => channel.usable).length
  return <div className='ob-wallet-detail'>
    <section className='ob-wallet-asset-summary' aria-label='Lightning balances'>
      <WalletHeader rail='lightning' title='Lightning' network={ln.network ? lnNetworkLabel(ln.network) : 'Network unavailable'} status={waiting && !ln.running ? 'Waiting for Tor' : error ? 'Last known balance' : ln.error ? 'Needs attention' : ln.running ? 'Running' : ln.keys === 'unlock-to-create' ? 'Setup required' : 'Starting'} attention={!!error || !!ln.error || !ln.running}/>
      <div className='ob-wallet-metrics'>
        <Metric title='Available to spend' note='For purchases over Lightning.'>{ln.balances ? <WalletAmount sats={ln.balances.lightningSats} currency={currency} testCoins={ln.network !== 'bitcoin'}/> : <p className='ob-wallet-unavailable'>Balance unavailable</p>}</Metric>
        <Metric title='Receiving capacity' note='Room for incoming Lightning payments.' help='Receiving capacity is channel liquidity, not a wallet balance. Incoming payments use this capacity; opening or rebalancing channels can change it.'>{ln.balances ? <WalletAmount sats={ln.balances.inboundSats} currency={currency} testCoins={ln.network !== 'bitcoin'}/> : <p className='ob-wallet-unavailable'>Capacity unavailable</p>}</Metric>
      </div>
      <div className='ob-wallet-asset-footer'><button type='button' className='ob-primary' onClick={onOrders}>Your orders</button><button type='button' className='ob-secondary' onClick={onManage}>Manage channels</button><LightningSendButtons ln={ln}/><span>Invoices are created for each order.</span></div>
      {!waiting && (error || ln.error) && <p className='ob-wallet-sync-error' role='alert'>{error || ln.error}{ln.balances ? ' Showing the last available balances.' : ''}</p>}
    </section>
    <div className='ob-wallet-support-row'><div><span>Channel funds on chain <InfoTip label='About channel funds'>Bitcoin held by the Lightning node for channel funding or returned from closed channels. These funds are separate from your spendable Lightning balance and your Bitcoin wallet.</InfoTip></span><strong>{ln.balances ? `${ln.balances.onchainSats.toLocaleString('en-US')} sats` : 'Unavailable'}</strong></div><div><span>Channels</span><strong>{usable} usable <small>of {ln.channels.length}</small></strong></div></div>
    <section className='ob-wallet-channel-list' aria-labelledby='ob-wallet-channels'><header><h2 id='ob-wallet-channels'>Channels</h2><span>{ln.lsp?.connected ? 'LSP connected' : ln.lsp ? 'LSP disconnected' : 'Direct channels'}</span></header>
      {ln.channels.length ? <ul>{ln.channels.map(channel => <li key={channel.id}><div className='ob-wallet-channel-peer'><span>Peer</span><code title={channel.peer}>{channel.peer.slice(0, 10)}…{channel.peer.slice(-6)}</code><CopyButton value={channel.peer} label='Copy peer ID'/></div><dl><div><dt>Can spend</dt><dd>{channel.outboundSats.toLocaleString('en-US')} sats</dd></div><div><dt>Can receive</dt><dd>{channel.inboundSats.toLocaleString('en-US')} sats</dd></div></dl><span className={`ob-wallet-state ${channel.usable ? '' : 'needs-attention'}`}>{channel.usable ? 'Usable' : channel.ready ? 'Not usable' : 'Opening'}</span></li>)}</ul> : <p className='ob-wallet-empty'>{ln.keys === 'unlock-to-create' ? 'Unlock your wallet in Settings to finish Lightning setup.' : 'No channels yet. Manage channels to connect this wallet.'}</p>}
    </section>
    <details className='ob-wallet-connection'><summary>Connection and privacy<span>Lightning details</span></summary><div className='ob-wallet-detail-disclosure'>{ln.nodeId && <CopyAddress value={ln.nodeId} label='Copy Lightning node ID'/>}{ln.reveals.map(line => <p key={line}>{line}</p>)}</div></details>
  </div>
}

function MoneroPanel({ resource, waiting, backend, fiatRate, currency, onManage, onOrders }: { resource: ReturnType<typeof useNodeResource<XmrWallet>>; waiting: boolean; backend: XmrBackend; fiatRate?: CoinRate | null; currency: CurrencyCode; onManage: () => void; onOrders: () => void }) {
  const current = resource.data
  const [fresh, setFresh] = useState<XmrSubaddress | null>(null)
  const [receive, setReceive] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const mismatch = !!current && current.network !== backend.network
  const address = fresh?.network === current?.network ? fresh?.address : current?.primaryAddress
  const stale = !!resource.error || !!current?.syncError || !!backend.error
  const incoming = current?.unconfirmed || null
  const connecting = backend.connecting && !stale ? (backend.proxied ? 'Connecting to Monero over Tor…' : 'Connecting to Monero…') : ''
  const receiveBlocked = !address || stale || mismatch || !current?.enabled || current.keys !== 'ready'
  async function newAddress() {
    if (busy || mismatch || !current?.enabled || current.keys !== 'ready') return
    setBusy(true); setError('')
    try {
      const next = await newXmrSubaddress()
      if (next.network !== current.network) throw new Error('The node returned an address for a different Monero network.')
      setFresh(next)
    }
    catch (e) { setError(e instanceof Error ? e.message : 'A receive address could not be created.') }
    finally { setBusy(false) }
  }
  function amount(value: bigint) {
    return <div className='ob-wallet-amount'><strong>{formatXmr(value)} <small>XMR</small></strong><FiatEstimate coins={Number(formatXmr(value))} rate={fiatRate} currency={currency} testCoins={current?.network !== 'mainnet'}/></div>
  }
  return <div className='ob-wallet-detail'>
    <section className='ob-wallet-asset-summary' aria-label='Monero balances'>
      <WalletHeader rail='monero' title='Monero' network={backend.network === 'stagenet' ? 'Stagenet · test coins, no value' : 'Mainnet'} status={mismatch ? 'Network mismatch' : waiting ? 'Waiting for Tor' : stale ? 'Needs attention' : current?.keys === 'unlock-to-create' ? 'Setup required' : connecting ? 'Connecting' : !current?.lastSync ? 'Syncing' : current.tip != null && current.scannedHeight != null && current.scannedHeight < current.tip ? 'Syncing' : 'Synced'} attention={mismatch || stale || !current?.lastSync}/>
      <div className={`ob-wallet-metrics${incoming ? ' has-incoming' : ''}`}><Metric title={stale ? 'Last known spendable balance' : 'Available to spend'}>{current?.balance ? amount(current.balance.unlocked) : <p className='ob-wallet-unavailable'>{resource.loading ? 'Loading balance…' : 'Balance unavailable'}</p>}</Metric><Metric title='Pending confirmation' note='Available after the Monero unlock period.'>{current?.balance ? amount(current.balance.pending) : <p className='ob-wallet-unavailable'>Balance unavailable</p>}</Metric>{incoming && <Metric title='Incoming (unconfirmed)' note='Waiting for the first confirmation. Not counted in your balance or toward an order yet.'>{amount(incoming)}</Metric>}</div>
      <div className='ob-wallet-asset-footer'><button type='button' className='ob-primary' disabled={receiveBlocked} onClick={() => setReceive(true)}>Receive Monero</button>{current && <MoneroSendButton network={current.network} blocked={receiveBlocked || !current.balance?.unlocked} onSent={() => void resource.refresh()}/>}<button type='button' className='ob-secondary' onClick={onOrders}>Your orders</button><span>{current?.lastSync ? `Last synced ${new Date(current.lastSync * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}` : connecting || 'Not synced yet'}</span></div>
      {(mismatch || (!waiting && (resource.error || current?.syncError || backend.error))) && <p className='ob-wallet-sync-error' role='alert'>{mismatch ? 'Wallet and Monero networks do not match. Receiving is disabled.' : resource.error || current?.syncError || backend.error}{stale && current?.balance ? ' Showing the last available balance.' : ''}</p>}
    </section>
    <section className='ob-wallet-asset-receive'><header><div><h2>Receive Monero</h2><p>Use a fresh subaddress to keep deposits separate.</p></div><button type='button' className='ob-text-link' onClick={onManage}>Monero settings</button></header>
      {address && !mismatch ? <><CopyPaymentValue label='Receive address' value={address}/><div className='ob-wallet-receive-actions'><button type='button' className='ob-secondary' disabled={receiveBlocked} onClick={() => setReceive(true)}>Show QR code</button><button type='button' className='ob-secondary' disabled={busy || receiveBlocked} onClick={() => void newAddress()}>{busy ? 'Creating address…' : 'New subaddress'}</button></div></> : <p className='ob-wallet-empty'>{current?.keys === 'unlock-to-create' ? 'Unlock your wallet in Settings to create the Monero keys and receive address.' : 'A receive address will appear when this wallet is ready.'}</p>}
      {error && <p className='ob-form-error' role='alert'>{error}</p>}
    </section>
    <details className='ob-wallet-connection'><summary>Connection and privacy<span>Monero details</span></summary><div className='ob-wallet-detail-disclosure'><p>{backend.reveals}</p><p>{current?.scannedHeight != null ? `Scanned block ${current.scannedHeight.toLocaleString()}${current.tip != null ? ` of ${current.tip.toLocaleString()}` : ''}.` : 'Waiting for the first sync.'}</p></div></details>
    {receive && address && !receiveBlocked && <Dialog label='Receive Monero' className='ob-wallet-dialog' onCancel={() => setReceive(false)}><div className='ob-wallet-receive-dialog'><h2>Receive Monero</h2><p>Monero {current?.network} only</p><PaymentQr value={`monero:${address}`} label='Monero receive QR code' paper/><CopyAddress value={address} label='Copy Monero receive address'/></div><div className='ob-form-actions'><button type='button' className='ob-secondary' onClick={() => setReceive(false)}>Done</button></div></Dialog>}
  </div>
}

function ZcashPanel({ resource, waiting, backend, onManage, onSales }: { resource: ReturnType<typeof useNodeResource<ZecWallet>>; waiting: boolean; backend: ZecBackend; onManage: () => void; onSales?: () => void }) {
  const current = resource.data
  const [receive, setReceive] = useState(false)
  const mismatch = !!current && current.network !== backend.network
  const address = current?.receiveAddress ?? null
  const stale = !!resource.error || !!current?.syncError || !!backend.error
  const scanned = current?.scannedHeight ?? backend.scannedHeight
  const tip = current?.tip ?? backend.tip
  const behind = tip != null && scanned != null ? Math.max(0, tip - scanned) : null
  const receiveBlocked = !address || stale || mismatch || !current?.enabled || current.keys !== 'ready'
  const orchard = current?.balance?.orchard ?? 0n
  function amount(value: bigint) {
    return <div className='ob-wallet-amount'><strong>{formatZec(value)} <small>ZEC</small></strong></div>
  }
  return <div className='ob-wallet-detail'>
    <section className='ob-wallet-asset-summary' aria-label='Zcash balances'>
      <WalletHeader rail='zcash' title='Zcash' network={backend.network === 'testnet' ? 'Testnet · test coins, no value' : 'Mainnet'} status={mismatch ? 'Network mismatch' : waiting ? 'Waiting for Tor' : stale ? 'Needs attention' : current?.keys === 'unlock-to-create' ? 'Setup required' : behind === 0 ? 'Synced' : 'Syncing'} attention={mismatch || stale || behind !== 0}/>
      <div className='ob-wallet-metrics'>
        <Metric title={stale ? 'Last known confirmed balance' : 'Confirmed'} note='Shielded funds with the confirmations this wallet requires.'>{current?.balance ? amount(current.balance.confirmed) : <p className='ob-wallet-unavailable'>{resource.loading ? 'Loading balance…' : 'Balance unavailable'}</p>}</Metric>
        <Metric title='Pending confirmation' note={orchard > 0n ? `${formatZec(orchard)} ZEC is still in notes this wallet is scanning.` : 'Arrived, waiting to become spendable.'}>{current?.balance ? amount(current.balance.pending) : <p className='ob-wallet-unavailable'>Balance unavailable</p>}</Metric>
      </div>
      <div className='ob-wallet-asset-footer'><button type='button' className='ob-primary' disabled={receiveBlocked} onClick={() => setReceive(true)}>Receive Zcash</button>{onSales && <button type='button' className='ob-secondary' onClick={onSales}>View sales</button>}<button type='button' className='ob-secondary' onClick={onManage}>Zcash settings</button>{current?.network === 'testnet' && backend.network === 'testnet' && !mismatch && current.enabled && current.keys === 'ready' ? <ZcashSendButton blocked={stale || waiting} onSent={() => void resource.refresh()}/> : <><button type='button' className='ob-secondary' disabled aria-describedby='ob-zec-send-note'>Send</button><span id='ob-zec-send-note'>Sending Zcash from this wallet is available on Zcash testnet only.</span></>}<span>{current?.lastSync ? `Last synced ${new Date(current.lastSync * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })}` : 'Not synced yet'}</span></div>
      {(mismatch || (!waiting && (resource.error || current?.syncError || backend.error))) && <p className='ob-wallet-sync-error' role='alert'>{mismatch ? 'Wallet and Zcash networks do not match. Receiving is disabled.' : resource.error || current?.syncError || backend.error}{stale && current?.balance ? ' Showing the last available balance.' : ''}</p>}
    </section>
    <section className='ob-wallet-asset-receive'><header><div><h2>Receive Zcash</h2><p>This address receives shielded funds into the node wallet. Each order still gets its own address.</p></div><button type='button' className='ob-text-link' onClick={onManage}>Zcash settings</button></header>
      {address && !mismatch ? <><CopyPaymentValue label='Receive address' value={address}/><div className='ob-wallet-receive-actions'><button type='button' className='ob-secondary' disabled={receiveBlocked} onClick={() => setReceive(true)}>Show QR code</button></div></> : <p className='ob-wallet-empty'>{current?.keys === 'unlock-to-create' ? 'Unlock your wallet in Settings to create the Zcash keys and receive address.' : 'A receive address will appear when this wallet is ready.'}</p>}
    </section>
    <details className='ob-wallet-connection'><summary>Connection and privacy<span>Zcash details</span></summary><div className='ob-wallet-detail-disclosure'><p>{backend.reveals}</p><p>{scanned != null ? `Scanned block ${scanned.toLocaleString()}${tip != null ? ` of ${tip.toLocaleString()}` : ''}.` : 'Waiting for the first sync.'}</p></div></details>
    {receive && address && !receiveBlocked && <Dialog label='Receive Zcash' className='ob-wallet-dialog' onCancel={() => setReceive(false)}><div className='ob-wallet-receive-dialog'><h2>Receive Zcash</h2><p>Zcash {current?.network} only</p><PaymentQr value={`zcash:${address}`} label='Zcash receive QR code' paper/><CopyAddress value={address} label='Copy Zcash receive address'/></div><div className='ob-form-actions'><button type='button' className='ob-secondary' onClick={() => setReceive(false)}>Done</button></div></Dialog>}
  </div>
}
