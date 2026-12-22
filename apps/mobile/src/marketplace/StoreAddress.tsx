import { useMemo } from "react";
import { deepLinkStore, storefrontUrl } from "../deepLink";
import { fetchProfile } from "../seller";
import { fetchOwnAddress } from "../storeAddress";
import { useNodeResource } from "../useNodeResource";
import { CopyPaymentValue } from "./NodePayments";

/** Shareable clearnet storefront link, deep link, and Tor address for buyers. */
export function StoreAddress() {
  const resource = useNodeResource(fetchOwnAddress, 15000, true, address => !!address.onion);
  const profile = useNodeResource(fetchProfile, 0);
  const address = resource.data;
  const storeKey = profile.data?.storeKey;
  const clearnet = useMemo(() => (storeKey ? storefrontUrl(storeKey) : null), [storeKey]);
  const deep = useMemo(() => (storeKey ? deepLinkStore(storeKey) : null), [storeKey]);

  if (!address) {
    return resource.error ? <p className="ob-form-error" role="alert">{resource.error}</p> : <p className="ob-meta" role="status">Loading your store address…</p>;
  }

  return <>
    {clearnet && <>
      <CopyPaymentValue label="Share storefront link" value={clearnet}/>
      <p className="ob-meta">A clearnet page anyone can open in a normal browser. Listings are verified before they are shown. Buyers complete checkout in the OpenBazaar app.</p>
    </>}
    {deep && <>
      <CopyPaymentValue label="OpenBazaar deep link" value={deep}/>
      <p className="ob-meta">Opens this store directly in the OpenBazaar app when it is installed.</p>
    </>}
    {address.onion ? <>
      <CopyPaymentValue label="Copy Tor address" value={address.onion}/>
      <p className="ob-meta">Hand this onion address to a buyer on Tor. They paste it under Settings, Followed stores. Their node keeps a signed copy of your store, so they still see your listings while you are offline.</p>
    </> : <>
      <h3>Tor address</h3>
      <p className="ob-meta">{address.onTor ? "Your node is still starting on Tor. Your store address shows here once it is published, usually within a few minutes." : "This node is not on Tor, so it has no onion address a buyer elsewhere can use. Start it with --remote to get one."}</p>
    </>}
    {address.local && <>
      <CopyPaymentValue label="Address on this computer" value={address.local}/>
      <p className="ob-meta">Only a node on this same computer can follow your store at this address.</p>
    </>}
  </>;
}
