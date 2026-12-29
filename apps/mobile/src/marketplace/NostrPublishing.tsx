import { useEffect, useState } from "react";
import { paired } from "../catalog";
import { FormError, useSubmit } from "./WalletLock";

type NostrStatus = {
  enabled: boolean;
  relays: string[];
  gatewayOrigin: string;
  npub: string | null;
  storeKey: string;
  lastPublishedAt: number | null;
  lastError: string | null;
  lastCount: number;
  publishedCount: number;
};

function record(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error("Could not read Nostr settings.");
  return value as Record<string, unknown>;
}

function parseStatus(value: unknown): NostrStatus {
  const body = record(value);
  const relays = Array.isArray(body.relays) ? body.relays.filter((r): r is string => typeof r === "string") : [];
  return {
    enabled: body.enabled === true,
    relays,
    gatewayOrigin: typeof body.gatewayOrigin === "string" ? body.gatewayOrigin : "https://shop.openbazaar.org",
    npub: typeof body.npub === "string" ? body.npub : null,
    storeKey: typeof body.storeKey === "string" ? body.storeKey : "",
    lastPublishedAt: typeof body.lastPublishedAt === "number" ? body.lastPublishedAt : null,
    lastError: typeof body.lastError === "string" ? body.lastError : null,
    lastCount: typeof body.lastCount === "number" ? body.lastCount : 0,
    publishedCount: typeof body.publishedCount === "number" ? body.publishedCount : 0,
  };
}

function json(method: string, body: unknown): RequestInit {
  return { method, headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) };
}

async function fetchNostr(): Promise<NostrStatus> {
  return parseStatus(await paired("/store/nostr"));
}

async function saveNostr(body: Record<string, unknown>): Promise<NostrStatus> {
  return parseStatus(await paired("/store/nostr", json("PUT", body)));
}

async function syncNostr(): Promise<NostrStatus> {
  return parseStatus(await paired("/store/nostr/sync", { method: "POST", body: "{}" }));
}

function formatWhen(unix: number | null): string {
  if (!unix) return "Never";
  try {
    return new Date(unix * 1000).toLocaleString();
  } catch {
    return "Unknown";
  }
}

/** Opt-in NIP-99 listing publisher controls in Store settings. */
export function NostrPublishing() {
  const [status, setStatus] = useState<NostrStatus | null>(null);
  const [relaysText, setRelaysText] = useState("");
  const [loadError, setLoadError] = useState("");
  const submit = useSubmit();

  useEffect(() => {
    let alive = true;
    void fetchNostr()
      .then(next => {
        if (!alive) return;
        setStatus(next);
        setRelaysText(next.relays.join("\n"));
      })
      .catch(err => {
        if (!alive) return;
        setLoadError(err instanceof Error ? err.message : "Could not load Nostr settings.");
      });
    return () => { alive = false; };
  }, []);

  async function toggle(enabled: boolean) {
    await submit.run(async () => {
      const next = await saveNostr({ enabled });
      setStatus(next);
      setRelaysText(next.relays.join("\n"));
    }, "Could not update Nostr publishing.");
  }

  async function saveRelays() {
    const relays = relaysText.split(/[\n,]+/).map(s => s.trim()).filter(Boolean);
    await submit.run(async () => {
      const next = await saveNostr({ relays });
      setStatus(next);
      setRelaysText(next.relays.join("\n"));
    }, "Could not save relays.");
  }

  async function sync() {
    await submit.run(async () => {
      const next = await syncNostr();
      setStatus(next);
      setRelaysText(next.relays.join("\n"));
    }, "Could not sync listings to Nostr.");
  }

  if (loadError) return <p className="ob-form-error" role="alert">{loadError}</p>;
  if (!status) return <p className="ob-meta" role="status">Loading Nostr settings…</p>;

  return (
    <section className="ob-settings-card" aria-labelledby="ob-nostr-heading">
      <header className="ob-settings-card-heading">
        <h2 id="ob-nostr-heading">Nostr Publishing (NIP-99)</h2>
        <p>Optionally publish your signed listings as Nostr classified events so Nostr clients can discover them. Off by default.</p>
      </header>
      <div className="ob-setting-row">
        <div>
          <strong>Publish listings to Nostr</strong>
          <span>Off by default. When on, signed listings are published as NIP-99 events.</span>
        </div>
        <label className="ob-setting-switch">
          <span className="ob-sr-only">Publish listings to Nostr</span>
          <input
            type="checkbox"
            role="switch"
            aria-label="Publish listings to Nostr"
            checked={status.enabled}
            disabled={submit.busy}
            onChange={e => void toggle(e.target.checked)}
          />
          <span aria-hidden="true" />
        </label>
      </div>
      {status.npub && <p className="ob-meta">npub: <code>{status.npub}</code></p>}
      <label className="ob-field ob-field-wide">
        <span>Relays (one per line)</span>
        <textarea
          value={relaysText}
          rows={4}
          disabled={submit.busy}
          onChange={e => setRelaysText(e.target.value)}
          spellCheck={false}
          autoCapitalize="off"
        />
      </label>
      <div className="ob-form-actions">
        <button type="button" className="ob-secondary" disabled={submit.busy} onClick={() => void saveRelays()}>Save relays</button>
        <button type="button" className="ob-primary" disabled={submit.busy || !status.enabled} onClick={() => void sync()}>
          {submit.busy ? "Working…" : "Sync listings to Nostr"}
        </button>
      </div>
      <p className="ob-meta">Last published: {formatWhen(status.lastPublishedAt)} · {status.publishedCount || status.lastCount} listings</p>
      {status.lastError && <p className="ob-form-error" role="alert">{status.lastError}</p>}
      <FormError message={submit.error} />
    </section>
  );
}
