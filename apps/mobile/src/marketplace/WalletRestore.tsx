import { useEffect, useState, type FormEvent } from 'react'
import { beginDesktopRestoreRestart, failDesktopRestoreRestart, finishRestoreRestart, restoreRestartState } from '../restoreRestart'
import { NodeApiError } from '../catalog'
import { canRestartNode, restartDesktopNode } from '../homeNode/api'
import { nodeTarget, servedByHomeNode } from '../homeNode/transport'
import { bitcoinAmount } from '../nodeWallet'
import { cancelRestore, fetchRestoreInfo, phraseProblem, phraseWords, stageRestore, type RestoreInfo } from '../walletRestore'
import type { LockStatus } from '../walletLock'
import { FormError, Passphrase, useSubmit } from './WalletLock'

/** Restore needs the node's own machine: a paired device never sends a phrase. */
export function restoreIsRemote(): boolean {
  return servedByHomeNode() || nodeTarget() === 'home'
}

/** The node's restore state, read once. */
export function useRestoreInfo(enabled = true) {
  const [info, setInfo] = useState<RestoreInfo | null>(null)
  useEffect(() => {
    if (!enabled || restoreIsRemote()) return
    let live = true
    void fetchRestoreInfo().then(next => { if (live) setInfo(next) }, () => undefined)
    return () => { live = false }
  }, [enabled])
  return [info, setInfo] as const
}

function networkName(network: string): string {
  return network === 'mainnet' ? 'Mainnet' : network === 'testnet4' ? 'Testnet4' : network
}

/** After a restore is saved: restart the desktop node, or explain how. */
export function RestorePending({ onCancelled }: { onCancelled: (info: RestoreInfo) => void }) {
  const desktop = canRestartNode()
  const [restarting, setRestarting] = useState(false)
  const { busy, error, run } = useSubmit()
  async function restart() {
    setRestarting(true)
    beginDesktopRestoreRestart()
    try {
      await restartDesktopNode()
      finishRestoreRestart()
    } catch (e) {
      failDesktopRestoreRestart()
      setRestarting(false)
      throw e
    }
  }
  if (restarting)
    return (
      <div className='ob-wallet-lock' role='status'>
        <h2>Restarting your node</h2>
        <p>Your node is starting again with the restored wallet. This page reloads when it is ready.</p>
      </div>
    )
  return (
    <div className='ob-wallet-lock'>
      <h2>Restart to finish restoring</h2>
      <p>
        {desktop
          ? 'Your recovery phrase is saved, sealed on this computer. The restored wallet opens when your node starts again.'
          : 'Your recovery phrase is saved, sealed on the node. The restored wallet opens the next time the node starts: quit and reopen OpenBazaar, or restart the OpenBazaar service on your server.'}
      </p>
      <FormError message={error} />
      <div className='ob-form-actions'>
        <button
          className='ob-secondary'
          type='button'
          disabled={busy}
          onClick={() => void run(async () => onCancelled(await cancelRestore()), 'The restore could not be cancelled.')}
        >
          Cancel restore
        </button>
        {desktop ? (
          <button className='ob-primary' type='button' disabled={busy} onClick={() => void run(restart, 'Your node could not restart.')}>
            Restart now
          </button>
        ) : (
          <button
            className='ob-primary'
            type='button'
            disabled={busy}
            onClick={() =>
              void run(async () => {
                const next = await fetchRestoreInfo()
                if (next.pending) throw new Error('The node has not restarted yet.')
                finishRestoreRestart()
                if (restoreRestartState() === 'idle') window.location.reload()
              }, 'The node could not be reached.')
            }
          >
            I restarted it
          </button>
        )}
      </div>
    </div>
  )
}

/**
 * Restore the node wallet from a recovery phrase. The phrase lives only in
 * this form's state until it is sent to the node, and is cleared after.
 */
export function RestoreWallet({ status, onCancel }: { status: LockStatus; onCancel?: () => void }) {
  const [info, setInfo] = useRestoreInfo()
  const [phrase, setPhrase] = useState('')
  const [shown, setShown] = useState(false)
  const [passphrase, setPassphrase] = useState('')
  const [replace, setReplace] = useState(false)
  const [staged, setStaged] = useState(false)
  const [problem, setProblem] = useState('')
  const { busy, error, run } = useSubmit()
  useEffect(() => () => setPhrase(''), [])
  if (restoreIsRemote())
    return (
      <div className='ob-wallet-lock'>
        <h2>Restore on the node's own computer</h2>
        <p>A recovery phrase is never sent from a paired device. Open OpenBazaar on the computer that runs this node to restore a wallet there.</p>
      </div>
    )
  if (staged || info?.pending)
    return <RestorePending onCancelled={next => { setStaged(false); setInfo(next) }} />
  const count = phraseWords(phrase).length
  const needsPassphrase = status.state === 'unlocked'
  const needsConfirm = info?.confirmReplace !== false
  const current = info?.current
  return (
    <form
      className='ob-wallet-lock ob-restore'
      autoComplete='off'
      onSubmit={(e: FormEvent) => {
        e.preventDefault()
        const why = phraseProblem(phrase)
        setProblem(why ?? '')
        if (why || (needsConfirm && !replace) || (needsPassphrase && !passphrase)) return
        void run(async () => {
          try {
            await stageRestore({ phrase, passphrase: needsPassphrase ? passphrase : undefined, confirmReplace: needsConfirm && replace })
          } catch (err) {
            if (err instanceof NodeApiError && err.code === 'confirm_replace') void fetchRestoreInfo().then(setInfo, () => undefined)
            throw err
          } finally {
            setPassphrase('')
          }
          setPhrase('')
          setStaged(true)
        }, 'The wallet could not be restored.')
      }}
    >
      <h2>Restore from a recovery phrase</h2>
      <p>
        Type the 12 or 24 words you wrote down when you set up OpenBazaar. Your node checks them, then restores the
        wallet and store keys they hold{info?.network ? ` on ${networkName(info.network)}` : ''}.
      </p>
      <label className='ob-field ob-restore-phrase'>
        <span>Recovery phrase</span>
        <span className='ob-restore-secret-row'>
          <input
            type={shown ? 'text' : 'password'}
            name='ob-recovery-phrase'
            value={phrase}
            autoFocus
            data-dialog-autofocus
            autoComplete='off'
            autoCapitalize='none'
            autoCorrect='off'
            spellCheck={false}
            data-1p-ignore
            data-lpignore='true'
            aria-invalid={problem ? true : undefined}
            aria-describedby='ob-restore-count'
            placeholder='word1 word2 word3 …'
            onChange={e => { setPhrase(e.target.value); setProblem('') }}
          />
          <button className='ob-secondary' type='button' aria-pressed={shown} onClick={() => setShown(v => !v)}>
            {shown ? 'Hide' : 'Show'}
          </button>
        </span>
      </label>
      <p className='ob-page-intro' id='ob-restore-count'>
        {count === 0 ? 'Separate the words with spaces. Capitals and numbering are ignored.' : `${count} ${count === 1 ? 'word' : 'words'}`}
      </p>
      <FormError message={problem} />
      <div className='ob-restore-scope'>
        <div>
          <h3>Comes back from the phrase</h3>
          <ul>
            <li>Your bitcoin wallet: balance, addresses, and history</li>
            <li>Your store's key, so buyers find the same store</li>
            <li>Monero, Zcash, and Lightning wallet keys</li>
          </ul>
        </div>
        <div>
          <h3>Not in the phrase</h3>
          <ul>
            <li>Listings, store name, and profile</li>
            <li>Orders, sales, and messages</li>
            <li>Lightning channels, followed stores, saved addresses, and settings</li>
          </ul>
        </div>
      </div>
      <p className='ob-page-intro'>
        After restoring, add your store profile and listings again.{' '}
        <strong>Monero and Zcash only scan recent history after a restore</strong> (about the last 2,000 Monero blocks
        and 100 Zcash blocks), so payments in those coins from more than a few days ago may not appear in this app, but
        the phrase still holds those coins. Coins on one network never appear on the
        other: the same words open different addresses on Mainnet and Testnet4.
      </p>
      {needsConfirm && (
        <div className='ob-restore-warning'>
          <p>
            <strong>This replaces the wallet your node uses now.</strong>{' '}
            {current && (current.balanceSats > 0 || current.listings > 0)
              ? `It holds ${bitcoinAmount(current.balanceSats)} BTC${current.listings ? ` and ${current.listings} ${current.listings === 1 ? 'listing' : 'listings'}` : ''}. `
              : ''}
            Its files stay on this computer in a backup folder, but OpenBazaar stops using them. If it holds anything you
            need, write down its recovery phrase first.
          </p>
          <label className='ob-checkbox'>
            <input type='checkbox' checked={replace} onChange={e => setReplace(e.target.checked)} /> Replace the current
            wallet with the restored one
          </label>
        </div>
      )}
      {needsPassphrase && (
        <Passphrase label='Current wallet passphrase' value={passphrase} onChange={setPassphrase} />
      )}
      <FormError message={error} />
      <div className='ob-form-actions'>
        {onCancel && (
          <button className='ob-secondary' type='button' onClick={() => { setPhrase(''); onCancel() }}>
            Back
          </button>
        )}
        <button
          className='ob-primary'
          disabled={busy || !count || (needsConfirm && !replace) || (needsPassphrase && !passphrase)}
        >
          {busy ? 'Checking…' : 'Restore wallet'}
        </button>
      </div>
    </form>
  )
}
