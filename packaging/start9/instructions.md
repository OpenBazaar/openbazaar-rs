# OpenBazaar home node

Your store, orders, and wallet run on this server. You manage them from the
OpenBazaar app on your phone or computer, from anywhere, over Tor. There is no
account and no OpenBazaar server. This alpha starts on **Bitcoin mainnet** and
uses real funds. Confirm the recovery phrase backup before receiving bitcoin.
To practice with coins that have no value, start the node on testnet4.

## 1. Start and pair your first device

Pair right after the first start. Until a device is paired, anyone who can open
the setup page can pair with your node.

1. Open **Config** and press **Save**. Leave **Vault passphrase** empty to have
   one generated.
2. Start the service and wait until the **Setup page** health check is green.
3. Open the **Setup page** interface (**Interfaces → Setup page**, or the
   addresses under **Properties**). Use the LAN address on your home network,
   or the Tor address in Tor Browser. The page shows a QR code, **eight
   words**, and Approve/Reject buttons.
4. In the OpenBazaar app choose **Connect to my home node**, then scan the QR
   code or type the eight words. Words work from anywhere.
5. Both screens now show **four emoji**. Press **Approve** on the setup page
   only if they match.

A code works once and for 10 minutes; reload the setup page for a new one.

## 2. Set up the wallet and write down the 12 words

The first paired device sets up the node's wallet and shows its **12-word
backup phrase once**. Write it down on paper and keep it offline. No device can
show it again later, and StartOS cannot show it at all.

## 3. Pair more devices

After the first device, the setup page stops offering codes. Pair more from a
paired device: **Settings → Home node → Pair a new device**, then scan or type
its code on the new device.

To remove a device, use **Settings → Home node** on any paired device.
**Remove and change address** also moves the node to a new onion address; use
it when a device was lost or stolen.

## 4. Back up

You need **both** backups:

- **The 12-word phrase** (step 2) recovers the wallet's coins on its own.
- **A StartOS backup** (**System → Create Backup**) saves everything else: the
  store, listings, orders, paired devices, and the node's vault passphrase.
  Make one after pairing and after important changes.

Restoring a StartOS backup brings back the node as it was when the backup was
made. Devices paired after that must pair again.

## Good to know

- **Vault passphrase.** It seals the node's keys on disk and is shown, masked,
  under **Properties**. It is not the wallet passphrase: sending money still
  asks for that on your device. Only the first start uses the Config value;
  the vault keeps that passphrase afterwards.
- **Speed.** Over Tor, pairing takes 15–25 seconds and requests a few seconds.
  The app shows its saved copy at once while it connects. The app's direct LAN
  fast path does not work through StartOS, so devices use Tor at home too.
- **Lost every device?** Restore a StartOS backup made before, or, over SSH:
  `sudo podman exec -it -u openbazaar openbazaar.embassy ob-node devices --remove-all --rotate --data-dir /data`,
  then pair again from the setup page.
