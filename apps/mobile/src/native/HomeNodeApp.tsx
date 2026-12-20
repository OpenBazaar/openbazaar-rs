import "./polyfills.ts";
import "./push.ts";
import "./background.ts";

import { useEffect, useState, type ComponentType } from "react";
import { ActivityIndicator, AppState, Image, Linking, Pressable, StyleSheet, Text, useWindowDimensions, View } from "react-native";
import { SafeAreaProvider, SafeAreaView } from "react-native-safe-area-context";

import { scheduleBackgroundChecks } from "./background.ts";
import { BuyerLightApp } from "./BuyerLightApp.tsx";
import { ConnectionBadge } from "./ConnectionBadge.tsx";
import { Onboarding } from "./Onboarding.tsx";
import { listenForWakes } from "./push.ts";
import { NativeIcon, type IconName } from "./icons.tsx";
import { NodeScreen } from "./screens/NodeScreen.tsx";
import { OrdersScreen } from "./screens/OrdersScreen.tsx";
import { SettingsScreen } from "./screens/SettingsScreen.tsx";
import { StoreScreen } from "./screens/StoreScreen.tsx";
import { WalletScreen } from "./screens/WalletScreen.tsx";
import { remoteRoleNotice } from "./remoteRole.ts";
import { ensureTor, torStatus } from "./channels.ts";
import { boot, retryConnection, sync, useSession } from "./session.ts";
import { Button, LINE, MUTED, NAVY, PAGE, ui } from "./ui.tsx";
import { useAppLock } from "./useAppLock.ts";

type Tab = "shop" | "store" | "orders" | "wallet" | "node" | "settings";
const TABS: { id: Tab; label: string; short: string; icon: IconName }[] = [
  { id: "shop", label: "Shop", short: "Shop", icon: "compass" },
  { id: "store", label: "Store", short: "Store", icon: "bag" },
  { id: "orders", label: "Orders", short: "Orders", icon: "book" },
  { id: "wallet", label: "Wallet", short: "Wallet", icon: "wallet" },
  { id: "node", label: "Node", short: "Node", icon: "globe" },
  { id: "settings", label: "Settings", short: "More", icon: "settings" },
];
const SYNC_EVERY_MS = 2 * 60 * 1000;

function usePairingLink(): string | null {
  const [link, setLink] = useState<string | null>(null);
  useEffect(() => {
    void Linking.getInitialURL().then(url => url && setLink(url));
    const subscription = Linking.addEventListener("url", ({ url }) => setLink(url));
    return () => subscription.remove();
  }, []);
  return link && /^openbazaar:\/\/pair\?/i.test(link) ? link : null;
}

/** Deliver `openbazaar://store/...` links into the embedded shop once it mounts. */
function useStoreDeepLink() {
  useEffect(() => {
    const deliver = (url: string | null | undefined) => {
      if (!url || !/^openbazaar:\/\/store\//i.test(url)) return;
      const w = globalThis as typeof globalThis & { __obDeepLink?: (u: string) => void };
      if (typeof w.__obDeepLink === "function") w.__obDeepLink(url);
      else {
        (w as { __obPendingDeepLink?: string }).__obPendingDeepLink = url;
      }
    };
    void Linking.getInitialURL().then(deliver);
    const subscription = Linking.addEventListener("url", ({ url }) => deliver(url));
    return () => subscription.remove();
  }, []);
}

/** Sync on open, on every return to the foreground, and every two minutes while open. */
function useSyncWhileOpen(paired: boolean) {
  useEffect(() => {
    if (!paired) return;
    void sync();
    void scheduleBackgroundChecks().catch(() => null);
    const stopWakes = listenForWakes();
    const timer = setInterval(() => AppState.currentState === "active" && void sync(), SYNC_EVERY_MS);
    const subscription = AppState.addEventListener("change", next => {
      if (next !== "active") return;
      // Re-verify Tor/home-node readiness after backgrounding, then sync.
      void (async () => {
        try {
          await ensureTor();
          if (torStatus().state !== "ready") await retryConnection();
          else await sync();
        } catch {
          await retryConnection();
        }
      })();
    });
    return () => {
      stopWakes();
      clearInterval(timer);
      subscription.remove();
    };
  }, [paired]);
}

function Locked({ onUnlock }: { onUnlock: () => void }) {
  return (
    <View style={styles.center}>
      <Image source={require("../../public/brand/ob-market-logo-256.png")} style={styles.logo} accessibilityLabel="OpenBazaar" />
      <Text style={ui.title}>OpenBazaar is locked</Text>
      <Button label="Unlock" onPress={onUnlock} />
    </View>
  );
}

export function HomeNodeApp({ Market }: { Market: ComponentType<{ withoutNode?: boolean; onOpenWallet?: () => void; onOpenOrders?: () => void }> }) {
  const session = useSession();
  const { width } = useWindowDimensions();
  const compactTabs = width < 390;
  const { locked, unlock } = useAppLock(session.status === "loading" ? null : session.status === "paired");
  const link = usePairingLink();
  useStoreDeepLink();
  const [tab, setTab] = useState<Tab>("shop");
  const [unpairedMode, setUnpairedMode] = useState<"pair" | "buyer-light" | "browse">("pair");
  useEffect(() => void boot(), []);
  useSyncWhileOpen(session.status === "paired" && !locked);

  let body;
  if (session.status === "loading") body = <ActivityIndicator style={styles.center} color={NAVY} />;
  else if (locked) body = <Locked onUnlock={() => void unlock()} />;
  else if (session.status === "unpaired" && unpairedMode === "buyer-light") body = (
    <BuyerLightApp onPairHomeNode={() => setUnpairedMode("pair")} />
  );
  else if (session.status === "unpaired" && unpairedMode === "browse") body = (
    <View style={styles.fill}>
      <Text style={styles.remote}>{remoteRoleNotice(false)}</Text>
      <View style={styles.fill}><Market withoutNode /></View>
      <Pressable accessibilityRole="button" accessibilityLabel="Pair with your home node" onPress={() => setUnpairedMode("pair")} style={styles.guestBack}>
        <Text style={styles.guestBackText}>Pair with your home node</Text>
      </Pressable>
    </View>
  );
  else if (session.status === "unpaired") body = (
    <View style={styles.fill}>
      <View style={styles.fill}><Onboarding initialLink={link} /></View>
      <Pressable accessibilityRole="button" accessibilityLabel="Buy without a home node (Buyer-only mode)" onPress={() => setUnpairedMode("buyer-light")} style={styles.guestBack}>
        <Text style={styles.guestBackText}>Buy without a home node (Buyer-only mode)</Text>
      </Pressable>
      <Pressable accessibilityRole="button" accessibilityLabel="Open a store address" onPress={() => setUnpairedMode("browse")} style={styles.guestBack}>
        <Text style={styles.guestBackText}>Browse a store address only</Text>
      </Pressable>
    </View>
  );
  else {
    const refresh = () => void sync();
    body = (
      <View style={styles.fill}>
        <ConnectionBadge />
        <View style={styles.fill}>
          <View style={[styles.fill, tab !== "shop" && styles.hidden]}>
            <Text style={styles.remote}>{remoteRoleNotice(session.lastSyncAt != null)}</Text>
            <View style={styles.fill}>
              <Market onOpenWallet={() => setTab("wallet")} onOpenOrders={() => setTab("orders")} />
            </View>
          </View>
          {tab === "store" ? <StoreScreen onRefresh={refresh} /> : null}
          {tab === "orders" ? <OrdersScreen onRefresh={refresh} /> : null}
          {tab === "wallet" ? <WalletScreen /> : null}
          {tab === "node" ? <NodeScreen /> : null}
          {tab === "settings" ? <SettingsScreen /> : null}
        </View>
        <View style={styles.tabs} accessibilityRole="tablist">
          {TABS.map(item => {
            const selected = tab === item.id;
            return (
              <Pressable key={item.id} accessibilityRole="tab" accessibilityLabel={item.label} accessibilityState={{ selected }} onPress={() => setTab(item.id)} style={styles.tab}>
                <NativeIcon name={item.icon} size={compactTabs ? 20 : 22} color={selected ? NAVY : MUTED} />
                <Text style={[styles.tabText, compactTabs && styles.tabTextCompact, selected && styles.tabOn]} numberOfLines={1}>
                  {compactTabs ? item.short : item.label}
                </Text>
              </Pressable>
            );
          })}
        </View>
      </View>
    );
  }

  return (
    <SafeAreaProvider>
      <SafeAreaView style={styles.page} edges={["top", "right", "bottom", "left"]}>
        {body}
      </SafeAreaView>
    </SafeAreaProvider>
  );
}

const styles = StyleSheet.create({
  page: { flex: 1, backgroundColor: PAGE },
  fill: { flex: 1 },
  hidden: { display: "none" },
  remote: { color: MUTED, fontSize: 13, lineHeight: 18, paddingHorizontal: 16, paddingTop: 8 },
  guestBack: { minHeight: 48, alignItems: "center", justifyContent: "center", borderTopWidth: 1, borderTopColor: LINE, backgroundColor: "#fff" },
  guestBackText: { color: NAVY, fontSize: 15, fontWeight: "600" },
  center: { flex: 1, alignItems: "center", justifyContent: "center", gap: 18, padding: 24 },
  logo: { width: 96, height: 96 },
  tabs: { flexDirection: "row", borderTopWidth: 1, borderTopColor: LINE, backgroundColor: "#fff" },
  tab: { flex: 1, minHeight: 56, minWidth: 44, alignItems: "center", justifyContent: "center", gap: 2, paddingVertical: 6, paddingHorizontal: 1 },
  tabText: { fontSize: 12, lineHeight: 16, fontWeight: "600", color: MUTED, textAlign: "center" },
  tabTextCompact: { fontSize: 11, lineHeight: 14 },
  tabOn: { color: NAVY },
});
