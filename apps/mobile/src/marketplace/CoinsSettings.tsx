import { useState } from "react";
import { fetchCoins, saveCoins, type CoinFlags, type CoinSettings } from "../coins";
import { useNodeResource } from "../useNodeResource";
import { RailMark, type Rail } from "./RailMark";
import { FormError, useSubmit } from "./WalletLock";

const ROWS: { key: keyof CoinFlags; rail: Rail; title: string; detail: string }[] = [
  { key: "bitcoin", rail: "bitcoin", title: "Bitcoin", detail: "On-chain bitcoin for wallet, checkout, and listings. Turning this off also turns Lightning off, and the node stops Bitcoin network connections after a restart." },
  { key: "lightning", rail: "lightning", title: "Lightning", detail: "Lightning needs Bitcoin. It stays off while Bitcoin is off." },
  { key: "monero", rail: "monero", title: "Monero", detail: "Monero direct pay. A Monero-only node does not join the Bitcoin or Lightning networks." },
  { key: "zcash", rail: "zcash", title: "Zcash", detail: "Shielded Zcash direct pay." },
];

function countOn(coins: CoinFlags): number {
  return Number(coins.bitcoin) + Number(coins.monero) + Number(coins.zcash);
}

/** Settings: which payment coins this node and shop use. */
export function CoinsSettings({ onChanged }: { onChanged?: () => void }) {
  const coins = useNodeResource(fetchCoins, 0);
  const save = useSubmit();
  const [draft, setDraft] = useState<CoinFlags | null>(null);
  const current = draft ?? coins.data;
  async function commit(next: CoinFlags) {
    await save.run(async () => {
      const saved = await saveCoins(next);
      coins.update(saved);
      setDraft(null);
      onChanged?.();
    }, "The coin settings could not be saved.");
  }
  function toggle(key: keyof CoinFlags, on: boolean) {
    if (!current) return;
    const next: CoinFlags = { bitcoin: current.bitcoin, lightning: current.lightning, monero: current.monero, zcash: current.zcash, [key]: on };
    if (!next.bitcoin) next.lightning = false;
    if (countOn(next) === 0) return;
    setDraft(next);
    void commit(next);
  }
  return (
    <div className="ob-settings-page">
      <header className="ob-settings-heading">
        <h1>Coins</h1>
        <p>Turn off coins you do not use. A disabled coin is hidden in the wallet, checkout, and listings. At least one of Bitcoin, Monero, or Zcash stays on. Existing installs keep every coin on until you change this.</p>
      </header>
      {coins.error && <p className="ob-form-error" role="alert">{coins.error}</p>}
      {!current ? (
        <p className="ob-page-intro" role="status">{coins.loading ? "Checking coins…" : "Coin settings unavailable."}</p>
      ) : (
        <section className="ob-settings-card">
          <h2>Payment coins</h2>
          <ul className="ob-payment-rails">
            {ROWS.map((row) => {
              const lockedLightning = row.key === "lightning" && !current.bitcoin;
              const last = row.key !== "lightning" && current[row.key] && countOn(current) === 1;
              return (
                <li key={row.key} className={current[row.key] ? "is-on" : "is-off"}>
                  <div className="ob-payment-rail-head">
                    <strong className="ob-rail" id={`ob-coin-${row.key}`}><RailMark rail={row.rail} />{row.title}</strong>
                    <span className="ob-setting-switch">
                      <input
                        type="checkbox"
                        role="switch"
                        aria-labelledby={`ob-coin-${row.key}`}
                        checked={current[row.key]}
                        disabled={save.busy || lockedLightning || last}
                        onChange={(e) => toggle(row.key, e.target.checked)}
                      />
                      <span />
                    </span>
                  </div>
                  <p>{row.detail}</p>
                  {last && <p className="ob-settings-footnote">Keep at least one of Bitcoin, Monero, or Zcash on.</p>}
                  {lockedLightning && <p className="ob-settings-footnote">Turn Bitcoin on before Lightning.</p>}
                </li>
              );
            })}
          </ul>
          <FormError message={save.error} />
          {coins.data?.restartRequired && (
            <p className="ob-inline-notice" role="status">Restart the node to apply the network change. Until then a coin you turned off stays hidden, and a coin you turned on is not connected yet.</p>
          )}
          <RestartNote coins={coins.data} />
        </section>
      )}
    </div>
  );
}

function RestartNote({ coins }: { coins: CoinSettings | null }) {
  if (!coins) return null;
  if (coins.network.bitcoin) return null;
  return <p className="ob-settings-footnote">This node is not using the Bitcoin network. A public shop can still be discovered without Bitcoin. Moderated escrow still needs Bitcoin, so it stays unavailable while Bitcoin is off. Listing prices stay in sats. Monero prices can still use public bitcoin and monero rate quotes, which are not a Bitcoin network connection.</p>;
}
