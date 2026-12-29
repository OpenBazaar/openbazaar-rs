import { directoryFeeChanges, directoryFeeStatus, directoryHeadRefusal, epochWords, fetchDirectoryFee } from "../directoryFee";
import { useNodeResource } from "../useNodeResource";
import { CopyAddress } from "./CopyAddress";

/** Where this store's directory fee is paid. The address names this store, so a payment from anywhere lists it. */
export function DirectoryListing() {
  const resource = useNodeResource(fetchDirectoryFee, 15000);
  const fee = resource.data;
  const refusal = fee?.available ? directoryHeadRefusal(fee) : null;
  const free = fee && !fee.available && fee.reason === "This store is discoverable for free.";
  return <section className="ob-store-section" aria-labelledby="ob-directory-listing-title">
    <h2 id="ob-directory-listing-title">{free ? "Discovery" : "Directory listing"}</h2>
    {!fee ? resource.error ? <p className="ob-form-error" role="alert">{resource.error}</p> : <p role="status">Loading…</p>
      : !fee.available ? <p className="ob-field-hint">{fee.reason}</p>
      : <>
        <p className="ob-field-hint">This fee is optional curation. Other nodes can already find this shop without it. Paying {fee.sats.toLocaleString("en-US")} sats every {epochWords(fee.epochBlocks)} adds the store to the curated directory. This node does not pay the fee. Pay this address from any wallet, exchange, or swap service. The address belongs to this store, so the payment cannot list anyone else.</p>
        <CopyAddress value={fee.address} label="Copy fee address"/>
        <p role="status">{directoryFeeStatus(fee)}</p>
        {directoryFeeChanges(fee).map(change => <p className="ob-field-hint" key={change}>{change}</p>)}
        {refusal && <p className="ob-form-error" role="alert">{refusal}</p>}
      </>}
  </section>;
}
