import { useState, type FormEvent } from 'react'
import { enableZcash, fetchZecBackend, fetchZecStores, setStoreAcceptsZec, type ZecBackend, type ZecStores } from '../zec'
import { useNodeResource } from '../useNodeResource'
import { RailMark } from './RailMark'
import { FormError, useSubmit } from './WalletLock'

const BACKEND_LABEL: Record<ZecBackend['backend'], string> = {
  none: 'Off',
  'own-node': 'Your own indexer',
  'remote-indexer': 'A remote indexer',
  mock: 'A test chain'
}

/** Seller settings: which stores take Zcash, and the indexer the node reads blocks from. */
export function ZcashSettings() {
  const backend = useNodeResource(fetchZecBackend, 15000)
  const stores = useNodeResource(fetchZecStores, 30000)
  const toggle = useSubmit()
  const [indexerUrl, setIndexerUrl] = useState('http://127.0.0.1:8137')
  const zec = backend.data
  function submitEnable(e: FormEvent) {
    e.preventDefault()
    void toggle.run(async () => {
      backend.update(await enableZcash(indexerUrl))
      await stores.refresh()
    }, 'Zcash could not be enabled.')
  }
  async function accept(seller: string, on: boolean) {
    await toggle.run(async () => {
      stores.update(await setStoreAcceptsZec(seller, on))
    }, 'The store could not be signed again.')
  }
  return (
    <div className='ob-settings-page'>
      <header className='ob-settings-heading'>
        <h1 className='ob-rail'><RailMark rail='zcash' /> Zcash</h1>
        <p>Take Zcash for direct orders. Each order gets its own shielded address, and the payment lands in Ironwood. Escrow stays on bitcoin.</p>
      </header>
      {(backend.error || stores.error) && <p className='ob-form-error' role='alert'>{backend.error || stores.error}</p>}
      {!zec ? (
        <p className='ob-page-intro' role='status'>{backend.loading ? 'Checking Zcash…' : 'Zcash status unavailable.'}</p>
      ) : !zec.enabled ? (
        <>
        <section className='ob-settings-card'>
          <h2>Zcash is off on this node</h2>
          <p>
            Connect a Zcash indexer URL (Zebra + Zaino locally, or a public indexer over Tor) to enable Zcash on the fly.
            {zec.network === 'testnet' ? ' On testnet4 the node pays on Zcash testnet.' : ' On mainnet with Tor, the node uses public indexers. You can name a different server.'}
          </p>
          <form onSubmit={submitEnable} className='ob-form-stack'>
            <label className='ob-field'>
              <span>Zcash indexer URL</span>
              <input value={indexerUrl} onChange={e => setIndexerUrl(e.target.value)} placeholder='http://127.0.0.1:8137' required />
            </label>
            <FormError message={toggle.error} />
            <div className='ob-form-actions'>
              <button type='submit' className='ob-primary' disabled={toggle.busy || !indexerUrl.trim()}>
                {toggle.busy ? 'Enabling…' : 'Enable Zcash'}
              </button>
            </div>
          </form>
        </section>
        {/* A store whose record still takes Zcash: say that its Zcash orders are declined, and let it be switched off. */}
        {stores.data?.stores.some(store => store.problem) && (
          <StoresCard stores={stores.data.stores.filter(store => store.problem)} busy={toggle.busy} error={toggle.error} onAccept={accept} />
        )}
        </>
      ) : (
        <>
          <IndexerCard zec={zec} />
          {stores.data && <StoresCard stores={stores.data.stores} busy={toggle.busy} error={toggle.error} onAccept={accept} />}
          <section className='ob-settings-card' aria-labelledby='ob-zec-reveals'>
            <h2 id='ob-zec-reveals'>Who sees what</h2>
            <p>{zec.reveals}</p>
            <p className='ob-settings-footnote'>
              The node finds payments by trying every new output with its viewing key, which stays on this node. Buyers see one address per order, and addresses are not linkable to each other.
            </p>
          </section>
        </>
      )}
    </div>
  )
}

function StoresCard({ stores, busy, error, onAccept }: { stores: ZecStores['stores']; busy: boolean; error: string; onAccept: (seller: string, on: boolean) => Promise<void> }) {
  return (
    <section className='ob-settings-card' aria-labelledby='ob-zec-stores'>
      <header className='ob-settings-card-heading'>
        <h2 id='ob-zec-stores'>Stores that take Zcash</h2>
        <p>Turning Zcash on signs the store record again so buyers see it at checkout.</p>
      </header>
      {stores.length === 0 && <p className='ob-page-intro'>No store on this node can take Zcash yet.</p>}
      {!stores.some(store => store.own) && <p className='ob-page-intro'>Your store shows here once it is open. Open it in Store settings.</p>}
      {stores.map(store => (
        <div className='ob-setting-row' key={store.seller}>
          <label htmlFor={`ob-zec-${store.seller}`}>
            <strong>{store.seller}</strong>
            <span>{store.own ? 'Your store. People still on the first release, v0.1.0-alpha.1, will not see it while Zcash is on, until they update.' : 'Demo store on this node'}</span>
            {store.problem && <span className='ob-form-error' role='alert'>Zcash orders are declined for now. {store.problem}</span>}
          </label>
          <span className='ob-setting-switch'>
            <input id={`ob-zec-${store.seller}`} type='checkbox' role='switch' checked={store.acceptsZec} disabled={busy} onChange={e => void onAccept(store.seller, e.target.checked)} />
            <span />
          </span>
        </div>
      ))}
      <FormError message={error} />
      <p className='ob-settings-footnote'>
        A buyer on another node who chooses Zcash gets a shielded address and a ZEC amount from this node, at this node's rate, good for one hour. This node watches the address and marks the sale paid after 30 confirmations.
      </p>
    </section>
  )
}

function IndexerCard({ zec }: { zec: ZecBackend }) {
  const behind = zec.tip != null && zec.scannedHeight != null ? zec.tip - zec.scannedHeight : null
  return (
    <section className='ob-settings-card' aria-labelledby='ob-zec-indexer'>
      <header className='ob-settings-card-heading'>
        <h2 id='ob-zec-indexer'>Indexer</h2>
        <p>Zcash {zec.network}</p>
      </header>
      <dl className='ob-spend-terms'>
        <dt>Source</dt>
        <dd>
          {BACKEND_LABEL[zec.backend]}
          {zec.proxied ? ' over Tor' : ''}
        </dd>
        {zec.servers.length > 0 && (
          <>
            <dt>Servers</dt>
            <dd><code>{zec.servers.join(', ')}</code></dd>
          </>
        )}
        {zec.software && (
          <>
            <dt>Runs</dt>
            <dd>{zec.software}</dd>
          </>
        )}
        <dt>Scanned</dt>
        <dd>
          <span className={`ob-status-dot ${zec.error ? 'is-offline' : behind === 0 ? '' : 'is-loading'}`} aria-hidden='true' />{' '}
          {zec.scannedHeight == null
            ? 'Not yet'
            : `Block ${zec.scannedHeight.toLocaleString()}${zec.tip != null ? ` of ${zec.tip.toLocaleString()}` : ''}`}
        </dd>
      </dl>
      {zec.error && <p className='ob-form-error' role='alert'>{zec.error}</p>}
    </section>
  )
}
