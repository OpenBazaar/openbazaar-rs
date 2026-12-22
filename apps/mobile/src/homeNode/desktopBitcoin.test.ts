import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import {
  canRunAsHomeNode,
  desktopBitcoin,
  setDesktopEsplora,
  setDesktopNetwork,
} from "./api.ts";

type Invoke = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

function installShell(invoke: Invoke) {
  (globalThis as { __TAURI_INTERNALS__?: { invoke: Invoke } }).__TAURI_INTERNALS__ = { invoke };
}

afterEach(() => {
  delete (globalThis as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
});

describe("desktop Bitcoin shell API", () => {
  it("is unavailable outside the desktop shell", () => {
    assert.equal(canRunAsHomeNode(), false);
  });

  it("parses desktop_bitcoin and surfaces string invoke errors", async () => {
    const calls: Array<{ command: string; args?: Record<string, unknown> }> = [];
    installShell(async (command, args) => {
      calls.push({ command, args });
      if (command === "desktop_bitcoin") {
        return {
          network: "mainnet",
          savedNetwork: "mainnet",
          envOverride: false,
          esplora: null,
        };
      }
      if (command === "set_desktop_network") {
        throw "Command set_desktop_network not allowed by ACL";
      }
      throw new Error(`unexpected ${command}`);
    });

    assert.equal(canRunAsHomeNode(), true);
    const current = await desktopBitcoin();
    assert.deepEqual(current, {
      network: "mainnet",
      savedNetwork: "mainnet",
      envOverride: false,
      esplora: null,
    });

    await assert.rejects(
      () => setDesktopNetwork("testnet4"),
      (err: unknown) =>
        err instanceof Error && err.message === "Command set_desktop_network not allowed by ACL",
    );
    assert.deepEqual(calls.map(c => c.command), ["desktop_bitcoin", "set_desktop_network"]);
    assert.deepEqual(calls[1].args, { network: "testnet4" });
  });

  it("saves a network switch and custom esplora URLs", async () => {
    installShell(async (command, args) => {
      if (command === "set_desktop_network") {
        assert.equal(args?.network, "testnet4");
        return {
          network: "testnet4",
          savedNetwork: "testnet4",
          envOverride: false,
          esplora: null,
        };
      }
      if (command === "set_desktop_esplora") {
        assert.equal(args?.urls, "https://mempool.space/api");
        return {
          network: "testnet4",
          savedNetwork: "testnet4",
          envOverride: false,
          esplora: "https://mempool.space/api",
        };
      }
      throw new Error(`unexpected ${command}`);
    });

    const switched = await setDesktopNetwork("testnet4");
    assert.equal(switched.savedNetwork, "testnet4");
    const esplora = await setDesktopEsplora("https://mempool.space/api");
    assert.equal(esplora.esplora, "https://mempool.space/api");
  });
});
