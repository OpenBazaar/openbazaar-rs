import { useEffect, useState } from "react";
import { GETTING_STARTED_STEPS, TESTNET4_FAUCETS, markGettingStartedDone, type GettingStartedStep } from "../gettingStarted";
import { fetchCoins, type CoinFlags } from "../coins";
import { fetchWallet } from "../nodeWallet";
import { useNodeResource } from "../useNodeResource";
import { CopyAddress } from "./CopyAddress";
import { SECURITY_REPORT } from "../bugReport";

type Props = {
  testnet4: boolean | null;
  coins?: CoinFlags | null;
  onClose: () => void;
  onWallet: () => void;
  onProducts: () => void;
  onStartSelling: () => void;
  onReportBug: () => void;
};

const TESTNET_TITLES: Record<GettingStartedStep, string> = {
  practice: "This alpha uses practice coins",
  wallet: "Your wallet is ready",
  fund: "Get free test coins",
  order: "Place a test order",
  shop: "Open a test shop if you want",
  bugs: "Tell us when something breaks",
};

const MAINNET_TITLES: Record<GettingStartedStep, string> = {
  practice: "This alpha uses real bitcoin",
  wallet: "Back up your recovery phrase",
  fund: "Add bitcoin before you buy",
  order: "Buy or sell with real funds",
  shop: "Open a shop if you want",
  bugs: "Tell us when something breaks",
};

function enabledCoins(coins: CoinFlags | null | undefined): CoinFlags {
  return {
    bitcoin: coins?.bitcoin !== false,
    lightning: coins?.bitcoin !== false && coins?.lightning !== false,
    monero: coins?.monero !== false,
    zcash: coins?.zcash !== false,
  };
}

function coinNames(coins: CoinFlags): string {
  const names = [coins.bitcoin ? "Bitcoin" : "", coins.monero ? "Monero" : "", coins.zcash ? "Zcash" : ""].filter(Boolean);
  if (names.length === 0) return "the coins this node uses";
  if (names.length === 1) return names[0];
  if (names.length === 2) return `${names[0]} and ${names[1]}`;
  return `${names[0]}, ${names[1]}, and ${names[2]}`;
}

function titlesFor(testnet4: boolean, coins: CoinFlags): Record<GettingStartedStep, string> {
  if (testnet4) {
    return coins.bitcoin ? TESTNET_TITLES : { ...TESTNET_TITLES, fund: "Fund the coins you use" };
  }
  if (coins.bitcoin) return MAINNET_TITLES;
  return {
    ...MAINNET_TITLES,
    practice: "This alpha uses real funds",
    fund: "Add funds before you buy",
  };
}

export function GettingStarted({ testnet4, coins: coinsProp, onClose, onWallet, onProducts, onStartSelling, onReportBug }: Props) {
  const [index, setIndex] = useState(0);
  const coinsResource = useNodeResource(fetchCoins, 0, testnet4 !== null);
  const coins = enabledCoins(coinsProp ?? coinsResource.data);
  const wallet = useNodeResource(fetchWallet, 15000, testnet4 === true && coins.bitcoin);
  const step = GETTING_STARTED_STEPS[index];
  const last = index === GETTING_STARTED_STEPS.length - 1;
  const address = wallet.data?.receiveAddress ?? "";
  const titles = titlesFor(testnet4 === true, coins);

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

  if (testnet4 === null) {
    return (
      <div className="ob-guide-overlay" role="dialog" aria-modal="true" aria-labelledby="ob-guide-title">
        <div className="ob-guide">
          <h1 id="ob-guide-title">Getting started</h1>
          <p role="status">Checking which Bitcoin network this node is on…</p>
          <button type="button" className="ob-text-link" onClick={finish}>Skip</button>
        </div>
      </div>
    );
  }

  return (
    <div className="ob-guide-overlay" role="dialog" aria-modal="true" aria-labelledby="ob-guide-title">
      <div className="ob-guide">
        <header className="ob-guide-head">
          <p className="ob-onboarding-step">Step {index + 1} of {GETTING_STARTED_STEPS.length}</p>
          <button type="button" className="ob-text-link" onClick={finish}>Skip</button>
        </header>
        <h1 id="ob-guide-title">{titles[step]}</h1>
        {testnet4 ? <TestnetSteps step={step} coins={coins} address={address} walletError={wallet.error} onWallet={onWallet} onProducts={onProducts} onStartSelling={onStartSelling} onReportBug={onReportBug} finish={finish} /> : <MainnetSteps step={step} coins={coins} onWallet={onWallet} onProducts={onProducts} onStartSelling={onStartSelling} onReportBug={onReportBug} finish={finish} />}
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

function TestnetSteps({
  step,
  coins,
  address,
  walletError,
  onWallet,
  onProducts,
  onStartSelling,
  onReportBug,
  finish,
}: {
  step: GettingStartedStep;
  coins: CoinFlags;
  address: string;
  walletError: string;
  onWallet: () => void;
  onProducts: () => void;
  onStartSelling: () => void;
  onReportBug: () => void;
  finish: () => void;
}) {
  const names = coinNames(coins);
  return (
    <>
      {step === "practice" && (
        <>
          <p>OpenBazaar is running in test mode. The coins in this app are practice coins on a public test network called testnet4. They have no cash value, and nothing you buy or sell here is a real payment.</p>
          <p>Use this network to try shopping and selling. This node is set to use {names}. Do not send real coins to addresses in this app.</p>
        </>
      )}
      {step === "wallet" && (
        <>
          <p>Your node already made a wallet for you. Open Wallet in the sidebar to see the balance and the address that receives coins.</p>
          <p>Keep the backup phrase you wrote down. Anyone with those words can spend the coins in this wallet, even though the coins are only for testing.</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onWallet(); }}>Open Wallet</button>
        </>
      )}
      {step === "fund" && coins.bitcoin && (
        <>
          <p>To pay for a test order, put some free testnet4 coins in your wallet. Copy the receive address below, open a faucet, paste the address, and wait for the coins to arrive. The first confirmation can take several minutes.</p>
          {address ? <CopyAddress value={address} label="Copy receive address" /> : <p role="status">{walletError || "Loading your receive address…"}</p>}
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
      {step === "fund" && !coins.bitcoin && (
        <>
          <p>To pay for a test order, open Wallet and fund {names}. This node has Bitcoin turned off, so the testnet4 bitcoin faucets are not the way to fund it.</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onWallet(); }}>Open Wallet</button>
        </>
      )}
      {step === "order" && (
        <>
          <p>Go to Products and pick a listing. Items marked Demo come from sample stores built into this test network, so you can try checkout even if no other seller is online.</p>
          <p>Choose Buy now, fill in the delivery details the form asks for, and place the order. Then pay from the order screen with {names} in your wallet. Your node asks for the wallet passphrase before it spends.</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onProducts(); }}>Browse products</button>
        </>
      )}
      {step === "shop" && (
        <>
          <p>Selling is optional. If you want to try a shop, open Settings and choose Start selling. Give the store a name, add a photo, and publish a listing.</p>
          <p>{coins.bitcoin ? "A public shop on the test network may ask you to pay a small listing fee in test coins. Fund the wallet first if you plan to sell." : "Directory listing fees still need Bitcoin. Turn Bitcoin on in Settings, Coins, before you publish a public shop."}</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onStartSelling(); }}>Start selling</button>
        </>
      )}
      {step === "bugs" && <BugStep onReportBug={onReportBug} finish={finish} />}
    </>
  );
}

function MainnetSteps({
  step,
  coins,
  onWallet,
  onProducts,
  onStartSelling,
  onReportBug,
  finish,
}: {
  step: GettingStartedStep;
  coins: CoinFlags;
  onWallet: () => void;
  onProducts: () => void;
  onStartSelling: () => void;
  onReportBug: () => void;
  finish: () => void;
}) {
  const names = coinNames(coins);
  return (
    <>
      {step === "practice" && (
        <>
          <p>{coins.bitcoin ? "This alpha is running on Bitcoin mainnet. Payments here use real bitcoin. A mistake can lose funds, and this build is not a finished product." : `This alpha is running on mainnet. Payments here use real ${names}. A mistake can lose funds, and this build is not a finished product.`}</p>
          <p>To practice with coins that have no value, open Settings, Bitcoin, and switch to Testnet4. Each network keeps its own wallet and data.</p>
        </>
      )}
      {step === "wallet" && (
        <>
          <p>{coins.bitcoin ? "Write down the recovery phrase and confirm the words the app asks for before you receive any bitcoin. Wallet will not show a receive address on mainnet until that backup is confirmed." : "Write down the recovery phrase and confirm the words the app asks for before you receive funds. Wallet will not show a receive address on mainnet until that backup is confirmed."}</p>
          <p>Anyone with those words can spend the coins in this wallet. Keep the phrase offline. OpenBazaar cannot recover it for you.</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onWallet(); }}>Open Wallet</button>
        </>
      )}
      {step === "fund" && coins.bitcoin && (
        <>
          <p>After the backup is confirmed, open Wallet and copy the receive address. You can send bitcoin from another wallet, or use Card / Apple Pay in Wallet to buy bitcoin through an outside provider. Those providers have their own identity checks.</p>
          <p>Only send mainnet bitcoin to a mainnet address. Testnet4 coins will not appear in this wallet.</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onWallet(); }}>Open Wallet</button>
        </>
      )}
      {step === "fund" && !coins.bitcoin && (
        <>
          <p>After the backup is confirmed, open Wallet and fund {names}. This node has Bitcoin turned off, so do not send bitcoin and do not use Card / Apple Pay. Those settle as Bitcoin.</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onWallet(); }}>Open Wallet</button>
        </>
      )}
      {step === "order" && (
        <>
          <p>To buy, open Products, pick a listing, choose Buy now, fill in the delivery details, and place the order. Pay from the order screen with {names}. The node asks for the wallet passphrase and a spend confirmation before it sends real funds.</p>
          <p>{coins.bitcoin ? "To sell, open Settings and choose Start selling. Direct bitcoin payments work on mainnet. Moderated escrow stays off on mainnet until that protocol is reviewed." : "To sell, open Settings and choose Start selling. Direct payments in the coins this node uses work on mainnet. Moderated escrow stays off on mainnet until that protocol is reviewed."}</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onProducts(); }}>Browse products</button>
        </>
      )}
      {step === "shop" && (
        <>
          <p>Selling is optional. If you want a shop, open Settings and choose Start selling. Give the store a name, add a photo, and publish a listing.</p>
          <p>{coins.bitcoin ? "A public listing on mainnet may need a directory fee in real bitcoin. Fund the wallet first if you plan to sell. Switch to Testnet4 in Settings, Bitcoin, if you want to practice with test coins." : "Directory listing fees still need Bitcoin. Turn Bitcoin on in Settings, Coins, before you publish a public shop. Switch to Testnet4 in Settings, Bitcoin, if you want to practice with test coins."}</p>
          <button type="button" className="ob-secondary" onClick={() => { finish(); onStartSelling(); }}>Start selling</button>
        </>
      )}
      {step === "bugs" && <BugStep onReportBug={onReportBug} finish={finish} />}
    </>
  );
}

function BugStep({ onReportBug, finish }: { onReportBug: () => void; finish: () => void }) {
  return (
    <>
      <p>If something is confusing or broken, open Settings and choose Report a bug. That opens a GitHub issue with the app version and your operating system already filled in. You can add extra build details if you want. The report never includes keys, backup words, passphrases, or order data.</p>
      <p>If you found a security problem, do not open a public issue. Report it privately instead.</p>
      <p><a className="ob-inline-link" href={SECURITY_REPORT} target="_blank" rel="noreferrer">Report a security issue privately</a></p>
      <button type="button" className="ob-secondary" onClick={() => { finish(); onReportBug(); }}>Report a bug</button>
    </>
  );
}
