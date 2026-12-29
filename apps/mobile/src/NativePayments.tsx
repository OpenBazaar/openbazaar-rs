import { useEffect, useMemo, useRef, useState } from 'react'
import {
  Alert,
  Linking,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  TextInput,
  View
} from 'react-native'
import * as Clipboard from 'expo-clipboard'
import QRCode from 'qrcode'
import {
  fetchOrder,
  type BuyerOrder,
  type CurrencyCode,
  type RateTable,
  type SellerOrder
} from './catalog'
import {
  amountDue,
  bitcoinAmount,
  bitcoinUri,
  EXTERNAL_TX_NOTE,
  newWalletAddress,
  payOrder,
  privacyStatus,
  type NetworkInfo
} from './nodeWallet'
import { paymentStatusView } from './paymentStatus'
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
} from './orderState'
import { useNodeResource } from './useNodeResource'
import {
  isLocked,
  issueTicket,
  passphraseError,
  quotePayment,
  unlockWallet,
  type Quote
} from './walletLock'
import { fiatView } from './walletFiat'
import { usePairedNode } from './marketplace/NodePayments'
import {
  fetchXmrWallet,
  formatXmr,
  issueXmrTicket,
  payXmrOrder,
  quoteXmrPayment,
  type XmrQuote,
  type XmrWallet
} from './xmr'
import {
  fetchZecWallet,
  formatZec,
  issueZecTicket,
  payZecOrder,
  quoteZecPayment,
  type ZecQuote,
  type ZecWallet
} from './zec'

function Action({
  label,
  onPress,
  disabled = false
}: {
  label: string
  onPress: () => void
  disabled?: boolean
}) {
  return (
    <Pressable
      accessibilityRole='button'
      accessibilityLabel={label}
      disabled={disabled}
      onPress={onPress}
      style={[s.button, disabled && { opacity: 0.45 }]}
    >
      <Text style={s.buttonText}>{label}</Text>
    </Pressable>
  )
}

async function openBitcoinUri(uri: string) {
  try {
    const supported = await Linking.canOpenURL(uri)
    if (!supported) {
      Alert.alert('No bitcoin wallet found', 'Install a bitcoin wallet app, or copy the address and amount below.')
      return
    }
    await Linking.openURL(uri)
  } catch {
    Alert.alert('Could not open wallet', 'Copy the address and amount below, then paste them into your wallet app.')
  }
}

function OpenInWallet({ uri }: { uri: string }) {
  return <Action label='Open in wallet' onPress={() => void openBitcoinUri(uri)} />
}
function Copy({ label, value, help }: { label: string; value: string; help?: string }) {
  const [message, setMessage] = useState('')
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined)
  useEffect(() => {
    setMessage('')
    return () => clearTimeout(timer.current)
  }, [value])
  return (
    <View style={s.copy}>
      <View style={{ flexDirection: 'row', alignItems: 'center', gap: 8 }}><Text style={s.label}>{label}</Text>{help && <Pressable accessibilityRole='button' accessibilityLabel='Transaction privacy' onPress={() => Alert.alert('Transaction privacy', help)} style={{ minHeight: 44, minWidth: 44, alignItems: 'center', justifyContent: 'center' }}><Text style={{ color: '#1062a9', fontSize: 18 }}>ⓘ</Text></Pressable>}</View>
      <Text selectable style={s.code}>
        {value}
      </Text>
      <Action
        label={message || `Copy ${label.toLowerCase()}`}
        onPress={() => {
          void Clipboard.setStringAsync(value).then(
            () => { setMessage('Copied'); clearTimeout(timer.current); timer.current = setTimeout(() => setMessage(''), 2000) },
            () => setMessage('Copy failed; select the text above')
          )
        }}
      />
    </View>
  )
}
export function Qr({ value }: { value: string }) {
  const matrix = useMemo(() => {
    try {
      return QRCode.create(value, { errorCorrectionLevel: 'M' }).modules
    } catch {
      return null
    }
  }, [value])
  if (!matrix)
    return <Text style={s.body}>QR unavailable. Copy the address instead.</Text>
  const unit = 224 / (matrix.size + 8),
    runs = []
  for (let row = 0; row < matrix.size; row++)
    for (let col = 0; col < matrix.size; col++) {
      if (!matrix.data[row * matrix.size + col]) continue
      const start = col
      while (col + 1 < matrix.size && matrix.data[row * matrix.size + col + 1])
        col++
      runs.push(
        <View
          key={`${row}-${start}`}
          style={{
            position: 'absolute',
            left: (start + 4) * unit,
            top: (row + 4) * unit,
            width: (col - start + 1) * unit + 0.1,
            height: unit + 0.1,
            backgroundColor: '#071824'
          }}
        />
      )
    }
  return (
    <View
      accessibilityLabel='Bitcoin payment QR code'
      accessibilityRole='image'
      style={{
        width: 224,
        height: 224,
        backgroundColor: 'white',
        marginVertical: 16
      }}
    >
      {runs}
    </View>
  )
}
function Amount({
  sats,
  rates,
  currency
}: {
  sats: number
  rates: RateTable
  currency: CurrencyCode
}) {
  const rate = rates[currency]
  return (
    <View>
      <Text style={s.balance}>{sats.toLocaleString()} sats</Text>
      <Text style={s.body}>
        {bitcoinAmount(sats)} BTC
        {rate
          ? ` ≈ ${new Intl.NumberFormat('en-US', { style: 'currency', currency }).format((sats / 1e8) * rate)}`
          : ' · fiat estimate unavailable'}
      </Text>
    </View>
  )
}
export function NativeNetworkBadge() {
  const { network } = usePairedNode()
  return (
    <Text
      accessibilityLiveRegion='polite'
      style={[
        s.badge,
        network.data?.network === 'testnet4' && s.testnet,
        network.data?.network === 'mainnet' && s.mainnet
      ]}
    >
      {network.error
        ? 'Network unavailable · payments disabled'
        : !network.data
          ? 'Checking bitcoin network…'
          : network.data.network === 'testnet4'
            ? 'Testnet4 · test coins, no value'
            : 'Mainnet'}
      {network.data && privacyStatus(network.data)
        ? ` · ${privacyStatus(network.data)}`
        : ''}
    </Text>
  )
}
function PrivacyLines({ info }: { info: NetworkInfo }) {
  const status = privacyStatus(info)
  const backend = info.chainBackend
  if (!status && !info.privacyWarning && !backend?.reveals && !backend?.error)
    return null
  return (
    <Text accessibilityRole='text' style={s.body}>
      {status ? `${status}. ` : ''}
      {info.privacyWarning ?? ''}
      {backend?.reveals ? ` ${backend.reveals}` : ''}
      {backend?.error ? ` ${backend.error}` : ''}
      {backend?.fallbackActive ? ' Public fallback is active.' : ''}
    </Text>
  )
}
export function NativeWallet({
  rates,
  currency
}: {
  rates: RateTable
  currency: CurrencyCode
}) {
  const { wallet, network, lock } = usePairedNode()
  const moneroEnabled =
    !!network.data?.xmrBackend && network.data.xmrBackend.backend !== 'none'
  const zcashEnabled = !!network.data?.zecBackend?.enabled
  const monero = useNodeResource<XmrWallet>(
    fetchXmrWallet,
    20000,
    moneroEnabled
  )
  const zcash = useNodeResource<ZecWallet>(fetchZecWallet, 20000, zcashEnabled)
  const [error, setError] = useState(''),
    [busy, setBusy] = useState(false),
    [fresh, setFresh] = useState<{ network: string; address: string } | null>(
      null
    )
  async function next() {
    if (busy) return
    setBusy(true)
    setError('')
    try {
      setFresh(await newWalletAddress())
      await wallet.refresh()
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Address unavailable')
    } finally {
      setBusy(false)
    }
  }
  const current = wallet.data,
    mismatch =
      current && network.data && current.network !== network.data.network
  const needsBackup =
    !!lock.data && (lock.data.state === 'setup' || !lock.data.backupConfirmed)
  const receiveBlocked =
    current?.network === 'mainnet' && needsBackup
  const address =
    fresh?.network === current?.network
      ? fresh?.address
      : current?.receiveAddress
  return (
    <ScrollView contentContainerStyle={s.page}>
      <Text style={s.heading}>Node wallet</Text>
      <Action
        label='Refresh wallet'
        onPress={() =>
          void Promise.all([
            wallet.refresh(),
            monero.refresh(),
            zcash.refresh()
          ])
        }
      />
      {lock.data?.state === 'setup' && (
        <Text style={s.error}>
          Set a wallet passphrase on the desktop or web wallet page. Until then
          this node will not spend.
        </Text>
      )}
      {error || wallet.error || network.error ? (
        <Text accessibilityRole='alert' style={s.error}>
          {error || wallet.error || network.error}
        </Text>
      ) : null}
      {network.data ? <PrivacyLines info={network.data} /> : null}
      {current ? (
        <>
          <Text style={s.section}>Spendable</Text>
          <Amount
            sats={current.balance.spendableSats}
            rates={rates}
            currency={currency}
          />
          <Text style={s.section}>Pending</Text>
          <Amount
            sats={current.balance.pendingSats}
            rates={rates}
            currency={currency}
          />
          <Text style={s.section}>Receive bitcoin</Text>
          <Text style={s.body}>
            {current.network === 'testnet4'
              ? 'Fund with testnet4 coins from a faucet or test wallet.'
              : 'Fund with mainnet bitcoin.'}
          </Text>
          {mismatch ? (
            <Text style={s.error}>Wallet and node networks do not match.</Text>
          ) : receiveBlocked ? (
            <Text style={s.error}>
              Confirm your recovery phrase backup before receiving real bitcoin.
            </Text>
          ) : address ? (
            <>
              <Qr value={bitcoinUri(address)} />
              <OpenInWallet uri={bitcoinUri(address)} />
              <Copy label='Receive address' value={address} />
              <Action
                label={busy ? 'Creating address…' : 'New address'}
                disabled={busy || !!wallet.error || !!network.error}
                onPress={() => void next()}
              />
            </>
          ) : null}
          <Text style={s.body}>
            Last sync:{' '}
            {current.lastSync
              ? new Date(current.lastSync * 1000).toLocaleString()
              : 'Not synced yet'}
          </Text>
          {current.syncError && (
            <Text style={s.error}>Wallet sync: {current.syncError}</Text>
          )}
          {moneroEnabled && (
            <CoinBalance
              name='Monero'
              unit='XMR'
              network={
                network.data?.xmrBackend?.network === 'stagenet'
                  ? 'Stagenet'
                  : 'Mainnet'
              }
              keys={monero.data?.keys}
              loading={monero.loading}
              error={monero.error}
              confirmed={
                monero.data?.balance
                  ? formatXmr(monero.data.balance.unlocked)
                  : null
              }
              pending={
                monero.data?.balance
                  ? formatXmr(monero.data.balance.pending)
                  : null
              }
              address={monero.data?.primaryAddress ?? null}
              uriPrefix='monero:'
            />
          )}
          {zcashEnabled && (
            <CoinBalance
              name='Zcash'
              unit='ZEC'
              network={
                network.data?.zecBackend?.network === 'testnet'
                  ? 'Testnet'
                  : 'Mainnet'
              }
              keys={zcash.data?.keys}
              loading={zcash.loading}
              error={zcash.error}
              confirmed={
                zcash.data?.balance
                  ? formatZec(zcash.data.balance.confirmed)
                  : null
              }
              pending={
                zcash.data?.balance
                  ? formatZec(zcash.data.balance.pending)
                  : null
              }
              extra={
                zcash.data?.balance && zcash.data.balance.orchard > 0n
                  ? `${formatZec(zcash.data.balance.orchard)} ZEC still in notes this wallet is scanning`
                  : null
              }
              address={zcash.data?.receiveAddress ?? null}
              uriPrefix='zcash:'
            />
          )}
        </>
      ) : (
        <Text style={s.body}>Loading node wallet…</Text>
      )}
    </ScrollView>
  )
}

function CoinBalance({
  name,
  unit,
  network,
  keys,
  loading,
  error,
  confirmed,
  pending,
  extra,
  address,
  uriPrefix
}: {
  name: string
  unit: string
  network: string
  keys?: string
  loading: boolean
  error?: string | null
  confirmed: string | null
  pending: string | null
  extra?: string | null
  address: string | null
  uriPrefix: string
}) {
  return (
    <View>
      <Text style={s.section}>{name}</Text>
      <Text style={s.body}>{network}</Text>
      {error ? <Text style={s.error}>{error}</Text> : null}
      <Text style={s.balance}>
        {confirmed != null
          ? `${confirmed} ${unit}`
          : loading
            ? 'Loading balance…'
            : 'Balance unavailable'}
      </Text>
      <Text style={s.body}>
        {pending != null ? `${pending} ${unit} pending` : ''}
      </Text>
      {extra ? <Text style={s.body}>{extra}</Text> : null}
      {keys === 'unlock-to-create' ? (
        <Text style={s.body}>
          Unlock the wallet to create the {name} keys and receive address.
        </Text>
      ) : address ? (
        <>
          <Qr value={`${uriPrefix}${address}`} />
          <Copy label={`${name} receive address`} value={address} />
        </>
      ) : (
        <Text style={s.body}>
          A receive address will appear when this wallet is ready.
        </Text>
      )}
    </View>
  )
}

function NativeShieldedPay({
  id,
  seller,
  rail,
  paying,
  disabled,
  onDone
}: {
  id: string
  seller: string
  rail: 'xmr' | 'zec'
  paying: boolean
  disabled: boolean
  onDone: () => void
}) {
  const { lock } = usePairedNode()
  const [step, setStep] = useState<'unlock' | XmrQuote | ZecQuote | null>(null)
  const [passphrase, setPassphrase] = useState('')
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  const held = useRef(false)
  const name = rail === 'xmr' ? 'Monero' : 'Zcash'
  async function run(task: () => Promise<void>, fallback: string) {
    if (held.current) return
    held.current = true
    setBusy(true)
    setError('')
    try {
      await task()
    } catch (e) {
      if (isLocked(e)) {
        void lock.refresh()
        setStep('unlock')
      }
      setError(passphraseError(e, fallback))
    } finally {
      held.current = false
      setBusy(false)
    }
  }
  function start(status = lock.data) {
    if (disabled || paying || busy) return
    if (status?.state !== 'unlocked') {
      setStep('unlock')
      return
    }
    void run(
      async () =>
        setStep(
          rail === 'xmr' ? await quoteXmrPayment(id) : await quoteZecPayment(id)
        ),
      `The ${name} payment could not be quoted.`
    )
  }
  const quote = step && step !== 'unlock' ? step : null
  const amount = quote
    ? rail === 'xmr'
      ? `${formatXmr((quote as XmrQuote).amount)} XMR`
      : `${formatZec((quote as ZecQuote).amount)} ZEC`
    : ''
  const fee = quote
    ? rail === 'xmr'
      ? `${formatXmr((quote as XmrQuote).feeCap)} XMR`
      : `${formatZec((quote as ZecQuote).feeCap)} ZEC`
    : ''
  return (
    <View>
      {error ? <Text style={s.error}>{error}</Text> : null}
      {step === 'unlock' ? (
        <View>
          <Text style={s.body}>
            Unlock the wallet to pay {seller} in {name}.
          </Text>
          <TextInput
            accessibilityLabel='Wallet passphrase'
            secureTextEntry
            autoFocus
            value={passphrase}
            onChangeText={setPassphrase}
            style={s.input}
          />
          <Action
            label={busy ? 'Unlocking…' : 'Unlock wallet'}
            disabled={busy || !passphrase}
            onPress={() =>
              void run(async () => {
                const status = await unlockWallet(passphrase)
                lock.update(status)
                setPassphrase('')
                setStep(
                  rail === 'xmr'
                    ? await quoteXmrPayment(id)
                    : await quoteZecPayment(id)
                )
              }, 'The wallet could not be unlocked')
            }
          />
          <Action label='Cancel' onPress={() => setStep(null)} />
        </View>
      ) : quote ? (
        <View>
          <Text style={s.section}>
            {quote.network === 'mainnet'
              ? `Send real ${name}?`
              : `Confirm ${name} payment`}
          </Text>
          <Text style={s.body}>
            Pay {amount} to {seller}. Fee cap {fee}. This confirmation expires
            in {quote.expiresInSecs} seconds.
          </Text>
          <TextInput
            accessibilityLabel='Wallet passphrase'
            secureTextEntry
            autoFocus
            value={passphrase}
            onChangeText={setPassphrase}
            style={s.input}
          />
          <Action
            label={busy ? 'Confirming…' : 'Confirm payment'}
            disabled={busy || !passphrase}
            onPress={() =>
              void run(async () => {
                const ticket =
                  rail === 'xmr'
                    ? await issueXmrTicket(quote.quote, passphrase)
                    : await issueZecTicket(quote.quote, passphrase)
                setPassphrase('')
                setStep(null)
                if (rail === 'xmr')
                  await payXmrOrder(
                    id,
                    ticket.ticket,
                    ticket.network === 'mainnet'
                  )
                else
                  await payZecOrder(
                    id,
                    ticket.ticket,
                    ticket.network === 'mainnet'
                  )
                onDone()
              }, `The ${name} payment could not be started.`)
            }
          />
          <Action label='Cancel' onPress={() => setStep(null)} />
        </View>
      ) : (
        <Action
          label={paying ? `Paying ${name}…` : 'Pay from your node wallet'}
          disabled={disabled || paying || busy}
          onPress={() => start()}
        />
      )}
    </View>
  )
}
export function NativeOrderPayment({
  initial
}: {
  initial: BuyerOrder | SellerOrder
}) {
  const id = 'id' in initial ? initial.id : initial.orderId
  const { network, wallet, lock: walletLock, rates, onWallet } = usePairedNode()
  const resource = useNodeResource(
    () => fetchOrder(id),
    12000,
    true,
    orderPollingDone
  )
  const order = resource.data ?? initial,
    net = network.data?.network,
    orderNet = order.network ?? order.payment?.network
  const kind = payKind(order),
    due =
      kind === 'escrow' && order.escrow?.fundingSats
        ? order.escrow.fundingSats
        : amountDue(order.totalSats, order.receivedSats),
    monero = moneroDue(order.payment),
    zcash = zcashDue(order.payment),
    escrow = kind === 'escrow',
    payAddress = escrow ? order.escrow?.address : order.payment?.address,
    offerBitcoinPay = canOfferBitcoinPay(order, kind, due),
    directWarning = directPayWarning(order, kind)
  const [busy, setBusy] = useState(false),
    [error, setError] = useState(''),
    [step, setStep] = useState<
      | { kind: 'unlock'; link: boolean }
      | { kind: 'confirm'; quote: Quote; link: boolean }
      | null
    >(null),
    [passphrase, setPassphrase] = useState('')
  const lock = useRef(false)
  // Spending held-back change is the user's call. The choice lives on the
  // step it produced, so a refused quote cannot leave linking armed.
  const spendFiat =
    step?.kind === 'confirm' && step.quote.network === 'mainnet'
      ? fiatView({
          coins: step.quote.amountSats / 1e8,
          rate: rates.data?.btc,
          currency: 'USD',
          testCoins: false
        })
      : null
  const view = paymentStatusView({
    network: orderNet ?? net ?? 'testnet4',
    status: order.status,
    confirmations: order.confirmations,
    receivedSats: order.receivedSats,
    requiredConfirmations: confirmationTarget(
      kind,
      (monero ?? zcash)?.confirmationsNeeded,
      network.data?.confirmations
    ),
    dueSats: due,
    sending: order.paying || busy,
    payTxid: order.payTxid,
    wallet: kind === 'btc' || kind === 'escrow' ? wallet.data?.balance : null
  })
  const balanceShort = !!view.balance
  const mismatch = (kind === 'btc' || kind === 'escrow') && !!net && (orderNet !== net || wallet.data?.network !== net)
  const blocked =
    !offerBitcoinPay ||
    busy ||
    resource.loading ||
    !!resource.error ||
    !!network.error ||
    !!wallet.error ||
    !net ||
    !orderNet ||
    !wallet.data ||
    wallet.loading ||
    !!wallet.data.syncError ||
    mismatch ||
    order.paying
  const disabled = blocked || balanceShort
  const current = useRef({ blocked, disabled, net, balanceShort, heldback: view.balance?.kind === 'heldback' })
  current.current = { blocked, disabled, net, balanceShort, heldback: view.balance?.kind === 'heldback' }
  async function run(task: () => Promise<void>, fallback: string, link = false) {
    if (lock.current) return
    lock.current = true
    setBusy(true)
    setError('')
    try {
      await task()
    } catch (e) {
      if (isLocked(e)) {
        void walletLock.refresh()
        setStep({ kind: 'unlock', link })
      }
      setError(passphraseError(e, fallback))
    } finally {
      lock.current = false
      setBusy(false)
    }
  }
  // Unlock if needed, then show the node's exact terms and ask again.
  // A plain Pay never links. The held-back choice only counts while that
  // change is still what the payment is missing.
  function start(useLink = false) {
    if (current.current.blocked || !current.current.net) return
    // A plain click never links. The note's choice only counts while the note
    // still says the held-back change is what the payment is missing.
    const link = useLink && current.current.heldback
    if (!link && current.current.disabled) {
      if (useLink)
        setError('The wallet balance changed while this was open. Check the wallet, then choose again.')
      return
    }
    if (walletLock.data?.state !== 'unlocked') {
      setStep({ kind: 'unlock', link })
      return
    }
    void run(async () => setStep({ kind: 'confirm', quote: await quotePayment(id, link), link }), 'Payment could not be quoted', link)
  }
  function unlock() {
    const useLink = step?.kind === 'unlock' ? step.link : false
    void run(async () => {
      const status = await unlockWallet(passphrase)
      walletLock.update(status)
      setPassphrase('')
      if (status.state !== 'unlocked') {
        setStep(null)
        return
      }
      // Re-check the balance after unlock. Quoting with the stored flag would
      // still send linkCoins if a deposit landed while this step was open.
      // `disabled` is true here because this unlock is still in flight, so
      // only the shortfall decides whether the stored choice still applies.
      const link = useLink && current.current.heldback
      if (current.current.balanceShort && !link) {
        setStep(null)
        if (useLink)
          setError('The wallet balance changed while this was open. Check the wallet, then choose again.')
        return
      }
      setStep({ kind: 'confirm', quote: await quotePayment(id, link), link })
    }, 'The wallet could not be unlocked', useLink)
  }
  function confirm(quote: Quote, link: boolean) {
    const active = current.current.net
    if (!active) return
    if (link && !current.current.heldback) {
      setError('The wallet balance changed while this was open, so nothing was sent. Review the payment and try again.')
      setStep(null)
      return
    }
    void run(async () => {
      const ticket = await issueTicket(quote.quote, passphrase)
      setPassphrase('')
      setStep(null)
      try {
        resource.update(await payOrder(id, active, ticket.ticket, link))
      } finally {
        await resource.refresh()
        await wallet.refresh()
      }
    }, 'Payment failed', link)
  }
  const txids = [
    ...new Set([...order.txids, ...(order.payTxid ? [order.payTxid] : [])])
  ]
  return (
    <View style={s.payment}>
      <Text style={s.section}>{order.status}</Text>
      {monero ? (
        <Text style={s.body}>
          Received {monero.receivedXmr} / {monero.amountXmr} XMR
        </Text>
      ) : zcash ? (
        <Text style={s.body}>
          Received {zcash.receivedZec} / {zcash.amountZec} ZEC
        </Text>
      ) : !['Shipped', ORDER_STATUS.completed].includes(order.status) || order.receivedSats > 0 ? (
        <Text style={s.body}>
          Received {order.receivedSats.toLocaleString()} /{' '}
          {order.totalSats.toLocaleString()} sats
        </Text>
      ) : null}
      <Text style={s.body}>{view.confirmations}</Text>
      {txids.map(txid => (
        <Copy
          key={txid}
          label={order.payTxid === txid ? 'Sent transaction' : 'Transaction'}
          value={txid}
          help={EXTERNAL_TX_NOTE}
        />
      ))}
      {error ||
      order.payError ||
      resource.error ||
      wallet.error ||
      network.error ? (
        <Text style={s.error}>
          {error ||
            order.payError ||
            resource.error ||
            wallet.error ||
            network.error}
        </Text>
      ) : null}
      {directWarning ? <Text style={s.error}>{directWarning}</Text> : null}
      {escrow && !offerBitcoinPay ? (
        <Text style={s.body}>
          {order.status === ORDER_STATUS.awaitingTerms
            ? 'Waiting for the seller to name the escrow address and amounts. You can pay from this node or another wallet once those terms arrive.'
            : 'Track this escrow here. Fund it when the seller’s terms name an address.'}
        </Text>
      ) : kind === 'xmr' ? (
        <>
          {view.progress ? <Text style={s.body}>{view.progress}</Text> : null}
          {monero && monero.awaiting && order.status === ORDER_STATUS.awaitingPayment && !order.payTxid ? (
            <>
              <Qr value={monero.uri} />
              <Copy label='Monero subaddress' value={monero.subaddress} />
              <Copy label='Amount in XMR' value={monero.remainingXmr} />
              <Text style={s.body}>
                Send only {monero.network} Monero to this subaddress.
              </Text>
              <NativeShieldedPay
                id={id}
                seller={order.seller}
                rail='xmr'
                paying={busy}
                disabled={!!network.error}
                onDone={() => void resource.refresh()}
              />
            </>
          ) : monero ? null : (
            <Text style={s.body}>This Monero payment could not be read.</Text>
          )}
        </>
      ) : kind === 'zec' ? (
        <>
          {view.progress ? <Text style={s.body}>{view.progress}</Text> : null}
          {zcash?.expired ? (
            <Text style={s.body}>
              This Zcash quote has expired. Do not pay it. Place the order again for a new one.
              {zcash.receivedZec !== '0' ? ` ${zcash.receivedZec} ZEC arrived and is recorded on this order, but the order was not marked paid.` : ''}
            </Text>
          ) : zcash && zcash.awaiting && order.status === ORDER_STATUS.awaitingPayment ? (
            <>
              <Qr value={zcash.uri} />
              <Copy label='Zcash address' value={zcash.address} />
              <Copy label='Amount in ZEC' value={zcash.remainingZec} />
              <Text style={s.body}>
                Send only {zcash.network} Zcash to this shielded address, from any Zcash wallet.
                {zcash.expiresAt != null ? ` The quote expires ${new Date(zcash.expiresAt * 1000).toLocaleTimeString(undefined, { timeStyle: 'short' })}.` : ''}
              </Text>
              {sellerZcashNote(order) ? <Text style={s.body}>{sellerZcashNote(order)}</Text> : null}
              <NativeShieldedPay
                id={id}
                seller={order.seller}
                rail='zec'
                paying={busy}
                disabled={!!network.error}
                onDone={() => void resource.refresh()}
              />
            </>
          ) : zcash ? null : (
            <Text style={s.body}>This Zcash payment could not be read.</Text>
          )}
        </>
      ) : (
        <>
          {(order.status === ORDER_STATUS.awaitingPayment || order.status === ORDER_STATUS.paymentSeen) && <Text style={s.body}>
            Still owed: {due.toLocaleString()} sats ({bitcoinAmount(due)} BTC)
          </Text>}
          {mismatch && (
            <Text style={s.error}>
              Order, wallet, and node networks must match.
            </Text>
          )}
          {view.progress && <Text style={s.body}>{view.progress}</Text>}
          {offerBitcoinPay && (
            <>
              {step?.kind === 'unlock' ? (
                <View style={s.copy}>
                  <Text style={s.section}>Unlock wallet</Text>
                  {walletLock.data?.state === 'setup' ? (
                    <Text style={s.body}>
                      Set a wallet passphrase on the desktop or web wallet page
                      first.
                    </Text>
                  ) : (
                    <>
                      <TextInput
                        accessibilityLabel='Wallet passphrase'
                        secureTextEntry
                        autoFocus
                        value={passphrase}
                        onChangeText={setPassphrase}
                        style={s.input}
                      />
                      <Action
                        label={busy ? 'Unlocking…' : 'Unlock wallet'}
                        disabled={busy || !passphrase}
                        onPress={unlock}
                      />
                    </>
                  )}
                  <Action label='Cancel' onPress={() => setStep(null)} />
                </View>
              ) : step?.kind === 'confirm' ? (
                <View style={s.copy}>
                  <Text style={s.section}>
                    {step.quote.network === 'mainnet'
                      ? 'Send real bitcoin?'
                      : 'Confirm payment'}
                  </Text>
                  <Text style={s.body}>
                    Pay {step.quote.amountSats.toLocaleString()} sats (
                    {bitcoinAmount(step.quote.amountSats)} BTC) to {order.seller}.
                    Network fee at most {step.quote.feeCapSats.toLocaleString()} sats.
                    {spendFiat
                      ? ` Estimated value ${spendFiat.estimate ?? spendFiat.note ?? 'Price unavailable'}.`
                      : ''}
                  </Text>
                  <Copy label='Payment address' value={step.quote.address} />
                  {step.link ? (
                    <Text style={s.body}>
                      This spends change from an earlier payment, so the two payments are linkable on chain.
                    </Text>
                  ) : null}
                  <Text style={s.body}>
                    Your node will refuse to send anything else. This expires in{' '}
                    {step.quote.expiresInSecs} seconds.
                  </Text>
                  <TextInput
                    accessibilityLabel='Wallet passphrase'
                    secureTextEntry
                    autoFocus
                    value={passphrase}
                    onChangeText={setPassphrase}
                    style={s.input}
                  />
                  <Action
                    label={busy ? 'Confirming…' : 'Confirm payment'}
                    disabled={busy || !passphrase}
                    onPress={() => confirm(step.quote, step.link)}
                  />
                  <Action label='Cancel' onPress={() => setStep(null)} />
                </View>
              ) : (
                <Action
                  label='Pay from your node wallet'
                  disabled={disabled}
                  onPress={() => start()}
                />
              )}
              {view.balance && (
                <Text style={s.body}>
                  {view.balance.message}
                </Text>
              )}
              {view.balance?.kind === 'heldback' && !step ? (
                <Action
                  label='Use that change anyway'
                  disabled={blocked}
                  onPress={() => start(true)}
                />
              ) : null}
              <Action label='Open node wallet' onPress={onWallet} />
              {payAddress && !mismatch && (
                <>
                  <Text style={s.section}>Pay from another wallet</Text>
                  <Qr value={bitcoinUri(payAddress, due)} />
                  <OpenInWallet uri={bitcoinUri(payAddress, due)} />
                  <Copy label='Payment address' value={payAddress} />
                  <Copy label='Amount in BTC' value={bitcoinAmount(due)} />
                </>
              )}
            </>
          )}
        </>
      )}
    </View>
  )
}
const s = StyleSheet.create({
  page: { padding: 24, gap: 12 },
  heading: { fontSize: 30, fontWeight: '500', color: '#173b58' },
  section: {
    fontSize: 19,
    fontWeight: '500',
    color: '#173b58',
    marginTop: 20,
    marginBottom: 8
  },
  body: { fontSize: 15, lineHeight: 23, color: '#536779', marginVertical: 6 },
  balance: { fontSize: 27, color: '#173b58', marginTop: 8 },
  button: {
    backgroundColor: '#1062a9',
    minHeight: 44,
    justifyContent: 'center',
    alignSelf: 'flex-start',
    paddingHorizontal: 17,
    paddingVertical: 11,
    borderRadius: 5,
    marginVertical: 8
  },
  buttonText: { color: 'white', fontSize: 14 },
  badge: {
    fontSize: 13,
    backgroundColor: '#edf3f9',
    color: '#536779',
    padding: 10
  },
  testnet: { color: '#714b0a', backgroundColor: '#fff0c9' },
  mainnet: { color: '#1f5c45', backgroundColor: '#eef6f1' },
  error: { color: '#9f2f2f', fontSize: 15, lineHeight: 23, marginVertical: 12 },
  copy: { gap: 8, marginVertical: 12 },
  input: {
    borderWidth: 1,
    borderColor: '#dce4ed',
    borderRadius: 5,
    minHeight: 44,
    paddingHorizontal: 12,
    color: '#173b58'
  },
  label: { fontSize: 14, fontWeight: '500', color: '#173b58' },
  code: { fontSize: 13, lineHeight: 21, color: '#536779' },
  payment: {
    marginTop: 16,
    borderTopWidth: 1,
    borderTopColor: '#dce4ed',
    paddingTop: 10
  },
  link: { color: '#1062a9', fontSize: 13, lineHeight: 21, marginTop: 12 }
})
