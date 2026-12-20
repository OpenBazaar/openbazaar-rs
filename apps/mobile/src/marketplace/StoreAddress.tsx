import { useState } from "react";
import { fetchOwnAddress } from "../storeAddress";
import { useNodeResource } from "../useNodeResource";
import { CopyPaymentValue } from "./NodePayments";

/** Shareable store links for the seller storefront: onion first, localhost tucked away. */
export function StoreAddress() {
  const resource = useNodeResource(fetchOwnAddress, 15000, true, address => !!address.onion);
  const [open, setOpen] = useState(false);
  const [showLocal, setShowLocal] = useState(false);
  const address = resource.data;
  if (!address) return resource.error ? <p className="ob-form-error" role="alert">{resource.error}</p> : <p className="ob-meta" role="status">Loading share link…</p>;

  return <div className="ob-share-store">
    <h3>Share store</h3>
    {address.onion ? <>
      <p className="ob-meta">Send this link so someone can open or follow your store.</p>
      <button type="button" className="ob-secondary ob-share-toggle" aria-expanded={open} onClick={() => setOpen(value => !value)}>
        {open ? "Hide store link" : "Share store link"}
      </button>
      {open && <>
        <CopyPaymentValue label="Store link" value={address.onion}/>
        <p className="ob-meta">They can paste it under Settings → Followed stores, or open it in Tor Browser.</p>
      </>}
    </> : <>
      <p className="ob-meta">{address.onTor ? "Your public store link appears here once Tor finishes publishing it, usually within a few minutes." : "This node is not on Tor yet, so there is no public store link. Enable remote access to get one."}</p>
    </>}
    {address.local && <>
      <button type="button" className="ob-text-link ob-share-local" aria-expanded={showLocal} onClick={() => setShowLocal(value => !value)}>
        {showLocal ? "Hide local address" : "Local address"}
      </button>
      {showLocal && <>
        <CopyPaymentValue label="Local address" value={address.local}/>
        <p className="ob-meta">Only works for a node on this same computer.</p>
      </>}
    </>}
  </div>;
}
