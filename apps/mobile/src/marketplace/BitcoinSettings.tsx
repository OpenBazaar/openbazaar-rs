import { useEffect, useState, type FormEvent } from 'react'
import { fetchNetwork, type NetworkInfo } from '../nodeWallet'
import {
  canRunAsHomeNode,
  desktopBitcoin,
  setDesktopEsplora,
  setDesktopNetwork,
  type DesktopBitcoin
} from '../homeNode/api'
import { useNodeResource } from '../useNodeResource'
import { FormError, useSubmit } from './WalletLock'

/** Settings: which Bitcoin network this node runs on, and the chain servers it may use. */
export function BitcoinSettings() {
  const network = useNodeResource(fetchNetwork, 15000)
  const desktop = canRunAsHomeNode()
  const [shell, setShell] = useState<DesktopBitcoin | null>(null)
  const [choice, setChoice] = useState<'mainnet' | 'testnet4'>('mainnet')
  const [esplora, setEsplora] = useState('')
  const [shellError, setShellError] = useState('')
  const save = useSubmit()
  useEffect(() => {
    if (!desktop) return
    let alive = true
    void desktopBitcoin()
      .then(next => {
        if (!alive || !next) return
        setShell(next)
        setChoice(next.savedNetwork)
        setEsplora(next.esplora ?? '')
        setShellError('')
      })
      .catch(err => {
        if (!alive) return
        setShellError(err instanceof Error ? err.message : 'Could not read the desktop Bitcoin settings.')
      })
    return () => { alive = false }
  }, [desktop])

  const info = network.data
  const running = info?.network === 'testnet4' ? 'testnet4' : info?.network === 'mainnet' ? 'mainnet' : null

  async function applyNetwork(next: 'mainnet' | 'testnet4') {
    setChoice(next)
    if (!desktop || shell?.envOverride || next === shell?.savedNetwork) return
    await save.run(async () => {
      const saved = await setDesktopNetwork(next)
      setShell(saved)
      setChoice(saved.savedNetwork)
      await network.refresh()
      // A real desktop restart drops the loopback pairing cookie and catalog;
      // reload reconnects cleanly. Playwright's mock shell skips the reload.
      const mock = (globalThis as { __MOCK_SHELL__?: unknown }).__MOCK_SHELL__
      if (!mock && typeof location !== 'undefined') location.reload()
    }, 'The node could not switch networks.')
  }

  function applyEsplora(event: FormEvent) {
    event.preventDefault()
    void save.run(async () => {
      const saved = await setDesktopEsplora(esplora)
      setShell(saved)
      setEsplora(saved.esplora ?? '')
      await network.refresh()
    }, 'The chain servers could not be saved.')
  }

  return (
    <div className='ob-settings-page'>
      <header className='ob-settings-heading'>
        <h1>Bitcoin</h1>
        <p>Mainnet holds real bitcoin. Testnet4 holds test coins with no value. Each network keeps its own wallet, keys, and orders.</p>
      </header>
      {(save.error || shellError || network.error) && <FormError message={save.error || shellError || network.error || ''} />}
      {save.busy && (
        <p className='ob-settings-status' role='status' aria-live='polite'>
          Switching network &amp; restarting node…
        </p>
      )}
      <section className='ob-settings-card' aria-labelledby='ob-btc-network'>
        <header className='ob-settings-card-heading'>
          <h2 id='ob-btc-network'>Network</h2>
          <p>{running === 'testnet4' ? 'This node is on Testnet4 · test coins, no value.' : running === 'mainnet' ? 'This node is on Mainnet.' : 'Checking the node…'}</p>
        </header>
        {desktop ? (
          <div className='ob-form-stack'>
            <label className='ob-field'>
              <span>Bitcoin network</span>
              <select
                aria-label='Bitcoin network'
                value={choice}
                disabled={save.busy || !!shell?.envOverride}
                onChange={event => void applyNetwork(event.target.value === 'testnet4' ? 'testnet4' : 'mainnet')}
              >
                <option value='mainnet'>Mainnet</option>
                <option value='testnet4'>Testnet4</option>
              </select>
            </label>
            {shell?.envOverride ? (
              <p className='ob-settings-footnote'>OB_NETWORK is set, so it chooses the network until you unset it.</p>
            ) : (
              <p className='ob-settings-footnote'>Changing the network restarts the node. The other network’s wallet is left untouched.</p>
            )}
          </div>
        ) : (
          <p className='ob-settings-footnote'>Start the node with <code>--network testnet4</code> or <code>OB_NETWORK=testnet4</code> for test coins. With neither, the node runs on mainnet.</p>
        )}
      </section>
      <section className='ob-settings-card' aria-labelledby='ob-btc-chain'>
        <header className='ob-settings-card-heading'>
          <h2 id='ob-btc-chain'>Chain servers</h2>
          <p>By default the node reads compact block filters from Bitcoin peers. Name Esplora servers only when you want this node to use them instead.</p>
        </header>
        <ChainStatus info={info} />
        {desktop ? (
          <form onSubmit={applyEsplora} className='ob-form-stack'>
            <label className='ob-field'>
              <span>Custom chain servers</span>
              <input
                value={esplora}
                onChange={event => setEsplora(event.target.value)}
                placeholder='https://mempool.space/api,https://blockstream.info/api'
                aria-label='Custom chain servers'
              />
            </label>
            <p className='ob-settings-footnote'>Comma-separated http or https URLs. Leave this empty to use compact filters again. Saving restarts the node.</p>
            <div className='ob-form-actions'>
              <button type='submit' className='ob-primary' disabled={save.busy}>{save.busy ? 'Restarting…' : 'Save chain servers'}</button>
            </div>
          </form>
        ) : (
          <p className='ob-settings-footnote'>On a home node, pass <code>--esplora URL,URL</code> when you start <code>ob-node serve</code>.</p>
        )}
      </section>
    </div>
  )
}

function ChainStatus({ info }: { info: NetworkInfo | null }) {
  if (!info) return null
  const servers = info.chainBackend
  return (
    <p className='ob-settings-footnote'>
      {info.publicChainServer
        ? 'A public chain server is supplying the tip, fees, and broadcasts while no filter peer answers.'
        : servers
          ? 'This node is reading the chain through its configured source.'
          : 'Chain status is not available yet.'}
    </p>
  )
}
