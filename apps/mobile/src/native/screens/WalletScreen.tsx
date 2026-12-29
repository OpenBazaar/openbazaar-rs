import { useEffect, useRef, useState } from "react";
import { Alert, Linking, ScrollView, Text } from "react-native";
import * as Clipboard from "expo-clipboard";

import { bitcoinUri, newWalletAddress } from "../../nodeWallet.ts";
import { Qr } from "../../NativePayments.tsx";
import { collectionValue } from "../../homeNode/replica.ts";
import { AvoidKeyboard } from "../keyboard.tsx";
import { sync, useSession } from "../session.ts";
import { Button, Card, formatBtc, Notice, Row, ui } from "../ui.tsx";

type WalletDoc = { network?: string; balance?: Record<string, number>; receiveAddress?: string; lastSync?: number | null; syncError?: string | null };

async function openBitcoinUri(uri: string) {
  try {
    const supported = await Linking.canOpenURL(uri);
    if (!supported) {
      Alert.alert("No bitcoin wallet found", "Install a bitcoin wallet app, or copy the address below.");
      return;
    }
    await Linking.openURL(uri);
  } catch {
    Alert.alert("Could not open wallet", "Copy the address below, then paste it into your wallet app.");
  }
}

export function WalletScreen() {
  const session = useSession();
  const wallet = collectionValue(session.replica, "wallet") as WalletDoc | null;
  const error = session.replica.collections.wallet?.error;
  const [fresh, setFresh] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const address = fresh ?? wallet?.receiveAddress ?? null;
  const copyTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useEffect(() => {
    setMessage(null);
    return () => clearTimeout(copyTimer.current);
  }, [address]);
  const balance = wallet?.balance ?? {};
  return (
    <AvoidKeyboard>
    <ScrollView contentContainerStyle={ui.screen}>
      <Text style={ui.title}>Wallet</Text>
      {wallet?.network === "testnet4" ? <Notice text="Testnet4: test coins with no value." /> : wallet?.network === "mainnet" ? <Notice text="Mainnet: this alpha uses real bitcoin. Confirm the recovery phrase backup before receiving." /> : null}
      {error ? <Notice tone="error" text={error.code === "locked" ? "The wallet is locked on your node. Unlock it under Node to see a fresh balance." : `The wallet did not sync (${error.code}).`} /> : null}
      {!wallet ? <Notice text="The wallet has not synced to this phone yet." /> : null}
      {wallet ? (
        <Card title="Balance">
          <Row label="Spendable" value={formatBtc(balance.spendableSats ?? 0)} />
          <Row label="Pending" value={formatBtc(balance.pendingSats ?? 0)} />
          <Row label="Total" value={formatBtc(balance.totalSats ?? 0)} />
          <Row label="Chain sync" value={wallet.lastSync ? new Date(wallet.lastSync * 1000).toLocaleString() : "not yet"} />
        </Card>
      ) : null}
      {address ? (
        <Card title="Receive">
          <Qr value={bitcoinUri(address)} />
          <Button label="Open in wallet" kind="plain" onPress={() => void openBitcoinUri(bitcoinUri(address))} />
          <Text selectable style={ui.subtitle}>
            {address}
          </Text>
          <Button label={message ?? "Copy address"} kind="plain" onPress={() => void Clipboard.setStringAsync(address).then(() => { setMessage("Copied"); clearTimeout(copyTimer.current); copyTimer.current = setTimeout(() => setMessage(null), 2000); }, () => setMessage("Copy failed; select the address"))} />
          <Button
            label="New address"
            kind="plain"
            busy={busy}
            onPress={async () => {
              setBusy(true);
              try {
                setFresh((await newWalletAddress()).address);
                void sync();
              } catch (err) {
                setMessage(err instanceof Error ? err.message : "No new address");
              } finally {
                setBusy(false);
              }
            }}
          />
        </Card>
      ) : null}
      <Text style={ui.muted}>Paying from this phone always asks for your wallet passphrase. A paired phone alone cannot spend.</Text>
    </ScrollView>
    </AvoidKeyboard>
  );
}
