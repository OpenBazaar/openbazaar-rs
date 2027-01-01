import { useLayoutEffect, useRef, useSyncExternalStore } from 'react'
import { createPortal } from 'react-dom'
import { restoreRestartState, retryRestoreRestart, subscribeRestoreRestart } from '../restoreRestart'

/** Covers the previous wallet's screens while the node restarts after a restore. */
export function RestoreRestartNotice() {
  const state = useSyncExternalStore(subscribeRestoreRestart, restoreRestartState, () => 'idle' as const)
  const dialog = useRef<HTMLDialogElement>(null)
  const visible = state === 'restarting' || state === 'reloading' || state === 'timedout'
  useLayoutEffect(() => {
    const current = dialog.current
    if (!visible || !current) return
    current.showModal()
    return () => current.close()
  }, [visible])
  if (!visible || typeof document === 'undefined') return null
  return createPortal(
    <dialog
      ref={dialog}
      className="ob-pay-confirm ob-restore-restart"
      aria-label="Restoring your wallet"
      onCancel={event => event.preventDefault()}
    >
      <div role="status" aria-live="polite">
        <h2>{state === 'timedout' ? 'Your node is taking longer to restart' : 'Waiting for your node to restart'}</h2>
        <p>
          {state === 'timedout'
            ? 'Your recovery phrase is saved on the node. Check that OpenBazaar or the OpenBazaar service is running. This page will open the restored wallet automatically when the node is back.'
            : 'This page will open the restored wallet automatically when your node is ready.'}
        </p>
      </div>
      {state === 'timedout' && (
        <div className="ob-form-actions">
          <button type="button" className="ob-primary" onClick={retryRestoreRestart}>Check again</button>
        </div>
      )}
    </dialog>,
    document.querySelector('.ob-app') ?? document.body
  )
}
