import { useMemo, useState } from "react";
import { deepLinkStore, storefrontUrl } from "../deepLink";
import { fetchProfile } from "../seller";
import { fetchOwnAddress } from "../storeAddress";
import { useNodeResource } from "../useNodeResource";
import { CopyPaymentValue } from "./NodePayments";

/** Shareable store links: clearnet + deep link first, Tor and localhost tucked away. */
export function StoreAddress() {
  const resource = useNodeResource(fetchOwnAddress, 15000, true, address => !!address.onion);
  const profile = useNodeResource(fetchProfile, 0);
  const [open, setOpen] = useState(false);
  const [showTor, setShowTor] = useState(false);
  const [showLocal, setShowLocal] = useState(false);
  const address = resource.data;
  const storeKey = profile.data?.storeKey;
  const clearnet = useMemo(() => (storeKey ? storefrontUrl(storeKey) : null), [storeKey]);
  const deep = useMemo(() => (storeKey ? deepLinkStore(storeKey) : null), [storeKey]);

  if (!address) {
    return resource.error ? <p className="ob-form-error" role="alert">{resource.error}</p> : <p className="ob-meta" role="status">Loading share link…</p>;
  }

  const hasPrimary = Boolean(clearnet || deep);

  return <div className="ob-share-store">
    <h3>Share store</h3>
    {hasPrimary ? <>
      <p className="ob-meta">Send a clearnet page or deep link so someone can open your store. Checkout finishes in the OpenBazaar app.</p>
      <button type="button" className="ob-secondary ob-share-toggle" aria-expanded={open} onClick={() => setOpen(value => !value)}>
        {open ? "Hide store links" : "Share store link"}
      </button>
      {open && <>
        {clearnet && <>
          <CopyPaymentValue label="Share storefront link" value={clearnet}/>
          <p className="ob-meta">A clearnet page anyone can open in a normal browser. Listings are verified before they are shown.</p>
        </>}
        {deep && <>
          <CopyPaymentValue label="OpenBazaar deep link" value={deep}/>
          <p className="ob-meta">Opens this store directly in the OpenBazaar app when it is installed.</p>
        </>}
      </>}
    </> : <>
      <p className="ob-meta">Your shareable clearnet link appears here once your store profile is ready.</p>
    </>}
    {address.onion ? <>
      <button type="button" className="ob-text-link ob-share-local" aria-expanded={showTor} onClick={() => setShowTor(value => !value)}>
        {showTor ? "Hide Tor address" : "Tor address"}
      </button>
      {showTor && <>
        <CopyPaymentValue label="Tor address" value={address.onion}/>
        <p className="ob-meta">They can paste it under Settings → Followed stores, or open it in Tor Browser.</p>
      </>}
    </> : (
      <p className="ob-meta">{address.onTor ? "Your Tor store link appears here once Tor finishes publishing it, usually within a few minutes." : "This node is not on Tor yet, so there is no onion store link. Enable remote access to get one."}</p>
    )}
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
