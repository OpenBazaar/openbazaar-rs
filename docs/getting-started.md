# Getting started with the OpenBazaar alpha

This guide is for people who just installed the alpha. The same steps appear in the app after you protect the wallet and choose Shop or Sell. You can skip the in-app guide and open it later from Settings, Getting started.

The desktop app, the phone app, and packaged home nodes start on Bitcoin mainnet. Testnet4 remains available for practice.

## Mainnet: this alpha uses real funds

Mainnet payments use real bitcoin. This is an alpha. Treat every send as final.

The sidebar shows Mainnet while the node is on that network.

### First launch

1. Open OpenBazaar.
2. Choose a wallet passphrase. The node asks for it to unlock the wallet and again before every payment.
3. Write down the backup phrase and confirm the words it asks for. Anyone with those words can spend the coins in this wallet. On mainnet, Wallet does not show a receive address until that backup is confirmed.
4. Choose Shop to browse, or Sell to open a store. You can start selling later from Settings.

### Restore a wallet from its recovery phrase

On the first screen, choose **Restore from a recovery phrase** instead of setting a passphrase. On a node that already has a wallet, open Wallet, Settings, **Restore a different wallet**. Type the 12 or 24 words; the app checks them before anything changes. The desktop app then restarts its node; on a server, restart OpenBazaar yourself. Choose a passphrase for the restored wallet and carry on.

The phrase brings back your bitcoin wallet, your store's key (buyers find the same store), and your Monero, Zcash and Lightning keys. It does not hold listings, your store profile, orders, sales, messages, Lightning channels, followed stores or settings, so add your profile and listings again. Mainnet and Testnet4 are separate: the same words open different addresses on each, and testnet coins never appear on mainnet. Restoring over a wallet keeps the old one's files in a backup folder, but the app stops using it, so write down its phrase first if it holds anything.

### Buy bitcoin and receive

1. Confirm the recovery phrase backup.
2. Open Wallet.
3. Copy the receive address. Mainnet addresses start with `bc1`.
4. Send bitcoin from another wallet, or use Card / Apple Pay in Wallet. Those providers are outside OpenBazaar and have their own identity checks.

Do not send testnet4 coins to a mainnet address.

### Buy or sell

1. Open Products and pick a listing.
2. Choose Buy now, fill in the delivery details, and place the order.
3. Pay from the order screen. The node asks for the wallet passphrase and a spend confirmation before it sends real bitcoin.

Selling is optional. A public shop is discoverable without a listing fee, including a shop that takes only Monero. Direct bitcoin payments work on mainnet. With Tor, the node uses public mainnet Monero daemons, Zcash indexers, and a Lightning provider, and each coin can be turned off in Settings. Moderated escrow stays off on mainnet until that protocol is reviewed.

### Practice on Testnet4

Open Settings, Bitcoin, and switch to Testnet4. The app restarts its node on the test network. Your mainnet wallet stays in its own data folder. Switch back to Mainnet the same way.

## Testnet4: practice coins

Testnet4 coins have no cash value. Do not send real bitcoin to a testnet4 address.

The sidebar shows Testnet4 while the node is on that network.

### First launch

The wallet passphrase and backup steps are the same as on mainnet.

### Get free testnet4 coins

You need test coins before you can pay for an order. A public shop does not need a listing fee.

1. Open Wallet.
2. Copy the receive address. Testnet4 addresses start with `tb1`.
3. Open one of these faucets, paste the address, and request coins:
   - [Mempool testnet4 faucet](https://mempool.space/testnet4/faucet) (sign in with GitHub)
   - [testnet4.info faucet](https://testnet4.info/) (log in)
   - [uo1 testnet4 faucet](https://bitcoinfaucet.uo1.net/)
4. Wait for the coins to show in Wallet. The first confirmation can take several minutes. Use Refresh wallet if the balance looks stale.

These faucet links were checked on 29 December 2026. Faucets go down or change their rules. If one fails, try another on the list.

### Place a test order

1. Open Products.
2. Pick a listing. Items marked Demo come from sample stores built into this test network, so you can try checkout even if no other seller is online.
3. Choose Buy now.
4. Fill in the delivery details the form asks for, then place the order.
5. Pay from the order screen with the test coins in your wallet. Enter the wallet passphrase when the node asks.

Your orders lists the purchase after that.

### Open a test shop (optional)

1. Open Settings and choose Start selling.
2. Set the store name, location, and a photo, then open the store.
3. Add a listing with a photo and publish it.

A public listing does not need a directory fee. The node publishes the store with a renewable proof of work. A signed directory head and its fee are optional curation. On testnet4 the node does not pay that fee. Pay the address under Directory listing if you want the curated listing.

## Report a problem

Open Settings and choose Report a bug. See [bug reports](bug-reports.md).
