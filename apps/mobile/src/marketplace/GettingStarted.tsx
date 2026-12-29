import { useEffect, useState } from "react";
import { GETTING_STARTED_STEPS, TESTNET4_FAUCETS, markGettingStartedDone, type GettingStartedStep } from "../gettingStarted";
import { fetchWallet } from "../nodeWallet";
import { useNodeResource } from "../useNodeResource";
import { CopyAddress } from "./CopyAddress";
import { SECURITY_REPORT } from "../bugReport";

type Props = {
  testnet4: boolean | null;
  onClose: () => void;
  onWallet: () => void;
  onProducts: () => void;
  onStartSelling: () => void;
  onReportBug: () => void;
};

const TITLES: Record<GettingStartedStep, string> = {
  practice: "This alpha uses practice coins",
  wallet: "Your wallet is ready",
  fund: "Get free test coins",
  order: "Place a test order",
  shop: "Open a test shop if you want",
  bugs: "Tell us when something breaks",
};

export function GettingStarted({ testnet4, onClose, onWallet, onProducts, onStartSelling, onReportBug }: Props) {
  const [index, setIndex] = useState(0);
  const wallet = useNodeResource(fetchWallet, 15000, testnet4 === true);
  const step = GETTING_STARTED_STEPS[index];
  const last = index === GETTING_STARTED_STEPS.length - 1;
  const address = wallet.data?.receiveAddress ?? "";

  function finish() {
    markGettingStartedDone();
    onClose();
  }

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") finish();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);

  return (
    <div className="ob-guide-overlay" role="dialog" aria-modal="true" aria-labelledby="ob-guide-title">
      <div className="ob-guide">
        <header className="ob-guide-head">
          <p className="ob-onboarding-step">Step {index + 1} of {GETTING_STARTED_STEPS.length}</p>
          <button type="button" className="ob-text-link" onClick={finish}>Skip</button>
        </header>
        <h1 id="ob-guide-title">{TITLES[step]}</h1>
        {step === "practice" && (
          <>
            <p>OpenBazaar is running in test mode. The coins in this app are practice coins on a public test network called testnet4. They have no cash value, and nothing you buy or sell here is a real payment.</p>
            <p>Use this build to try shopping and selling. Do not send real bitcoin to addresses in this app.</p>
            {testnet4 === false && <p className="ob-form-error" role="alert">This node is not on the test network. Stop and check which build you installed before you continue.</p>}
          </>
        )}
        {step === "wallet" && (
          <>
            <p>Your node already made a wallet for you. Open Wallet in the sidebar to see the balance and the address that receives coins.</p>
            <p>Keep the backup phrase you wrote down. Anyone with those words can spend the coins in this wallet, even though the coins are only for testing.</p>
            <button type="button" className="ob-secondary" onClick={() => { finish(); onWallet(); }}>Open Wallet</button>
          </>
        )}
        {step === "fund" && (
          <>
            <p>To pay for a test order, put some free testnet4 coins in your wallet. Copy the receive address below, open a faucet, paste the address, and wait for the coins to arrive. The first confirmation can take several minutes.</p>
            {address ? <CopyAddress value={address} label="Copy receive address" /> : <p role="status">{wallet.error || "Loading your receive address…"}</p>}
            <ul className="ob-guide-faucets">
              {TESTNET4_FAUCETS.map((faucet) => (
                <li key={faucet.href}>
                  <a className="ob-inline-link" href={faucet.href} target="_blank" rel="noreferrer">{faucet.name}</a>
                  <small>{faucet.note} Opens an external website.</small>
                </li>
              ))}
            </ul>
            <p>When the coins show up, Wallet will list them. Refresh if the balance looks stale.</p>
          </>
        )}
        {step === "order" && (
          <>
            <p>Go to Products and pick a listing. Items marked Demo come from sample stores built into this test network, so you can try checkout even if no other seller is online.</p>
            <p>Choose Buy now, fill in the delivery details the form asks for, and place the order. Then pay from the order screen with the test coins in your wallet. Your node asks for the wallet passphrase before it spends.</p>
            <button type="button" className="ob-secondary" onClick={() => { finish(); onProducts(); }}>Browse products</button>
          </>
        )}
        {step === "shop" && (
          <>
            <p>Selling is optional. If you want to try a shop, open Settings and choose Start selling. Give the store a name, add a photo, and publish a listing.</p>
            <p>A public shop on the test network may ask you to pay a small listing fee in test coins. Fund the wallet first if you plan to sell.</p>
            <button type="button" className="ob-secondary" onClick={() => { finish(); onStartSelling(); }}>Start selling</button>
          </>
        )}
        {step === "bugs" && (
          <>
            <p>If something is confusing or broken, open Settings and choose Report a bug. That opens a GitHub issue with the app version and your operating system already filled in. You can add extra build details if you want. The report never includes keys, backup words, passphrases, or order data.</p>
            <p>If you found a security problem, do not open a public issue. Report it privately instead.</p>
            <p><a className="ob-inline-link" href={SECURITY_REPORT} target="_blank" rel="noreferrer">Report a security issue privately</a></p>
            <button type="button" className="ob-secondary" onClick={() => { finish(); onReportBug(); }}>Report a bug</button>
          </>
        )}
        <div className="ob-form-actions ob-guide-actions">
          <button type="button" className="ob-secondary" disabled={index === 0} onClick={() => setIndex((n) => n - 1)}>Back</button>
          {last
            ? <button type="button" className="ob-primary" onClick={finish}>Done</button>
            : <button type="button" className="ob-primary" onClick={() => setIndex((n) => n + 1)}>Next</button>}
        </div>
        <p className="ob-guide-later">You can open this guide again from Settings, Getting started.</p>
      </div>
    </div>
  );
}
