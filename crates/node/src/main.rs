#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use ob_node::{
    resolve_vault_mode, ChainSource, LocalConfig, NetworkMode, NodeConfig, OfflineChain,
    RemoteConfig, ServeOptions, VaultChoice, VaultMode,
};

const USAGE: &str = "ob-node [print | --version | pair [port] [--network N] [--data-dir DIR] [--lan-page] | devices [port] [--remove ID [--rotate] | --remove-all --rotate] | serve [port] [--remote] [--lan] [--lan-listen ADDR] [--remote-listen 127.0.0.1:PORT] [--web-dir DIR] [--web-listen ADDR --web-origin https://HOST] [--local-shop DIR] [--push-gateway http://ONION] [--network testnet4|mainnet] [--data-dir DIR] [--peer HOST:PORT[,...] | --esplora URL[,URL...]] [--public-fallback | --no-public-fallback] [--confirmations N] [--poll-secs S] [--escrow-vendor SELLER=URL] [--moderator URL] [--moderate] [--vault keystore|passphrase|file] [--shop-origin URL] [--no-pair-codes] [--proxy socks5h://HOST:PORT | --tor] [--no-rates] [--fixed-rates BTCUSD=N,ZECUSD=N[,XMRUSD=N]] [--no-introductions] [--discovery-replica] [--bootstrap-replica ONION] [--discovery-warm N] [--tracking aftership] [--xmr-daemon URL[,URL...]|default] [--zec-indexer URL[,URL...]] [--no-mainnet-rail-defaults] [--onion] [--lightning [--ln-network signet|testnet4|regtest] [--ln-chain esplora:URL|electrum:URL|bitcoind:USER:PASS@HOST:PORT] [--lsp NODE_ID@HOST:PORT [--lsp-token T] | --no-lsp] [--lsp-max-fee-sats N] [--ln-rgs URL | --ln-p2p-gossip] [--ln-listen HOST:PORT]] | send-letter --to ONION|http://127.0.0.1:PORT --file FILE [--data-dir DIR] [--network testnet4|mainnet] [--timeout SECS] | poll-mail [--data-dir DIR] [--network testnet4|mainnet] [--expect SHA256] | sign-seed --key FILE --sequence N [--introductions ONION,ONION] --out FILE | sign-admission-index --key FILE [--data-dir DIR] [--network testnet4|mainnet] [--head-sequence N] [--sequence N] [--stores ID[,ID...]] [--out FILE] [--to ONION[,ONION...]] | fetch-seed [--network testnet4|mainnet] --data-dir DIR --from ONION [--from ONION...]]

With no --network, serve uses mainnet. OB_NETWORK=testnet4|mainnet selects the network when --network is omitted; --network wins.
Chain data comes from BIP 157/158 compact block filters by default.
--peer uses only your own node (bitcoind with blockfilterindex=1 and peerblockfilters=1).
--esplora uses exactly the Esplora servers you name.
--public-fallback asks public Esplora servers for the tip, fees, and broadcasts while no filter peer answers (default on testnet4 only), and only through --proxy. Addresses are never sent. Without --proxy those servers are not contacted.
--proxy carries filter peer connections, broadcasts, Esplora queries, exchange rates, and Lightning peers, chain sync, and gossip, and gives each Esplora query its own Tor circuit. Without it, public peers and rate servers are not contacted, and Lightning stays on this machine or the LAN.
--tor runs Tor inside the node (Arti, with state in <data dir>/tor-socks) and uses it as --proxy on a free loopback port, so no Tor daemon is needed. It does not use a Tor already running on this machine.
--fixed-rates prices orders from the dollar figures you give for 1 BTC and 1 ZEC, in whole dollars, and asks no rate server, as with --no-rates. Monero has no price. It is for tests on testnet4 and is refused on mainnet.
--no-introductions does not ask the introductions for the directory, and does not open the Tor client that reaches them. The node learns no stores or listings from the directory, does not announce its own store there, and pays no directory fee. A store followed by its address still works.
--discovery-replica keeps a warm catalog-discovery mesh: this node answers INV / GET / PEX and exchanges journal catch-up with ~4–8 peers. --bootstrap-replica ONION names an independent replica to join (repeatable; not a compiled introduction). --discovery-warm N sets the warm-peer target (4–8, default 6). Follow lists stay local.
--tracking aftership lets a seller's node look up shipped tracking numbers with AfterShip, and a moderator's node look a disputed shipment up first-hand (docs/tracking.md). OB_TRACKING_API_KEY names the key (it is never taken from the command line, stored with a sale, sent to a buyer, or logged). Only the seller's and a moderator's node ask, only for carrier + tracking number, and only through --proxy: without --proxy the provider is not contacted at all. AfterShip therefore learns that node's tracking numbers and that it uses OpenBazaar; buyers' nodes never contact it. Checkpoint street addresses, coordinates, and signer names are discarded before anything is stored or sent on.
--xmr-daemon turns on Monero direct pay through monerod RPC: your own node (loopback or LAN, direct), or a remote node through --proxy (required for .onion and for any public daemon). On testnet4, `default` names three public stagenet onion daemons and, after those fail, node.monerodevs.org:38089 through Tor. On mainnet, `default` names public onion daemons, and a mainnet node with --proxy or --tor uses that list when --xmr-daemon is omitted. --no-mainnet-rail-defaults skips that fill, and the same skip for Zcash and Lightning, so coin settings can stay on without starting those local rails. An explicit --xmr-daemon, --zec-indexer, or --lightning still starts that rail. Testnet4 pays on Monero stagenet.
--zec-indexer turns on Zcash direct pay from compact blocks: your own Zebra and Zaino (loopback or LAN, direct), or a remote Zaino or lightwalletd through --proxy (required for .onion and for any public server). http:// is plaintext gRPC (port 9067 if none is given), https:// is gRPC over TLS. On mainnet, `default` names public indexers, and a mainnet node with --proxy or --tor uses that list when --zec-indexer is omitted, unless --no-mainnet-rail-defaults is set. The server must speak lightwallet-protocol 0.5.0 or later, which carries Ironwood; an older one is refused. Testnet4 pays on Zcash testnet.
--remote publishes the node's admin API as a Tor onion service that only paired devices can find (docs/home-node.md), and a separate public onion for the store. A buyer follows http://….onion; the catalog, order mail, reviews, and escrow mail go over Tor and a redirect off that onion is not followed. That store onion also answers the public directory protocol, including a seed-document query. An order or escrow reply address is an onion for that one conversation, not the store onion. A follow of http://127.0.0.1 still works on this machine. --escrow-vendor and --moderator take that onion or a loopback URL. On testnet4, without --moderator, a dispute goes to the test network's moderator. `ob-node pair` prints a one-time pairing code and approves the device; `ob-node devices` lists and removes devices.
--local-shop serves the web shop export on the loopback listener for a browser on this machine. It does not mark that page as a remote home-node client, and it does not change who can call the onion service.
--lan adds the encrypted LAN channel on port 8790, mDNS discovery, and the first-run setup page at http://openbazaar.local:8790/.
--push-gateway sends content-free wake-ups to devices that turned push on, through that gateway over Tor. Off unless set.
--web-dir serves the web shop export to paired browsers over that onion.
--web-listen with --web-origin also serves it, and the admin API, to a browser on the open web at that one https address, for a node on a host with no screen. The node speaks plain HTTP on --web-listen, so run it only behind a proxy that ends TLS and sets X-Forwarded-Proto; that proxy sees what the admin onion hides. A browser signs in with a passkey, or with an access key: one a paired device made, or OB_WEB_ACCESS_KEY (obkey- and 52 letters). A new node, with no device, no passkey, and no wallet, belongs to the first browser that opens that address and creates a passkey there; set OB_WEB_ACCESS_KEY before the first start to close that, and to get back in if every passkey is lost. Pairing is not offered on that address.
--lightning runs an LDK Lightning node for direct pay (see docs/lightning.md). A public peer, Esplora chain source, or gossip server is reached through --proxy, so it does not see this machine's IP. Without --proxy those stay refused. Electrum and bitcoind stay direct. With --remote, inbound Lightning is an onion on that Tor client, forwarded to a loopback socket that is not announced. A public --ln-listen is refused. Mainnet Lightning requires --proxy or --tor. With that path, Lightning uses Megalith's public mainnet LSPS2 node through Tor, with no compiled token, unless --lsp or --no-lsp names another choice. A mainnet node with --proxy or --tor starts Lightning when --lightning is omitted, unless --no-mainnet-rail-defaults is set.
--vault passphrase reads OB_VAULT_PASSPHRASE, or asks on the terminal. With no terminal and no env it uses --vault file.
--vault file keeps the key in the data dir; use it only on headless machines and in tests.
--onion listens for one sealed letter on a Tor onion (virtual port 80) and serves the public shop routes on that same onion: GET /public/store, public media, and reviews. It also answers a seed-document query and discovery frames. With --external-tor and --remote, C tor republishes the existing ob-orders identity on the sale gate, and a missing key is not replaced. The clearnet listener stays on 127.0.0.1. Wallet, escrow spend, pairing, and mail secrets stay closed. A clearnet sale URL is still refused.
send-letter dials --to. An onion uses Arti and fails if the dial fails or times out. A loopback http:// URL posts the letter to /escrow/mail. Any other URL is refused.
poll-mail lists id and sha256 for each letter in the sealed mailbox. With --expect, it exits 1 when that digest is absent.
sign-seed --key FILE --sequence N [--introductions ONION,ONION] [--previous FILE] [--tip H] [--append-terms start=H[,sats=N][,confs=C][,epoch=E]] [--prune] [--v2-out FILE] --out FILE signs a version 3 directory head with the operator key. The key file is 64 hex characters and must match the public key in this binary. The head names the introduction list and a schedule of fee terms, first 20,000 sats, 1 confirmation, and a 2,016-block epoch. It does not name stores. Paying the fee is optional curation on testnet4, and the node does not pay it. Discovery does not require that payment. --previous is the head introductions serve now; the new head keeps its terms. --append-terms adds terms from block H, keeping any value it leaves out; it needs --tip, the chain tip now, and refuses a start sooner than 1,008 blocks after it (288 when the terms only ask less). The fee key does not change. --prune drops terms no listed store was paid under. --v2-out also writes a version 2 head for nodes that do not read version 3; it refuses terms below the first ones. Publish within 144 blocks of --tip. Copy the output file onto an introduction as testnet4/directory/document.obsd under its data dir (the version 2 file as document-v2.obsd beside it), or submit both to one that is already running; do not copy the key.
fetch-seed [--network testnet4|mainnet] --data-dir DIR --from ONION [--from ONION...] asks those introductions and prints the sequence that verified, then its fee terms. Without --network, OB_NETWORK or mainnet is used.
sign-admission-index --key FILE [--data-dir DIR] [--network testnet4|mainnet] [--head-sequence N] [--sequence N] [--stores ID[,ID...]] [--out FILE] [--to ONION[,ONION...]] signs a directory admission snapshot (OBAX) with the operator key, writes it to --out, and/or submits it to each --to introduction onion. Without --head-sequence, --sequence, or --stores, defaults come from the pulled replica in --data-dir (run fetch-seed first). Without --network, OB_NETWORK or mainnet is used.";
const PASSPHRASE_ENV: &str = "OB_VAULT_PASSPHRASE";
const TRACKING_KEY_ENV: &str = "OB_TRACKING_API_KEY";
const WEB_KEY_ENV: &str = "OB_WEB_ACCESS_KEY";
const ADMISSION_KEY_ENV: &str = "OB_ADMISSION_KEY";
const ADMISSION_KEY_FILE_ENV: &str = "OB_ADMISSION_KEY_FILE";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("print") => print_catalog(),
        Some("serve") => serve(&args[1..]),
        Some("send-letter") => send_letter(&args[1..]),
        Some("poll-mail") => poll_mail(&args[1..]),
        Some("pair") => ob_node::pair_command(&args[1..]),
        Some("devices") => ob_node::devices_command(&args[1..]),
        Some("sign-seed") => sign_seed(&args[1..]),
        Some("sign-admission-index") => sign_admission_index(&args[1..]),
        Some("fetch-seed") => fetch_seed(&args[1..]),
        Some("version") | Some("-V") | Some("--version") => {
            println!("ob-node {}", ob_node::BUILD.summary());
            ExitCode::SUCCESS
        }
        Some("help") | Some("-h") | Some("--help") => {
            eprintln!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("ob-node: unknown command {other}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn print_catalog() -> ExitCode {
    let json = ob_node::load_catalog(NetworkMode::Testnet4)
        .map_err(|err| err.to_string())
        .and_then(|catalog| ob_node::catalog_json(&catalog).map_err(|err| err.to_string()));
    match json {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("ob-node: {err}");
            ExitCode::from(1)
        }
    }
}

fn serve(args: &[String]) -> ExitCode {
    let (remote, args) = match RemoteConfig::extract(args) {
        Ok(split) => split,
        Err(err) => {
            eprintln!("ob-node: {err}");
            return ExitCode::from(2);
        }
    };
    let mut options = match ServeOptions::parse(&args) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("ob-node: {err}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    // Ask before the watchdog below starts. `is_terminal` takes the stdin lock,
    // and the watchdog blocks in a stdin read holding it, so asking after the
    // watchdog exists can wait forever and the node never opens its port.
    let stdin_is_terminal = std::io::stdin().is_terminal();
    // Before anything that can block (Tor, a Keychain prompt), so a node whose
    // app quit mid-startup does not linger.
    if env::var_os("OB_EXIT_ON_STDIN_EOF").is_some() {
        ob_node::exit_when_stdin_closes();
    }
    // Lives until serve returns; every client below reads `options.proxy`.
    let _tor = if options.tor {
        eprintln!("ob-node: starting built-in Tor");
        match ob_node::TorSocks::start(&options.data_dir().join("tor-socks")) {
            Ok(tor) => {
                eprintln!("ob-node: built-in Tor proxy on {}", tor.url());
                options.proxy = Some(tor.url().to_string());
                Some(tor)
            }
            Err(err) => {
                eprintln!("ob-node: built-in Tor could not start: {err}");
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };
    let network = options.network;
    let banner = match network {
        NetworkMode::Testnet4 => "TESTNET4 (test coins, no value)",
        NetworkMode::Mainnet => "MAINNET (real bitcoin)",
    };
    eprintln!("ob-node {}", ob_node::BUILD.summary());
    eprintln!("ob-node: ==== network {banner} ====");
    eprintln!("ob-node: data dir {}", options.data_dir().display());
    let coins = ob_node::load_coins(&options.data_dir());
    eprintln!(
        "ob-node: coins bitcoin={} lightning={} monero={} zcash={}",
        coins.bitcoin, coins.lightning, coins.monero, coins.zcash
    );
    let plan = options.chain_plan();
    if coins.bitcoin {
        eprintln!("ob-node: chain data from {}", plan.describe());
    } else {
        eprintln!("ob-node: Bitcoin is off, so chain servers are not used");
    }
    eprintln!(
        "ob-node: paid after {} confirmation(s)",
        options.confirmations
    );
    // With --tor / --proxy the next line already says traffic goes through the
    // proxy; the "without --proxy" warning would contradict that (#221).
    if coins.bitcoin && options.uses_public_server() && options.proxy.is_none() {
        eprintln!("ob-node: WARNING: a public Esplora server is not told which addresses this wallet follows, and it is not contacted without --proxy. Pass --proxy, or --peer with your own node.");
    }
    match &options.proxy {
        Some(proxy) => eprintln!("ob-node: rates and chain queries go through {proxy}"),
        None if coins.bitcoin && (options.uses_public_server() || options.live_rates) => eprintln!(
            "ob-node: rates and public chain servers are not contacted without --proxy, so they do not see this machine's IP. Pass --proxy socks5h://127.0.0.1:9050 to use Tor{}.",
            if options.live_rates { ", or --no-rates to skip prices" } else { "" }
        ),
        None if options.live_rates => eprintln!(
            "ob-node: public rate quotes are not a Bitcoin network connection. Pass --proxy socks5h://127.0.0.1:9050 to fetch them over Tor, or --no-rates to skip prices."
        ),
        None => {}
    }
    let xmr = coins.monero.then(|| options.xmr_config()).flatten();
    match &xmr {
        Some(config) => eprintln!(
            "ob-node: Monero {} direct pay via {} ({}). {}",
            config.network,
            config
                .nodes
                .iter()
                .map(|node| node.url.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            config.privacy(),
            config.reveals()
        ),
        None if !coins.monero => {
            eprintln!("ob-node: Monero is off in coin settings, so the daemon is not contacted")
        }
        None => eprintln!("ob-node: Monero is off (no --xmr-daemon)"),
    }
    let zec = coins.zcash.then(|| options.zec_config()).flatten();
    match &zec {
        Some(config) => eprintln!(
            "ob-node: Zcash {} direct pay via {} ({}). {}",
            config.network,
            config
                .servers
                .iter()
                .map(|server| server.url.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            config.privacy(),
            config.reveals()
        ),
        None if !coins.zcash => {
            eprintln!("ob-node: Zcash is off in coin settings, so the indexer is not contacted")
        }
        None => eprintln!("ob-node: Zcash is off (no --zec-indexer)"),
    }
    let lightning = if coins.bitcoin && coins.lightning {
        options
            .lightning
            .plan(network, options.proxy.as_deref())
            .expect("parse already checked the Lightning flags")
    } else {
        None
    };
    match &lightning {
        Some(config) => eprintln!(
            "ob-node: Lightning on {} via {}, LSP {}",
            config.network,
            config.chain.describe(),
            config
                .lsp
                .as_ref()
                .map_or("none (open channels by hand)".to_string(), |lsp| lsp
                    .peer
                    .to_string())
        ),
        None if !coins.bitcoin || !coins.lightning => {
            eprintln!("ob-node: Lightning is off in coin settings, so it is not started")
        }
        None if network == NetworkMode::Mainnet && options.proxy.is_none() && !options.tor => {
            eprintln!("ob-node: Lightning is off on mainnet (it needs --proxy or --tor)")
        }
        None => eprintln!("ob-node: Lightning is off (no --lightning)"),
    }
    let vault = match vault_mode(&options, stdin_is_terminal) {
        Ok(vault) => vault,
        Err(err) => {
            eprintln!("ob-node: {err}");
            return ExitCode::from(2);
        }
    };
    eprintln!("ob-node: verifying the fixture catalog");
    let catalog = match ob_node::load_catalog(network) {
        Ok(catalog) => catalog,
        Err(err) => {
            eprintln!("ob-node: fixture catalog failed to verify: {err}");
            return ExitCode::from(1);
        }
    };
    eprintln!("ob-node: preparing the chain client");
    let chain = if coins.bitcoin {
        match plan.build(network, &options.egress()) {
            Ok(chain) => chain,
            Err(err) => {
                eprintln!("ob-node: chain client: {err}");
                return ExitCode::from(1);
            }
        }
    } else {
        eprintln!("ob-node: Bitcoin is off, so this node does not build a Bitcoin chain client");
        Box::new(OfflineChain) as Box<dyn ChainSource>
    };
    let config = NodeConfig {
        network,
        confirmations: options.confirmations,
        public_server: options.uses_public_server(),
        chain,
        escrow: options.escrow_config(),
    };
    let local = LocalConfig {
        vault,
        shop_origin: options.shop_origin.clone(),
        pair_codes: options.pair_codes,
        egress: options.egress(),
        introductions: options.introductions,
        discovery_mesh: ob_node::MeshConfig {
            enabled: options.discovery_replica,
            bootstraps: options.bootstrap_replicas.clone(),
            warm_peers: options.discovery_warm,
        },
        local_shop: options.local_shop.clone(),
        discovery_abuse: ob_node::AbusePolicy::production(),
    };
    let node = match ob_node::Node::open_local(options.data_dir(), catalog, config, local) {
        Ok(node) => node,
        Err(err) => {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
    };
    if let Some((btc_usd, zec_usd)) = options.fixed_rates {
        if let Err(err) = node.set_fixed_rates(btc_usd, zec_usd, options.fixed_xmr_usd) {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
    }
    if options.tracking_aftership {
        let Some(key) = env::var(TRACKING_KEY_ENV)
            .ok()
            .filter(|key| !key.trim().is_empty())
        else {
            eprintln!("ob-node: --tracking aftership needs {TRACKING_KEY_ENV}");
            return ExitCode::from(2);
        };
        if let Err(err) = node.enable_tracking_aftership(key) {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
        match &options.proxy {
            Some(proxy) => eprintln!("ob-node: shipment tracking via AfterShip through {proxy}; it sees tracking numbers, never buyers or addresses"),
            None => eprintln!("ob-node: shipment tracking is configured, but AfterShip will not be contacted without --proxy"),
        }
    }
    if let Some(config) = xmr.clone().filter(|_| coins.monero) {
        match openbazaar_xmr::DaemonChain::new(config) {
            Ok(chain) => {
                if let Err(err) = node.set_xmr_chain(std::sync::Arc::new(chain)) {
                    eprintln!("ob-node: Monero is unavailable: {err}");
                }
            }
            Err(err) => eprintln!("ob-node: Monero is unavailable: {err}"),
        }
    } else if xmr.is_some() {
        eprintln!("ob-node: Monero is off in coin settings, so the daemon is not contacted");
    }
    if let Some(config) = zec.clone().filter(|_| coins.zcash) {
        match openbazaar_zec::IndexerChain::new(config) {
            Ok(chain) => {
                if let Err(err) = node.set_zec_chain(std::sync::Arc::new(chain)) {
                    eprintln!("ob-node: Zcash is unavailable: {err}");
                }
            }
            Err(err) => eprintln!("ob-node: Zcash is unavailable: {err}"),
        }
    } else if zec.is_some() {
        eprintln!("ob-node: Zcash is off in coin settings, so the indexer is not contacted");
    }
    let web = remote.web.is_some();
    if let Err(err) = node.set_remote(remote) {
        eprintln!("ob-node: {err}");
        return ExitCode::from(1);
    }
    if let Some(key) = env::var(WEB_KEY_ENV).ok().filter(|_| web) {
        if let Err(err) = node.allow_web_key(&key) {
            eprintln!("ob-node: {WEB_KEY_ENV}: {err}");
            return ExitCode::from(1);
        }
    }
    if let Some(config) = lightning
        .clone()
        .filter(|_| coins.bitcoin && coins.lightning)
    {
        if let Err(err) = node.enable_lightning(config) {
            eprintln!("ob-node: Lightning is unavailable: {err}");
        }
    } else if lightning.is_some() {
        eprintln!("ob-node: Lightning is off in coin settings, so it is not started");
    }
    for url in &options.follows {
        if let Err(err) = node.add_follow(url) {
            eprintln!("ob-node: --follow {url}: {err}");
            return ExitCode::from(2);
        }
    }
    // First boot only: where the token file is. The token is not printed.
    if let Some(notice) = node.fresh_pairing_token_notice() {
        eprintln!("{notice}");
    }
    if options.onion {
        node.listen_onion(options.data_dir().join("tor"));
    }
    let admission_key_text = if let Some(path) = options.admission_key.clone().or_else(|| {
        env::var(ADMISSION_KEY_FILE_ENV)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    }) {
        match fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(err) => {
                eprintln!("ob-node: admission key {}: {err}", path.display());
                return ExitCode::from(1);
            }
        }
    } else {
        env::var(ADMISSION_KEY_ENV)
            .ok()
            .filter(|v| !v.trim().is_empty())
    };
    if let Some(key_text) = admission_key_text {
        let Some(secret) = unhex32(key_text.trim()) else {
            eprintln!("ob-node: admission key must be 64 hex characters");
            return ExitCode::from(2);
        };
        if let Err(err) = node.set_admission_signer(secret) {
            eprintln!("ob-node: admission key: {err}");
            return ExitCode::from(1);
        }
        eprintln!("ob-node: automatic OBAX admission signing enabled");
    }
    if let Err(err) = node.serve(options.port, Duration::from_secs(options.poll_secs)) {
        eprintln!("ob-node: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}

fn send_letter(args: &[String]) -> ExitCode {
    match ob_node::SendLetter::parse(args) {
        Ok(command) => match command.run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("ob-node: {err}");
                ExitCode::from(1)
            }
        },
        Err(err) => {
            eprintln!("ob-node: {err}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn poll_mail(args: &[String]) -> ExitCode {
    match ob_node::PollMail::parse(args) {
        Ok(command) => match command.run() {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::from(1),
            Err(err) => {
                eprintln!("ob-node: {err}");
                ExitCode::from(1)
            }
        },
        Err(err) => {
            eprintln!("ob-node: {err}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn fetch_seed(args: &[String]) -> ExitCode {
    let mut root = PathBuf::from("data");
    let mut onions = Vec::new();
    let mut network = NetworkMode::from_env_or_default();
    let mut index = 0;
    while index < args.len() {
        let value = args.get(index + 1).map(String::as_str);
        match args[index].as_str() {
            "--data-dir" => root = PathBuf::from(value.unwrap_or("")),
            "--from" => onions.push(value.unwrap_or("").to_string()),
            "--network" => match value.and_then(|text| NetworkMode::from_flag(text).ok()) {
                Some(mode) => network = mode,
                None => {
                    eprintln!(
                        "ob-node: --network must be testnet4 or mainnet, not {:?}",
                        value.unwrap_or("")
                    );
                    return ExitCode::from(2);
                }
            },
            other => {
                eprintln!("ob-node: unknown fetch-seed argument {other}");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
        if value.is_none() {
            eprintln!("ob-node: {0} needs a value", args[index]);
            return ExitCode::from(2);
        }
        index += 2;
    }
    if onions.is_empty() || onions.iter().any(|onion| onion.is_empty()) {
        eprintln!("ob-node: fetch-seed needs --from ONION");
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let dir = network.data_dir(&root);
    match ob_node::pull_seed(&dir, &onions, network) {
        Ok((sequence, schedule)) => {
            println!("{sequence}");
            for line in schedule {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("ob-node: {err}");
            ExitCode::from(1)
        }
    }
}

fn sign_seed(args: &[String]) -> ExitCode {
    let mut key_path = None;
    let mut sequence = None;
    let mut out = None;
    let mut v2_out = None;
    let mut previous_path = None;
    let mut plan = ob_node::HeadPlan::default();
    let mut index = 0;
    while index < args.len() {
        let value = args.get(index + 1).map(String::as_str);
        match args[index].as_str() {
            "--prune" => {
                plan.prune = true;
                index += 1;
                continue;
            }
            "--key" => key_path = value.map(str::to_string),
            "--sequence" => sequence = value.and_then(|text| text.parse::<u64>().ok()),
            "--introductions" => {
                plan.introductions = value
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .filter(|onion| !onion.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "--previous" => previous_path = value.map(str::to_string),
            "--tip" => match value.and_then(|text| text.parse::<u32>().ok()) {
                Some(tip) => plan.tip = Some(tip),
                None => {
                    eprintln!("ob-node: --tip is a block height");
                    return ExitCode::from(2);
                }
            },
            "--append-terms" => match ob_node::TermsChange::parse(value.unwrap_or("")) {
                Ok(change) => plan.append = Some(change),
                Err(err) => {
                    eprintln!("ob-node: --append-terms: {err}");
                    return ExitCode::from(2);
                }
            },
            "--v2-out" => v2_out = value.map(str::to_string),
            "--stores" | "--inbox" => {
                eprintln!("ob-node: sign-seed signs a head. Paying the fee is optional curation on testnet4, and the node does not pay it. Discovery does not require that payment, and the head does not name stores.");
                return ExitCode::from(2);
            }
            "--out" => out = value.map(str::to_string),
            other => {
                eprintln!("ob-node: unknown sign-seed argument {other}");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
        index += 2;
    }
    let (Some(key_path), Some(sequence), Some(out)) = (key_path, sequence, out) else {
        eprintln!("ob-node: sign-seed needs --key, --sequence, and --out");
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    plan.sequence = sequence;
    plan.v2 = v2_out.is_some();
    if let Some(path) = previous_path {
        match fs::read(&path) {
            Ok(bytes) => plan.previous = Some(bytes),
            Err(err) => {
                eprintln!("ob-node: {path}: {err}");
                return ExitCode::from(1);
            }
        }
    }
    let key_text = match fs::read_to_string(&key_path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
    };
    let secret = match unhex32(key_text.trim()) {
        Some(bytes) => bytes,
        None => {
            eprintln!("ob-node: the key file is 64 hex characters");
            return ExitCode::from(2);
        }
    };
    let heads = match ob_node::sign_head(plan, secret) {
        Ok(heads) => heads,
        Err(err) => {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
    };
    let writes = std::iter::once((out, heads.v3)).chain(v2_out.zip(heads.v2));
    for (path, bytes) in writes {
        if let Err(err) = fs::write(&path, bytes) {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
        println!("wrote {path}");
    }
    for line in heads.summary {
        println!("{line}");
    }
    ExitCode::SUCCESS
}

fn sign_admission_index(args: &[String]) -> ExitCode {
    let mut key_path = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut network = NetworkMode::from_env_or_default();
    let mut head_sequence = None;
    let mut sequence = None;
    let mut stores_given = false;
    let mut stores: Vec<[u8; 32]> = Vec::new();
    let mut out = None;
    let mut targets: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let Some(value) = args.get(index + 1).map(String::as_str) else {
            eprintln!("ob-node: {} needs a value", args[index]);
            return ExitCode::from(2);
        };
        match args[index].as_str() {
            "--key" => key_path = Some(value.to_string()),
            "--data-dir" => data_dir = Some(PathBuf::from(value)),
            "--network" => match value {
                "testnet4" => network = NetworkMode::Testnet4,
                "mainnet" => network = NetworkMode::Mainnet,
                other => {
                    eprintln!("ob-node: unknown network {other}");
                    return ExitCode::from(2);
                }
            },
            "--head-sequence" => match value.parse::<u64>() {
                Ok(n) => head_sequence = Some(n),
                Err(_) => {
                    eprintln!("ob-node: --head-sequence must be an integer");
                    return ExitCode::from(2);
                }
            },
            "--sequence" => match value.parse::<u64>() {
                Ok(n) => sequence = Some(n),
                Err(_) => {
                    eprintln!("ob-node: --sequence must be an integer");
                    return ExitCode::from(2);
                }
            },
            "--stores" => {
                stores_given = true;
                for part in value
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                {
                    match unhex32(part) {
                        Some(id) => stores.push(id),
                        None => {
                            eprintln!("ob-node: store id must be 64 hex characters: {part}");
                            return ExitCode::from(2);
                        }
                    }
                }
            }
            "--out" => out = Some(value.to_string()),
            "--to" => {
                for onion in value
                    .split(',')
                    .map(str::trim)
                    .filter(|onion| !onion.is_empty())
                {
                    targets.push(onion.to_string());
                }
            }
            other => {
                eprintln!("ob-node: unknown sign-admission-index argument {other}");
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
        index += 2;
    }
    let Some(key_path) = key_path else {
        eprintln!("ob-node: sign-admission-index needs --key");
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if out.is_none() && targets.is_empty() {
        eprintln!("ob-node: sign-admission-index needs --out FILE and/or --to ONION");
        return ExitCode::from(2);
    }
    let dir = network.data_dir(
        data_dir
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("data")),
    );
    let need_replica = head_sequence.is_none() || sequence.is_none() || !stores_given;
    if need_replica && data_dir.is_some() {
        match ob_node::replica_admission_state(&dir, network) {
            Ok((rep_head, rep_next, rep_stores)) => {
                head_sequence.get_or_insert(rep_head);
                sequence.get_or_insert(rep_next);
                if !stores_given {
                    stores = rep_stores;
                }
            }
            Err(err) => {
                eprintln!("ob-node: {err}");
                return ExitCode::from(1);
            }
        }
    }
    let Some(head_sequence) = head_sequence else {
        eprintln!("ob-node: pass --head-sequence N or --data-dir DIR with a pulled directory head");
        return ExitCode::from(2);
    };
    let sequence = sequence.unwrap_or(1);
    let key_text = match fs::read_to_string(&key_path) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
    };
    let Some(secret) = unhex32(key_text.trim()) else {
        eprintln!("ob-node: the key file is 64 hex characters");
        return ExitCode::from(2);
    };
    let plan = ob_node::AdmissionIndexPlan {
        sequence,
        head_sequence,
        signed_on: 0,
        stores,
    };
    let count = plan.stores.len();
    let bytes = match ob_node::sign_admission_index(plan, secret) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
    };
    if let Some(path) = out {
        if let Err(err) = fs::write(&path, &bytes) {
            eprintln!("ob-node: {err}");
            return ExitCode::from(1);
        }
        println!("wrote {path} (sequence {sequence}, head {head_sequence}, {count} store(s))");
    }
    if !targets.is_empty() {
        match ob_node::submit_admission_index(&dir, &targets, &bytes, network) {
            Ok(results) => {
                let mut ok = true;
                for (onion, kept) in results {
                    if kept {
                        println!("submitted to {onion}");
                    } else {
                        eprintln!("ob-node: {onion} rejected the admission snapshot");
                        ok = false;
                    }
                }
                if !ok {
                    return ExitCode::from(1);
                }
            }
            Err(err) => {
                eprintln!("ob-node: {err}");
                return ExitCode::from(1);
            }
        }
    }
    ExitCode::SUCCESS
}

fn unhex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn vault_mode(options: &ServeOptions, stdin_is_terminal: bool) -> Result<VaultMode, String> {
    let env_passphrase = env::var(PASSPHRASE_ENV).ok();
    let resolved = resolve_vault_mode(options.vault, env_passphrase.as_deref(), stdin_is_terminal)?;
    match resolved {
        Some(mode @ VaultMode::File) => {
            if options.vault == VaultChoice::Passphrase {
                eprintln!(
                    "ob-node: stdin is not a terminal; using --vault file. Set {PASSPHRASE_ENV} to keep passphrase mode."
                );
            }
            eprintln!(
                "ob-node: WARNING: --vault file keeps the vault key beside the files it encrypts."
            );
            Ok(mode)
        }
        Some(mode) => Ok(mode),
        None => {
            let new = !options.data_dir().join("vault.lock").exists();
            let read = |prompt: &str| {
                rpassword::prompt_password(prompt)
                    .map_err(|err| format!("the passphrase could not be read: {err}"))
            };
            let passphrase = read("Vault passphrase: ")?;
            if new && read("Again: ")? != passphrase {
                return Err("the passphrases differ".into());
            }
            Ok(VaultMode::Passphrase(passphrase))
        }
    }
}
