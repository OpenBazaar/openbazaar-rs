//! Which Bitcoin network this node runs on, and the checks that keep them apart.
//!
//! Mainnet is the default. Testnet4 is chosen by the exact flag
//! `--network testnet4` or by `OB_NETWORK=testnet4`. The flag wins over the
//! env var. Each network has its own data directory, so keys, wallets,
//! address book, orders, and mailbox never share a file.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use bitcoin::{Address, Amount, Network};
use openbazaar_pay::{Bolt12Offer, SilentPaymentCode};

use crate::VaultMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkMode {
    Testnet4,
    Mainnet,
}

impl NetworkMode {
    /// Parse the value of `--network`. Only `testnet4` and `mainnet` are accepted.
    pub fn from_flag(value: &str) -> Result<Self, String> {
        match value {
            "testnet4" => Ok(NetworkMode::Testnet4),
            "mainnet" => Ok(NetworkMode::Mainnet),
            other => Err(format!(
                "--network must be testnet4 or mainnet, not {other:?}"
            )),
        }
    }

    /// `OB_NETWORK` when it is set. `None` means the variable is absent.
    pub fn from_env() -> Option<Result<Self, String>> {
        match std::env::var("OB_NETWORK") {
            Ok(value) => Some(
                Self::from_flag(&value)
                    .map_err(|_| format!("OB_NETWORK must be testnet4 or mainnet, not {value:?}")),
            ),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => Some(Err("OB_NETWORK is not valid unicode".to_string())),
        }
    }

    /// `OB_NETWORK` when set and valid, otherwise mainnet. Invalid values
    /// fall back to mainnet so a typo cannot silently select testnet.
    pub fn from_env_or_default() -> Self {
        match Self::from_env() {
            Some(Ok(mode)) => mode,
            Some(Err(_)) | None => NetworkMode::Mainnet,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            NetworkMode::Testnet4 => "testnet4",
            NetworkMode::Mainnet => "mainnet",
        }
    }

    pub fn bitcoin(self) -> Network {
        match self {
            NetworkMode::Testnet4 => Network::Testnet4,
            NetworkMode::Mainnet => Network::Bitcoin,
        }
    }

    /// BIP 44 coin type: 0 on mainnet, 1 on every test network.
    pub(crate) fn coin_type(self) -> u32 {
        match self {
            NetworkMode::Testnet4 => 1,
            NetworkMode::Mainnet => 0,
        }
    }

    pub fn data_dir(self, root: &Path) -> PathBuf {
        root.join(self.as_str())
    }

    /// Public Esplora servers for this network, used only with
    /// `--public-fallback`. Every one serves only this network; the chain
    /// client also checks its genesis block. These are the clearnet URLs.
    /// [`esplora_base`] swaps mempool.space for its onion when a proxy is set.
    pub fn default_esplora(self) -> &'static [&'static str] {
        match self {
            NetworkMode::Testnet4 => &[
                "https://mempool.space/testnet4/api",
                "https://blockstream.info/testnet4/api",
            ],
            NetworkMode::Mainnet => &["https://mempool.space/api", "https://blockstream.info/api"],
        }
    }

    /// The Monero network paid on this network. Monero has no testnet4, so
    /// testnet4 pays on stagenet; mainnet pays on mainnet.
    /// Testnet4 mode pays Zcash on Zcash testnet; there is no Zcash testnet4.
    pub fn zcash(self) -> openbazaar_zec::ZecNetwork {
        match self {
            NetworkMode::Testnet4 => openbazaar_zec::ZecNetwork::Testnet,
            NetworkMode::Mainnet => openbazaar_zec::ZecNetwork::Mainnet,
        }
    }

    pub fn monero(self) -> openbazaar_xmr::XmrNetwork {
        match self {
            NetworkMode::Testnet4 => openbazaar_xmr::XmrNetwork::Stagenet,
            NetworkMode::Mainnet => openbazaar_xmr::XmrNetwork::Mainnet,
        }
    }

    pub fn default_confirmations(self) -> u32 {
        match self {
            NetworkMode::Testnet4 => 1,
            NetworkMode::Mainnet => 3,
        }
    }
}

impl fmt::Display for NetworkMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Where `--vault` keeps the vault key. The passphrase itself is read at start, not from argv.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultChoice {
    Keystore,
    Passphrase,
    File,
}

/// Turn `--vault` into a [`VaultMode`] at process start.
///
/// `--vault passphrase` uses `env_passphrase` when it is set and not empty.
/// With no env and no terminal (Docker, Railway, systemd), it uses
/// [`VaultMode::File`] so the process does not open `/dev/tty`. `None` means
/// the caller should prompt on the terminal.
pub fn resolve_vault_mode(
    choice: VaultChoice,
    env_passphrase: Option<&str>,
    stdin_is_terminal: bool,
) -> Result<Option<VaultMode>, String> {
    match choice {
        VaultChoice::Keystore => Ok(Some(VaultMode::Keystore)),
        VaultChoice::File => Ok(Some(VaultMode::File)),
        VaultChoice::Passphrase => {
            if let Some(passphrase) = env_passphrase.filter(|text| !text.is_empty()) {
                return Ok(Some(VaultMode::Passphrase(passphrase.to_string())));
            }
            if stdin_is_terminal {
                return Ok(None);
            }
            Ok(Some(VaultMode::File))
        }
    }
}

#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn tests_env_lock() -> std::sync::MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

/// Everything `serve` needs to know before it opens the data directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServeOptions {
    pub port: u16,
    pub network: NetworkMode,
    pub data_root: PathBuf,
    /// `--esplora`: use exactly these servers, tried in order, instead of
    /// compact filters. May be repeated or comma-separated. Empty by default.
    pub esplora_urls: Vec<String>,
    /// `--peer HOST:PORT`: the user's own node, the only filter peer.
    pub peers: Vec<(String, u16)>,
    /// `--public-fallback` / `--no-public-fallback`: ask the public Esplora
    /// servers while no filter peer answers. On by default on testnet4 only.
    pub public_fallback: bool,
    pub confirmations: u32,
    pub poll_secs: u64,
    /// `--escrow-vendor SELLER=URL`: the node that holds that seller's escrow keys.
    pub escrow_vendors: Vec<(String, String)>,
    /// `--moderator URL`: the node that runs the testnet4 fixture moderator.
    pub moderator_url: Option<String>,
    /// `--moderate`: answer dispute letters as the testnet4 fixture moderator.
    pub moderate: bool,
    /// `--vault keystore|passphrase|file`. Keystore unless named.
    pub vault: VaultChoice,
    /// `--shop-origin URL`: the browser shop allowed to call the node.
    pub shop_origin: String,
    /// False with `--no-pair-codes` (the desktop app pairs its own window).
    pub pair_codes: bool,
    /// `--proxy socks5h://HOST:PORT` for rates and chain queries.
    pub proxy: Option<String>,
    /// `--tor`: run built-in Tor ([`crate::TorSocks`]) and set `proxy` to it
    /// before anything else starts.
    pub tor: bool,
    /// False with `--no-rates` or `--fixed-rates`.
    pub live_rates: bool,
    /// `--fixed-rates BTCUSD=N,ZECUSD=N[,XMRUSD=N]`: testnet4 prices in whole dollars, with no rate server asked.
    pub fixed_rates: Option<(u32, u32)>,
    /// The `XMRUSD=N` part of `--fixed-rates`, when given.
    pub fixed_xmr_usd: Option<u32>,
    /// False with `--no-introductions`: the directory's introductions are not asked.
    pub introductions: bool,
    /// `--discovery-replica`: keep a warm discovery mesh and answer replica queries.
    pub discovery_replica: bool,
    /// `--bootstrap-replica ONION`: independent replica onions used to join the mesh.
    pub bootstrap_replicas: Vec<String>,
    /// `--discovery-warm N`: target warm peers (4–8).
    pub discovery_warm: usize,
    /// `--tracking aftership`: seller-side shipment tracking. The API key is
    /// read from `OB_TRACKING_API_KEY`, never from the command line.
    pub tracking_aftership: bool,
    /// `--xmr-daemon URL`: monerod RPC for Monero direct pay. Empty turns Monero off.
    pub xmr_daemons: Vec<String>,
    /// `--zec-indexer URL`: Zaino or lightwalletd for Zcash direct pay. Empty turns Zcash off.
    pub zec_indexers: Vec<String>,
    /// `--lightning` and its flags; see `lightning/options.rs`.
    pub lightning: crate::LnFlags,
    /// `--follow URL`: copy the store another node sells there. May be repeated.
    pub follows: Vec<String>,
    /// `--local-shop DIR`: serve the web export on the loopback listener.
    pub local_shop: Option<PathBuf>,
    /// `--onion`: accept sealed letters on a Tor onion, advertise that address,
    /// and serve the public shop routes there. The clearnet listener stays on
    /// loopback. Clearnet sale URLs stay refused.
    pub onion: bool,
    /// `--admission-key FILE`: optional directory operator secret key file (64
    /// hex chars) for automatic `OBAX` admission snapshot issuance on an
    /// introduction node.
    pub admission_key: Option<PathBuf>,
}

impl ServeOptions {
    /// Parse the arguments after `serve`.
    ///
    /// `--network` wins over `OB_NETWORK`. With neither, the node runs on mainnet.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut port = 8787u16;
        let mut network = None;
        let mut data_root = PathBuf::from("data");
        let mut esplora: Vec<String> = Vec::new();
        let mut peers: Vec<String> = Vec::new();
        let mut public_fallback = None;
        let mut confirmations = None;
        let mut poll_secs = 30u64;
        let mut escrow_vendors = Vec::new();
        let mut moderator_url = None;
        let mut moderate = false;
        let mut vault = VaultChoice::Keystore;
        let mut shop_origin = crate::http_guard::DEFAULT_SHOP_ORIGIN.to_string();
        let mut pair_codes = true;
        let mut proxy = None;
        let mut tor = false;
        let mut live_rates = true;
        let mut fixed_rates = None;
        let mut fixed_xmr_usd = None;
        let mut tracking_aftership = false;
        let mut introductions = true;
        let mut discovery_replica = false;
        let mut bootstrap_replicas: Vec<String> = Vec::new();
        let mut discovery_warm = crate::discovery_peers::WARM_PEERS_DEFAULT;
        let mut xmr_daemons: Vec<String> = Vec::new();
        let mut zec_indexers: Vec<String> = Vec::new();
        let mut lightning = crate::LnFlags::default();
        let mut no_mainnet_rail_defaults = false;
        let mut follows: Vec<String> = Vec::new();
        let mut local_shop = None;
        let mut onion = false;
        let mut admission_key = None;
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let mut value = |name: &str| {
                iter.next()
                    .cloned()
                    .ok_or_else(|| format!("{name} needs a value"))
            };
            if let Some(taken) = lightning.take(arg, &mut value) {
                taken?;
                continue;
            }
            match arg.as_str() {
                "--network" => network = Some(NetworkMode::from_flag(&value("--network")?)?),
                "--data-dir" => data_root = PathBuf::from(value("--data-dir")?),
                "--esplora" => {
                    let text = value("--esplora")?;
                    let before = esplora.len();
                    esplora.extend(
                        text.split(',')
                            .map(str::trim)
                            .filter(|url| !url.is_empty())
                            .map(String::from),
                    );
                    if esplora.len() == before {
                        return Err("--esplora needs a URL".to_string());
                    }
                }
                "--peer" => {
                    let text = value("--peer")?;
                    peers.extend(
                        text.split(',')
                            .map(str::trim)
                            .filter(|peer| !peer.is_empty())
                            .map(String::from),
                    );
                }
                "--public-fallback" => public_fallback = Some(true),
                "--no-public-fallback" => public_fallback = Some(false),
                "--confirmations" => {
                    let text = value("--confirmations")?;
                    let parsed: u32 = text
                        .parse()
                        .map_err(|_| "--confirmations must be a number".to_string())?;
                    if parsed == 0 {
                        return Err("--confirmations must be at least 1".to_string());
                    }
                    confirmations = Some(parsed);
                }
                "--poll-secs" => {
                    let text = value("--poll-secs")?;
                    poll_secs = text
                        .parse::<u64>()
                        .ok()
                        .filter(|secs| *secs > 0)
                        .ok_or_else(|| "--poll-secs must be a positive number".to_string())?;
                }
                "--escrow-vendor" => {
                    let text = value("--escrow-vendor")?;
                    let (seller, url) = text
                        .split_once('=')
                        .ok_or_else(|| "--escrow-vendor needs SELLER=URL".to_string())?;
                    let url = crate::peer_http::sale_base(url)?;
                    escrow_vendors.push((seller.trim().to_string(), url));
                }
                "--moderator" => {
                    let url = value("--moderator")?;
                    moderator_url = Some(crate::peer_http::sale_base(&url)?);
                }
                "--moderate" => moderate = true,
                "--vault" => {
                    vault = match value("--vault")?.as_str() {
                        "keystore" => VaultChoice::Keystore,
                        "passphrase" => VaultChoice::Passphrase,
                        "file" => VaultChoice::File,
                        other => {
                            return Err(format!(
                                "--vault must be keystore, passphrase, or file, not {other:?}"
                            ))
                        }
                    }
                }
                "--shop-origin" => {
                    shop_origin = crate::http_guard::parse_shop_origin(&value("--shop-origin")?)?
                }
                "--no-pair-codes" => pair_codes = false,
                "--proxy" => proxy = Some(crate::egress::Egress::parse_proxy(&value("--proxy")?)?),
                "--tor" => tor = true,
                "--no-rates" => live_rates = false,
                "--fixed-rates" => {
                    let (btc, zec, xmr) = parse_fixed_rates(&value("--fixed-rates")?)?;
                    fixed_rates = Some((btc, zec));
                    fixed_xmr_usd = xmr;
                }
                "--no-introductions" => introductions = false,
                "--discovery-replica" => discovery_replica = true,
                "--no-mainnet-rail-defaults" => no_mainnet_rail_defaults = true,
                "--bootstrap-replica" => {
                    let onion = value("--bootstrap-replica")?;
                    tormail::OnionAddress::parse(&onion).map_err(|err| err.to_string())?;
                    bootstrap_replicas.push(onion);
                }
                "--discovery-warm" => {
                    let text = value("--discovery-warm")?;
                    let parsed: usize = text
                        .parse()
                        .map_err(|_| "--discovery-warm must be a number".to_string())?;
                    if !(crate::discovery_peers::WARM_PEERS_MIN
                        ..=crate::discovery_peers::WARM_PEERS_MAX)
                        .contains(&parsed)
                    {
                        return Err("--discovery-warm must be between 4 and 8".to_string());
                    }
                    discovery_warm = parsed;
                }
                "--tracking" => {
                    tracking_aftership = match value("--tracking")?.as_str() {
                        "aftership" => true,
                        other => {
                            return Err(format!("--tracking must be aftership, not {other:?}"))
                        }
                    }
                }
                "--xmr-daemon" => {
                    let text = value("--xmr-daemon")?;
                    xmr_daemons.extend(
                        text.split(',')
                            .map(str::trim)
                            .filter(|url| !url.is_empty())
                            .map(String::from),
                    );
                }
                "--zec-indexer" => {
                    let text = value("--zec-indexer")?;
                    zec_indexers.extend(
                        text.split(',')
                            .map(str::trim)
                            .filter(|url| !url.is_empty())
                            .map(String::from),
                    );
                }
                "--follow" => follows.push(crate::replicas::normalize(&value("--follow")?)?),
                "--onion" => onion = true,
                "--admission-key" => admission_key = Some(PathBuf::from(value("--admission-key")?)),
                "--local-shop" => {
                    let path = PathBuf::from(value("--local-shop")?);
                    if !path.join("index.html").is_file() {
                        return Err(
                            "--local-shop needs a directory that contains index.html".to_string()
                        );
                    }
                    local_shop = Some(path);
                }
                other if !other.starts_with('-') => {
                    port = other
                        .parse()
                        .map_err(|_| "port must be a number".to_string())?;
                }
                other => return Err(format!("unknown option {other}")),
            }
        }
        let network = match network {
            Some(chosen) => chosen,
            None => match NetworkMode::from_env() {
                Some(parsed) => parsed?,
                None => NetworkMode::Mainnet,
            },
        };
        if fixed_rates.is_some() && network != NetworkMode::Testnet4 {
            return Err(
                "--fixed-rates is for testnet4 only. Mainnet prices come from the rate servers"
                    .to_string(),
            );
        }
        let peers = peers
            .iter()
            .map(|peer| crate::chain_backend::parse_peer(peer, network))
            .collect::<Result<Vec<_>, _>>()?;
        let public_fallback = match public_fallback {
            Some(choice) => choice,
            None => network == NetworkMode::Testnet4 && peers.is_empty(),
        };
        crate::chain_backend::ChainPlan::choose(network, &peers, &esplora, public_fallback)?;
        if tor && proxy.is_some() {
            return Err("--tor runs its own proxy; drop --proxy or --tor".to_string());
        }
        let mut xmr_daemons = expand_default_xmr_daemons(xmr_daemons, network)?;
        let mut zec_indexers = expand_default_zec_indexers(zec_indexers, network)?;
        // The real built-in proxy address is known only once it listens.
        let reach = if tor {
            Some(BUILT_IN_TOR_STAND_IN.to_string())
        } else {
            proxy.clone()
        };
        // Coin settings can turn a rail off even when the desktop still passes
        // its flags. Skip that rail's reach checks so a Monero-only node starts
        // without Tor just to refuse Lightning, Zcash, or a public daemon.
        let coins = crate::coins::load(&network.data_dir(&data_root));
        // A mainnet node that already has Tor can use the public rails without
        // naming a server. Without Tor those servers stay off, so they never
        // see this machine. An explicit `--xmr-daemon` or `--zec-indexer` wins.
        // Coin settings still skip a rail the user turned off.
        // `--no-mainnet-rail-defaults` skips that fill so a gateway can leave
        // the coins on for guest checkout without running its own wallets.
        if network == NetworkMode::Mainnet && reach.is_some() && !no_mainnet_rail_defaults {
            if coins.monero && xmr_daemons.is_empty() {
                xmr_daemons = DEFAULT_MAINNET_XMR_DAEMONS
                    .iter()
                    .map(|url| url.to_string())
                    .collect();
            }
            if coins.zcash && zec_indexers.is_empty() {
                zec_indexers = DEFAULT_MAINNET_ZEC_INDEXERS
                    .iter()
                    .map(|url| url.to_string())
                    .collect();
            }
            if coins.bitcoin && coins.lightning && !lightning.is_on() {
                lightning.enable();
            }
        }
        if coins.monero && !xmr_daemons.is_empty() {
            openbazaar_xmr::DaemonConfig::new(network.monero(), &xmr_daemons, reach.clone())?;
        }
        if coins.zcash && !zec_indexers.is_empty() {
            openbazaar_zec::IndexerConfig::new(network.zcash(), &zec_indexers, reach.clone())?;
        }
        if coins.bitcoin && coins.lightning {
            lightning.plan(network, reach.as_deref())?;
        }
        Ok(Self {
            port,
            network,
            data_root,
            esplora_urls: esplora,
            peers,
            public_fallback,
            confirmations: confirmations.unwrap_or_else(|| network.default_confirmations()),
            poll_secs,
            escrow_vendors,
            moderator_url,
            moderate,
            vault,
            shop_origin,
            pair_codes,
            proxy,
            tor,
            live_rates: live_rates && fixed_rates.is_none(),
            fixed_rates,
            fixed_xmr_usd,
            tracking_aftership,
            introductions,
            discovery_replica,
            bootstrap_replicas,
            discovery_warm,
            xmr_daemons,
            zec_indexers,
            lightning,
            follows,
            local_shop,
            onion,
            admission_key,
        })
    }

    /// The Monero daemons these flags select, or `None` when Monero is off.
    pub fn xmr_config(&self) -> Option<openbazaar_xmr::DaemonConfig> {
        (!self.xmr_daemons.is_empty()).then(|| {
            openbazaar_xmr::DaemonConfig::new(
                self.network.monero(),
                &self.xmr_daemons,
                self.proxy.clone(),
            )
            .expect("parse already checked --xmr-daemon")
        })
    }

    /// The Zcash indexers these flags select, or `None` when Zcash is off.
    pub fn zec_config(&self) -> Option<openbazaar_zec::IndexerConfig> {
        (!self.zec_indexers.is_empty()).then(|| {
            openbazaar_zec::IndexerConfig::new(
                self.network.zcash(),
                &self.zec_indexers,
                self.proxy.clone(),
            )
            .expect("parse already checked --zec-indexer")
        })
    }

    pub fn data_dir(&self) -> PathBuf {
        self.network.data_dir(&self.data_root)
    }

    /// Escrow peers for this node. It advertises its own loopback port. On
    /// testnet4 a dispute goes to the test network's moderator unless
    /// `--moderator` names another, or this node is the moderator.
    pub fn escrow_config(&self) -> crate::EscrowConfig {
        let default_moderator = (self.network == NetworkMode::Testnet4 && !self.moderate)
            .then(crate::test_network::test_network_moderator);
        crate::EscrowConfig {
            mailbox_url: Some(format!("http://127.0.0.1:{}", self.port)),
            vendors: self.escrow_vendors.iter().cloned().collect(),
            moderator_url: self.moderator_url.clone().or(default_moderator),
            moderates: self.moderate,
        }
    }

    pub fn egress(&self) -> crate::Egress {
        crate::Egress {
            proxy: self.proxy.clone(),
            live_rates: self.live_rates,
        }
    }

    /// The chain backend these flags select.
    ///
    /// With `--proxy`, mempool.space's clearnet host is its onion. Blockstream
    /// stays on clearnet: that host already answers through Tor.
    pub fn chain_plan(&self) -> crate::ChainPlan {
        let plan = crate::ChainPlan::choose(
            self.network,
            &self.peers,
            &self.esplora_urls,
            self.public_fallback,
        )
        .expect("parse already checked the chain flags");
        if self.proxy.is_some() {
            plan.through_proxy()
        } else {
            plan
        }
    }

    /// True when chain queries may go to a server that is not on this machine or LAN.
    pub fn uses_public_server(&self) -> bool {
        self.chain_plan()
            .esplora_servers()
            .iter()
            .any(|url| !is_private_url(url))
    }
}

/// mempool.space's official onion, from the `Onion-Location` header on
/// `https://mempool.space`. One host serves every network. The path selects
/// it: `/api` (mainnet), `/testnet4/api`, `/testnet/api`, `/signet/api`.
/// Onion services are not the clearnet TLS name, so the scheme is `http`.
pub(crate) const MEMPOOL_ONION_HOST: &str =
    "mempoolhqx4isw62xs7abwphsq7ldayuidyx2v2oethdhhj6mlo2r6ad.onion";

/// `--xmr-daemon default` on testnet4: public Monero stagenet daemons. The
/// onions are tried first, so a Tor exit does not see the RPC while one of
/// them answers. The first and third are plowsof's (monerodevs.org); the
/// second is another operator, so a payment is broadcast through a different
/// operator than the one that served its ring members. The last is that same
/// operator's clearnet stagenet node, reached through the node's Tor SOCKS,
/// and it is tried only after every onion in the attempt has failed. A live
/// scan saw each onion accept `get_info` and then time out on the block
/// fetch; this node returned `get_info` and a block in under a second over
/// the same SOCKS proxy. The desktop app and the home-node packages use this
/// list.
pub const DEFAULT_STAGENET_XMR_DAEMONS: [&str; 4] = [
    "http://plowsoffjexmxalw73tkjmf422gq6575fc7vicuu4javzn2ynnte6tyd.onion:38089",
    "http://ct36dsbe3oubpbebpxmiqz4uqk6zb6nhmkhoekileo4fts23rvuse2qd.onion:38081",
    "http://plowsof3t5hogddwabaeiyrno25efmzfxyro2vligremt7sxpsclfaid.onion:38089",
    "http://node.monerodevs.org:38089",
];

/// Checks flags that need a proxy while `--tor` has not started one yet.
const BUILT_IN_TOR_STAND_IN: &str = "socks5h://127.0.0.1:9";

/// Public mainnet monerod nodes used by the Railway mainnet stores. The two
/// onion services are tried first. `node.monerodevs.org` is the clearnet
/// fallback, still reached only through `--proxy` or `--tor`.
pub const DEFAULT_MAINNET_XMR_DAEMONS: [&str; 3] = [
    "http://moneroceo23uhkg37wq5ovavmbzpri5ozjwimnnnxwqrnuwzzpbajeid.onion:18089",
    "http://burgscyxpyy54a3hyl7bcn3qq4zcvkzabx6744vglve535l6kqjvtmid.onion:18089",
    "http://node.monerodevs.org:18089",
];

/// Public mainnet Zcash indexers. The first two are the ones the Railway
/// mainnet stores use; `rpc.fastz.cash` is a third operator to fall back on.
/// All are dialed only through `--proxy` or `--tor`. The client tries them in
/// order.
pub const DEFAULT_MAINNET_ZEC_INDEXERS: [&str; 3] = [
    "https://zec.rocks:443",
    "https://zec-node.cakewallet.com:443",
    "https://rpc.fastz.cash:443",
];

/// Replace `default` with the public daemon list for this network.
fn expand_default_xmr_daemons(
    urls: Vec<String>,
    network: NetworkMode,
) -> Result<Vec<String>, String> {
    if !urls.iter().any(|url| url == "default") {
        return Ok(urls);
    }
    let defaults: &[&str] = match network {
        NetworkMode::Testnet4 => &DEFAULT_STAGENET_XMR_DAEMONS,
        NetworkMode::Mainnet => &DEFAULT_MAINNET_XMR_DAEMONS,
    };
    let mut expanded = Vec::new();
    for url in urls {
        if url == "default" {
            expanded.extend(defaults.iter().map(|url| url.to_string()));
        } else {
            expanded.push(url);
        }
    }
    Ok(expanded)
}

/// Replace `default` with [`DEFAULT_MAINNET_ZEC_INDEXERS`]. Testnet4 names its
/// own indexer on the command line; `default` there is refused.
fn expand_default_zec_indexers(
    urls: Vec<String>,
    network: NetworkMode,
) -> Result<Vec<String>, String> {
    if !urls.iter().any(|url| url == "default") {
        return Ok(urls);
    }
    if network != NetworkMode::Mainnet {
        return Err(
            "--zec-indexer default is for mainnet. On testnet4, name the indexer".to_string(),
        );
    }
    let mut expanded = Vec::new();
    for url in urls {
        if url == "default" {
            expanded.extend(
                DEFAULT_MAINNET_ZEC_INDEXERS
                    .iter()
                    .map(|url| url.to_string()),
            );
        } else {
            expanded.push(url);
        }
    }
    Ok(expanded)
}

/// `BTCUSD=N,ZECUSD=N`, each a whole number of dollars above zero.
fn parse_fixed_rates(text: &str) -> Result<(u32, u32, Option<u32>), String> {
    let refused = || {
        format!("--fixed-rates must be BTCUSD=N,ZECUSD=N[,XMRUSD=N] in whole dollars, not {text:?}")
    };
    let dollars = |pair: &str, name: &str| {
        pair.strip_prefix(name)
            .and_then(|n| n.parse().ok())
            .filter(|n| *n > 0)
            .ok_or_else(refused)
    };
    match text.split(',').collect::<Vec<_>>()[..] {
        [btc, zec] => Ok((dollars(btc, "BTCUSD=")?, dollars(zec, "ZECUSD=")?, None)),
        [btc, zec, xmr] => Ok((
            dollars(btc, "BTCUSD=")?,
            dollars(zec, "ZECUSD=")?,
            Some(dollars(xmr, "XMRUSD=")?),
        )),
        _ => Err(refused()),
    }
}

/// The Esplora base to dial for the tip, fees, and broadcasts.
///
/// With a proxy, a `mempool.space` host becomes [`MEMPOOL_ONION_HOST`] and the
/// path stays (`/api`, `/testnet4/api`, `/signet/api`, and the same for any
/// other prefix mempool publishes). Blockstream and every other host are
/// unchanged. Without a proxy, `url` is returned as given.
pub(crate) fn esplora_base(url: &str, proxied: bool) -> String {
    let url = url.trim();
    if !proxied {
        return url.to_string();
    }
    let Ok(parsed) = url::Url::parse(url) else {
        return url.to_string();
    };
    if !parsed
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("mempool.space"))
    {
        return url.to_string();
    }
    let path = parsed.path().trim_end_matches('/');
    format!("http://{MEMPOOL_ONION_HOST}{path}")
}

pub(crate) fn is_private_url(url: &str) -> bool {
    // A backslash is not a path separator here. The URL parser accepts some of
    // them, and a split on "://" would call the wrong host private.
    if url.contains('\\') {
        return false;
    }
    let Ok(parsed) = url::Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    // mempool's onion is still a public server. Treating it as this node's
    // own onion would send it the wallet's addresses.
    if host.eq_ignore_ascii_case(MEMPOOL_ONION_HOST) {
        return false;
    }
    if host == "localhost" || host.ends_with(".local") || host.ends_with(".onion") {
        return true;
    }
    match parsed.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        _ => false,
    }
}

/// Parse an address and require that it belongs to `network`.
pub(crate) fn address_for(text: &str, network: NetworkMode) -> Result<Address, String> {
    let unchecked =
        Address::from_str(text.trim()).map_err(|_| "That is not a bitcoin address.".to_string())?;
    unchecked
        .require_network(network.bitcoin())
        .map_err(|_| format!("That address is not a {network} address."))
}

pub(crate) fn offer_for(text: &str, network: NetworkMode) -> Result<Bolt12Offer, String> {
    let offer = Bolt12Offer::parse(text).map_err(|err| err.to_string())?;
    if !offer.is_for(network.bitcoin()) {
        return Err(format!("That offer is not for {network}."));
    }
    Ok(offer)
}

pub(crate) fn code_for(text: &str, network: NetworkMode) -> Result<SilentPaymentCode, String> {
    let code = SilentPaymentCode::parse(text).map_err(|err| err.to_string())?;
    if !code.is_for(network.bitcoin()) {
        return Err(format!("That silent-payment code is not for {network}."));
    }
    Ok(code)
}

/// BIP 21 URI for one address and amount.
pub(crate) fn bip21(address: &Address, amount: Amount) -> String {
    let sats = amount.to_sat();
    let whole = sats / 100_000_000;
    let fraction = sats % 100_000_000;
    let btc = if fraction == 0 {
        whole.to_string()
    } else {
        let digits = format!("{fraction:08}");
        format!("{whole}.{}", digits.trim_end_matches('0'))
    };
    format!("bitcoin:{address}?amount={btc}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|text| text.to_string()).collect()
    }

    fn testnet4(extra: &[&str]) -> Vec<String> {
        let mut list = vec!["--network".to_string(), "testnet4".to_string()];
        list.extend(extra.iter().map(|text| text.to_string()));
        list
    }

    /// Parse without `--network`, ignoring a leftover `OB_NETWORK` from another test.
    fn parse_default(list: &[String]) -> Result<ServeOptions, String> {
        if list.iter().any(|arg| arg == "--network") {
            return ServeOptions::parse(list);
        }
        let _guard = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let previous = std::env::var("OB_NETWORK").ok();
        std::env::remove_var("OB_NETWORK");
        let result = ServeOptions::parse(list);
        match previous {
            Some(value) => std::env::set_var("OB_NETWORK", value),
            None => std::env::remove_var("OB_NETWORK"),
        }
        result
    }

    #[test]
    fn mainnet_is_the_default_and_testnet4_needs_the_exact_flag() {
        let options = parse_default(&[]).unwrap();
        assert_eq!(options.network, NetworkMode::Mainnet);
        assert_eq!(options.port, 8787);
        assert_eq!(options.confirmations, 3);
        assert_eq!(options.data_dir(), PathBuf::from("data/mainnet"));
        assert!(options.esplora_urls.is_empty());
        assert!(
            !options.uses_public_server(),
            "mainnet uses compact filters and no public server by default"
        );

        let test = ServeOptions::parse(&testnet4(&["9100"])).unwrap();
        assert_eq!(test.network, NetworkMode::Testnet4);
        assert_eq!(test.port, 9100);
        assert_eq!(test.confirmations, 1);
        assert_eq!(test.data_dir(), PathBuf::from("data/testnet4"));
        assert_eq!(
            test.chain_plan().esplora_servers(),
            [
                "https://mempool.space/testnet4/api",
                "https://blockstream.info/testnet4/api"
            ],
            "testnet4 falls back to public Esplora only while no filter peer answers"
        );

        for bad in [
            &["--network"][..],
            &["--network", "bitcoin"][..],
            &["--network", "Mainnet"][..],
            &["--network", "main"][..],
            &["--network", "testnet"][..],
            &["--mainnet"][..],
        ] {
            assert!(ServeOptions::parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn ob_network_selects_testnet4_and_the_flag_wins() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let previous = std::env::var("OB_NETWORK").ok();
        std::env::set_var("OB_NETWORK", "testnet4");
        let from_env = ServeOptions::parse(&[]).unwrap();
        assert_eq!(from_env.network, NetworkMode::Testnet4);
        assert_eq!(from_env.data_dir(), PathBuf::from("data/testnet4"));
        let flagged = ServeOptions::parse(&args(&["--network", "mainnet"])).unwrap();
        assert_eq!(flagged.network, NetworkMode::Mainnet);
        std::env::set_var("OB_NETWORK", "mainnet");
        let env_main = ServeOptions::parse(&[]).unwrap();
        assert_eq!(env_main.network, NetworkMode::Mainnet);
        let flagged_test = ServeOptions::parse(&args(&["--network", "testnet4"])).unwrap();
        assert_eq!(flagged_test.network, NetworkMode::Testnet4);
        std::env::set_var("OB_NETWORK", "bitcoin");
        assert!(ServeOptions::parse(&[]).is_err());
        match previous {
            Some(value) => std::env::set_var("OB_NETWORK", value),
            None => std::env::remove_var("OB_NETWORK"),
        }
    }

    #[test]
    fn mainnet_and_testnet4_data_dirs_differ() {
        let main = parse_default(&[]).unwrap();
        let test = ServeOptions::parse(&testnet4(&[])).unwrap();
        assert_eq!(main.data_dir(), PathBuf::from("data/mainnet"));
        assert_eq!(test.data_dir(), PathBuf::from("data/testnet4"));
        assert_ne!(main.data_dir(), test.data_dir());
        assert_eq!(
            NetworkMode::Mainnet.default_esplora(),
            ["https://mempool.space/api", "https://blockstream.info/api"]
        );
    }

    #[test]
    fn onion_listen_keeps_the_shop_on_loopback() {
        let options = ServeOptions::parse(&args(&["9000", "--onion"])).unwrap();
        assert!(options.onion);
        assert_eq!(
            options.escrow_config().mailbox_url.as_deref(),
            Some("http://127.0.0.1:9000")
        );
        assert!(!parse_default(&[]).unwrap().onion);
        let moderator = |flags: &[&str]| {
            ServeOptions::parse(&args(flags))
                .unwrap()
                .escrow_config()
                .moderator_url
        };
        let railway = format!(
            "http://{}",
            crate::test_network::TEST_NETWORK_MODERATOR_ONION
        );
        assert_eq!(
            moderator(&["--network", "testnet4"]),
            Some(railway),
            "testnet4 disputes go to the test network's moderator"
        );
        assert_eq!(
            moderator(&[
                "--network",
                "testnet4",
                "--moderator",
                "http://127.0.0.1:9100"
            ])
            .as_deref(),
            Some("http://127.0.0.1:9100")
        );
        assert_eq!(
            moderator(&["--network", "testnet4", "--moderate"]),
            None,
            "the moderator does not write to itself"
        );
        assert_eq!(
            moderator(&["--network", "mainnet"]),
            None,
            "the fixture moderator is testnet4 only"
        );
        let clearnet = "http://203.0.113.5:8787";
        assert!(ServeOptions::parse(&args(&["--moderator", clearnet])).is_err());
        assert!(
            ServeOptions::parse(&args(&["--escrow-vendor", &format!("Shop={clearnet}")])).is_err()
        );
    }

    #[test]
    fn local_surface_flags_parse() {
        let options = parse_default(&[]).unwrap();
        assert_eq!(
            options.vault,
            VaultChoice::Keystore,
            "the key goes to the OS keystore unless told otherwise"
        );
        assert_eq!(options.shop_origin, "http://127.0.0.1:4173");
        assert!(
            options.pair_codes
                && options.live_rates
                && options.introductions
                && options.proxy.is_none()
        );
        assert!(
            !options.tracking_aftership,
            "shipment tracking is off until the seller turns it on"
        );
        assert!(
            ServeOptions::parse(&args(&["--tracking", "aftership"]))
                .unwrap()
                .tracking_aftership
        );
        assert!(
            ServeOptions::parse(&args(&["--tracking", "OB_TRACKING_API_KEY=secret"])).is_err(),
            "a tracking key is never a flag value"
        );
        let options = ServeOptions::parse(&args(&[
            "--vault",
            "passphrase",
            "--shop-origin",
            "http://localhost:19006",
            "--no-pair-codes",
            "--proxy",
            "socks5://127.0.0.1:9050",
            "--no-rates",
            "--no-introductions",
        ]))
        .unwrap();
        assert_eq!(options.vault, VaultChoice::Passphrase);
        assert!(
            resolve_vault_mode(VaultChoice::Passphrase, Some("secret"), false)
                .unwrap()
                .is_some_and(|mode| matches!(mode, crate::VaultMode::Passphrase(ref text) if text == "secret")),
            "a set env is used without a terminal"
        );
        assert!(
            matches!(
                resolve_vault_mode(VaultChoice::Passphrase, None, false).unwrap(),
                Some(crate::VaultMode::File)
            ),
            "no terminal and no env uses --vault file"
        );
        assert!(
            resolve_vault_mode(VaultChoice::Passphrase, Some(""), false)
                .unwrap()
                .is_some_and(|mode| matches!(mode, crate::VaultMode::File)),
            "an empty env is the same as unset"
        );
        assert!(
            resolve_vault_mode(VaultChoice::Passphrase, None, true)
                .unwrap()
                .is_none(),
            "a terminal with no env means prompt"
        );
        assert!(matches!(
            resolve_vault_mode(VaultChoice::File, None, false).unwrap(),
            Some(crate::VaultMode::File)
        ));
        assert_eq!(options.shop_origin, "http://localhost:19006");
        assert!(!options.pair_codes && !options.live_rates && !options.introductions);
        assert_eq!(options.proxy.as_deref(), Some("socks5h://127.0.0.1:9050"));
        for bad in [
            &["--vault", "plain"][..],
            &["--shop-origin", "https://evil.example"],
            &["--proxy", "http://127.0.0.1:8080"],
        ] {
            assert!(ServeOptions::parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn built_in_tor_stands_in_for_a_proxy_and_monero_has_a_testnet4_default() {
        let options = ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--tor",
            "--xmr-daemon",
            "default",
            "--lightning",
        ]))
        .unwrap();
        assert!(options.tor);
        assert_eq!(
            options.proxy, None,
            "serve sets the proxy once built-in Tor listens"
        );
        assert_eq!(
            options.xmr_daemons,
            DEFAULT_STAGENET_XMR_DAEMONS.map(String::from).to_vec()
        );
        let onions = &DEFAULT_STAGENET_XMR_DAEMONS[..DEFAULT_STAGENET_XMR_DAEMONS.len() - 1];
        assert!(
            onions
                .iter()
                .all(|url| url.starts_with("http://") && url.contains(".onion:")),
            "onions are tried before the clearnet fallback"
        );
        assert_eq!(
            DEFAULT_STAGENET_XMR_DAEMONS[DEFAULT_STAGENET_XMR_DAEMONS.len() - 1],
            "http://node.monerodevs.org:38089"
        );
        assert!(
            ServeOptions::parse(&args(&["--network", "testnet4", "--xmr-daemon", "default"]))
                .is_err(),
            "an onion daemon needs a proxy or --tor"
        );
        assert!(
            ServeOptions::parse(&args(&["--tor", "--proxy", "socks5h://127.0.0.1:9050"])).is_err()
        );
        let mixed = ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--tor",
            "--xmr-daemon",
            "http://127.0.0.1:38081,default",
        ]))
        .unwrap();
        assert_eq!(mixed.xmr_daemons.len(), 5);
        assert_eq!(mixed.xmr_daemons[0], "http://127.0.0.1:38081");
        let mainnet = ServeOptions::parse(&args(&[
            "--network",
            "mainnet",
            "--tor",
            "--xmr-daemon",
            "default",
        ]))
        .unwrap();
        assert_eq!(
            mainnet.xmr_daemons,
            DEFAULT_MAINNET_XMR_DAEMONS.map(String::from).to_vec()
        );
        assert!(
            ServeOptions::parse(&args(&["--network", "mainnet", "--xmr-daemon", "default"]))
                .is_err(),
            "a mainnet onion daemon needs a proxy or --tor"
        );
        let auto = ServeOptions::parse(&args(&["--network", "mainnet", "--tor"])).unwrap();
        assert_eq!(
            auto.xmr_daemons,
            DEFAULT_MAINNET_XMR_DAEMONS.map(String::from).to_vec()
        );
        assert_eq!(
            auto.zec_indexers,
            DEFAULT_MAINNET_ZEC_INDEXERS.map(String::from).to_vec()
        );
        assert!(auto.lightning.is_on());
        let gateway = ServeOptions::parse(&args(&[
            "--network",
            "mainnet",
            "--proxy",
            "socks5h://127.0.0.1:9050",
            "--no-mainnet-rail-defaults",
        ]))
        .unwrap();
        assert!(gateway.xmr_daemons.is_empty());
        assert!(gateway.zec_indexers.is_empty());
        assert!(!gateway.lightning.is_on());
        let gateway_explicit = ServeOptions::parse(&args(&[
            "--network",
            "mainnet",
            "--proxy",
            "socks5h://127.0.0.1:9050",
            "--no-mainnet-rail-defaults",
            "--xmr-daemon",
            "default",
            "--zec-indexer",
            "default",
            "--lightning",
        ]))
        .unwrap();
        assert_eq!(
            gateway_explicit.xmr_daemons,
            DEFAULT_MAINNET_XMR_DAEMONS.map(String::from).to_vec()
        );
        assert_eq!(
            gateway_explicit.zec_indexers,
            DEFAULT_MAINNET_ZEC_INDEXERS.map(String::from).to_vec()
        );
        assert!(gateway_explicit.lightning.is_on());
        let bare = ServeOptions::parse(&args(&["--network", "mainnet"])).unwrap();
        assert!(bare.xmr_daemons.is_empty());
        assert!(bare.zec_indexers.is_empty());
        assert!(!bare.lightning.is_on());
        assert!(!parse_default(&[]).unwrap().tor);
    }

    #[test]
    fn fixed_rates_are_for_testnet4_and_ask_no_rate_server() {
        let fixed = &[
            "--network",
            "testnet4",
            "--fixed-rates",
            "BTCUSD=100000,ZECUSD=50",
        ][..];
        let options = ServeOptions::parse(&args(fixed)).unwrap();
        assert_eq!(options.fixed_rates, Some((100_000, 50)));
        assert!(
            !options.live_rates && !options.egress().live_rates,
            "no rate server is asked"
        );
        let tor = &["--no-rates", "--proxy", "socks5h://127.0.0.1:9050"][..];
        assert_eq!(
            ServeOptions::parse(&args(&[fixed, tor].concat()))
                .unwrap()
                .fixed_rates,
            Some((100_000, 50))
        );
        assert_eq!(parse_default(&[]).unwrap().fixed_rates, None);
        assert_eq!(options.fixed_xmr_usd, None);
        let with_xmr = ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--fixed-rates",
            "BTCUSD=100000,ZECUSD=50,XMRUSD=300",
        ]))
        .unwrap();
        assert_eq!(
            (with_xmr.fixed_rates, with_xmr.fixed_xmr_usd),
            (Some((100_000, 50)), Some(300))
        );
        assert!(ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--fixed-rates",
            "BTCUSD=1,ZECUSD=1,XMRUSD=0"
        ]))
        .is_err());
        assert!(ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--fixed-rates",
            "BTCUSD=1,ZECUSD=1,ETHUSD=2"
        ]))
        .is_err());

        let err =
            ServeOptions::parse(&args(&[fixed, &["--network", "mainnet"]].concat())).unwrap_err();
        assert!(err.contains("--fixed-rates is for testnet4 only"), "{err}");
        for bad in [
            "BTCUSD=100000",
            "ZECUSD=50,BTCUSD=100000",
            "BTCUSD=0,ZECUSD=50",
            "BTCUSD=100000,ZECUSD=49.5",
            "BTCUSD=100000,ZECUSD=50,EURUSD=1",
        ] {
            let err = ServeOptions::parse(&args(&["--network", "testnet4", "--fixed-rates", bad]))
                .unwrap_err();
            assert!(
                err.contains("--fixed-rates must be BTCUSD=N,ZECUSD=N"),
                "{bad}: {err}"
            );
        }
        assert!(ServeOptions::parse(&args(&["--network", "testnet4", "--fixed-rates"])).is_err());
    }

    #[test]
    fn private_servers_are_recognized() {
        for url in [
            "http://127.0.0.1:3002",
            "http://localhost:3000/api",
            "http://192.168.1.20:3002",
            "http://[::1]:3002",
            "http://node.local/api",
        ] {
            let options = ServeOptions::parse(&args(&["--esplora", url])).unwrap();
            assert!(!options.uses_public_server(), "{url}");
        }
        let public =
            ServeOptions::parse(&args(&["--esplora", "https://blockstream.info/api"])).unwrap();
        assert!(public.uses_public_server());
        assert!(
            is_private_url("http://mempool.space@127.0.0.1/api"),
            "the host is the loopback address"
        );
        assert!(
            !is_private_url("http://127.0.0.1@mempool.space/api"),
            "the host is mempool.space"
        );
        assert!(!is_private_url("http://127.0.0.1\\@127.0.0.1/"));
        assert!(!is_private_url("not a url"));
        assert!(is_private_url("http://10.1.2.3:3002"));
        assert!(is_private_url("http://[fd00::1]/api"));
        let mixed = ServeOptions::parse(&args(&[
            "--esplora",
            "http://127.0.0.1:3002, https://mempool.space/api",
        ]))
        .unwrap();
        assert!(mixed.uses_public_server());
    }

    #[test]
    fn esplora_servers_are_an_ordered_list() {
        let options = ServeOptions::parse(&args(&[
            "--esplora",
            "http://127.0.0.1:3002,http://node.local/api",
            "--esplora",
            "http://192.168.1.20:3002",
        ]))
        .unwrap();
        assert_eq!(
            options.esplora_urls,
            [
                "http://127.0.0.1:3002",
                "http://node.local/api",
                "http://192.168.1.20:3002"
            ]
        );
        assert!(!options.uses_public_server());
        assert!(ServeOptions::parse(&args(&["--esplora", " , "])).is_err());
        let main = ServeOptions::parse(&args(&["--network", "mainnet"])).unwrap();
        assert!(main.esplora_urls.iter().all(|url| !url.contains("testnet")));
    }

    #[test]
    fn chain_backend_flags() {
        use crate::ChainPlan;
        let main = ServeOptions::parse(&args(&["--network", "mainnet"])).unwrap();
        let ChainPlan::Filters { config, fallback } = main.chain_plan() else {
            panic!("filters are the default")
        };
        assert!(!config.only_these_peers && fallback.is_empty());

        let opted =
            ServeOptions::parse(&args(&["--network", "mainnet", "--public-fallback"])).unwrap();
        assert_eq!(
            opted.chain_plan().esplora_servers(),
            ["https://mempool.space/api", "https://blockstream.info/api"]
        );
        assert!(opted.uses_public_server());
        let quiet =
            ServeOptions::parse(&args(&["--network", "testnet4", "--no-public-fallback"])).unwrap();
        assert!(quiet.chain_plan().esplora_servers().is_empty() && !quiet.uses_public_server());

        let own = ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--peer",
            "192.168.1.5:48333,node.local",
            "--peer",
            "[::1]:18444",
        ]))
        .unwrap();
        assert_eq!(
            own.peers,
            [
                ("192.168.1.5".to_string(), 48333),
                ("node.local".to_string(), 48333),
                ("::1".to_string(), 18444)
            ]
        );
        let ChainPlan::Filters { config, fallback } = own.chain_plan() else {
            panic!("--peer uses filters")
        };
        assert!(
            config.only_these_peers && fallback.is_empty(),
            "own node: no seeds, no fallback"
        );
        assert!(!own.uses_public_server());
        let main_peer =
            ServeOptions::parse(&args(&["--network", "mainnet", "--peer", "10.0.0.2"])).unwrap();
        assert_eq!(main_peer.peers, [("10.0.0.2".to_string(), 8333)]);

        for bad in [
            &[
                "--network",
                "testnet4",
                "--peer",
                "10.0.0.2",
                "--esplora",
                "http://127.0.0.1:3002",
            ][..],
            &[
                "--network",
                "testnet4",
                "--peer",
                "10.0.0.2",
                "--public-fallback",
            ],
            &["--network", "testnet4", "--peer", "10.0.0.2:0"],
            &["--network", "testnet4", "--peer", "a:b:c"],
            &["--network", "testnet4", "--peer", "user@host:1"],
        ] {
            assert!(ServeOptions::parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_proxied_mempool_base_is_its_onion() {
        let onion = format!("http://{MEMPOOL_ONION_HOST}");
        let clear = ServeOptions::parse(&testnet4(&[])).unwrap();
        assert_eq!(
            clear.chain_plan().esplora_servers(),
            [
                "https://mempool.space/testnet4/api",
                "https://blockstream.info/testnet4/api"
            ],
            "no proxy keeps the clearnet mempool host"
        );

        let tor = ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--proxy",
            "socks5h://127.0.0.1:9050",
        ]))
        .unwrap();
        assert_eq!(
            tor.chain_plan().esplora_servers(),
            [
                format!("{onion}/testnet4/api"),
                "https://blockstream.info/testnet4/api".to_string()
            ]
        );
        assert!(
            tor.uses_public_server(),
            "mempool's onion is still a public server"
        );
        assert!(is_private_url(
            "http://abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrst.onion/api"
        ));

        let main =
            ServeOptions::parse(&args(&["--network", "mainnet", "--public-fallback"])).unwrap();
        assert_eq!(
            main.chain_plan().esplora_servers(),
            ["https://mempool.space/api", "https://blockstream.info/api"]
        );
        let main_tor = ServeOptions::parse(&args(&[
            "--network",
            "mainnet",
            "--public-fallback",
            "--proxy",
            "socks5h://127.0.0.1:9050",
        ]))
        .unwrap();
        assert_eq!(
            main_tor.chain_plan().esplora_servers(),
            [
                format!("{onion}/api"),
                "https://blockstream.info/api".to_string()
            ]
        );
        assert!(main_tor.uses_public_server());

        let signet =
            ServeOptions::parse(&args(&["--esplora", "https://mempool.space/signet/api"])).unwrap();
        assert_eq!(
            signet.chain_plan().esplora_servers(),
            ["https://mempool.space/signet/api"]
        );
        let signet_tor = ServeOptions::parse(&args(&[
            "--esplora",
            "https://mempool.space/signet/api",
            "--proxy",
            "socks5h://127.0.0.1:9050",
        ]))
        .unwrap();
        assert_eq!(
            signet_tor.chain_plan().esplora_servers(),
            [format!("{onion}/signet/api")]
        );
        assert!(
            signet_tor.uses_public_server(),
            "the onion is not treated as this node's server"
        );
    }

    #[test]
    fn monero_is_off_by_default_and_never_public_without_tor_on_mainnet() {
        use openbazaar_xmr::XmrNetwork;
        assert_eq!(NetworkMode::Testnet4.monero(), XmrNetwork::Stagenet);
        assert_eq!(NetworkMode::Mainnet.monero(), XmrNetwork::Mainnet);
        assert!(
            parse_default(&[]).unwrap().xmr_config().is_none(),
            "no default Monero node"
        );
        let own = ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--xmr-daemon",
            "http://127.0.0.1",
        ]))
        .unwrap();
        let config = own.xmr_config().unwrap();
        assert_eq!(
            (config.network, config.nodes[0].url.as_str()),
            (XmrNetwork::Stagenet, "http://127.0.0.1:38081")
        );
        let main = [
            "--network",
            "mainnet",
            "--xmr-daemon",
            "http://node.example.org:18089",
        ];
        assert!(ServeOptions::parse(&args(&main))
            .unwrap_err()
            .contains("Tor"));
        let stagenet = [
            "--network",
            "testnet4",
            "--xmr-daemon",
            "http://node.example.org:38081",
        ];
        assert!(ServeOptions::parse(&args(&stagenet))
            .unwrap_err()
            .contains("Tor"));
        let tor = ServeOptions::parse(&args(
            &[&main[..], &["--proxy", "socks5h://127.0.0.1:9050"]].concat(),
        ))
        .unwrap();
        assert_eq!(tor.xmr_config().unwrap().privacy(), "remote-tor");
    }

    #[test]
    fn zcash_is_off_by_default_and_a_remote_indexer_needs_tor() {
        use openbazaar_zec::ZecNetwork;
        assert_eq!(NetworkMode::Testnet4.zcash(), ZecNetwork::Testnet);
        assert_eq!(NetworkMode::Mainnet.zcash(), ZecNetwork::Mainnet);
        assert!(
            parse_default(&[]).unwrap().zec_config().is_none(),
            "no default Zcash indexer"
        );
        let own = ServeOptions::parse(&args(&[
            "--network",
            "testnet4",
            "--zec-indexer",
            "http://127.0.0.1:8137,https://192.168.1.9",
        ]))
        .unwrap();
        let config = own.zec_config().unwrap();
        assert_eq!(config.network, ZecNetwork::Testnet);
        assert_eq!(
            config
                .servers
                .iter()
                .map(|server| server.url.as_str())
                .collect::<Vec<_>>(),
            ["http://127.0.0.1:8137", "https://192.168.1.9:443"]
        );
        assert_eq!(config.privacy(), "own-node");
        for network in ["testnet4", "mainnet"] {
            let remote = [
                "--network",
                network,
                "--zec-indexer",
                "https://zec.example.org",
            ];
            assert!(
                ServeOptions::parse(&args(&remote))
                    .unwrap_err()
                    .contains("Tor"),
                "{network}"
            );
            let tor = ServeOptions::parse(&args(
                &[&remote[..], &["--proxy", "socks5h://127.0.0.1:9050"]].concat(),
            ))
            .unwrap();
            assert_eq!(tor.zec_config().unwrap().privacy(), "remote-tor");
        }
        assert!(ServeOptions::parse(&args(&["--zec-indexer", "zec.example.org:9067"])).is_err());
    }

    #[test]
    fn addresses_from_the_wrong_network_are_rejected() {
        let mainnet = "bc1qw508d6qejxtdg4y5r3zarvary0c5xw7kv8f3t4";
        let testnet = "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx";
        let regtest = "bcrt1qw508d6qejxtdg4y5r3zarvary0c5xw7kygt080";
        assert!(address_for(mainnet, NetworkMode::Mainnet).is_ok());
        assert!(address_for(mainnet, NetworkMode::Testnet4).is_err());
        assert!(address_for(testnet, NetworkMode::Testnet4).is_ok());
        assert!(address_for(testnet, NetworkMode::Mainnet).is_err());
        assert!(address_for(regtest, NetworkMode::Testnet4).is_err());
        assert!(address_for("not an address", NetworkMode::Testnet4).is_err());
    }

    #[test]
    fn bip21_writes_the_amount_in_bitcoin() {
        let address = address_for(
            "tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx",
            NetworkMode::Testnet4,
        )
        .unwrap();
        assert_eq!(
            bip21(&address, Amount::from_sat(36_000)),
            "bitcoin:tb1qw508d6qejxtdg4y5r3zarvary0c5xw7kxpjzsx?amount=0.00036"
        );
        assert!(bip21(&address, Amount::from_sat(100_000_000)).ends_with("amount=1"));
        assert!(bip21(&address, Amount::from_sat(1)).ends_with("amount=0.00000001"));
    }

    #[test]
    fn admission_key_flag_parses() {
        let options =
            ServeOptions::parse(&args(&["--admission-key", "/data/seed-document.key"])).unwrap();
        assert_eq!(
            options.admission_key,
            Some(PathBuf::from("/data/seed-document.key"))
        );
        assert!(ServeOptions::parse(&args(&["--admission-key"])).is_err());
    }

    #[test]
    fn from_env_or_default_is_mainnet_unless_ob_network_is_testnet4() {
        let _lock = tests_env_lock();
        let previous = std::env::var("OB_NETWORK").ok();
        std::env::remove_var("OB_NETWORK");
        assert_eq!(NetworkMode::from_env_or_default(), NetworkMode::Mainnet);
        std::env::set_var("OB_NETWORK", "testnet4");
        assert_eq!(NetworkMode::from_env_or_default(), NetworkMode::Testnet4);
        std::env::set_var("OB_NETWORK", "bitcoin");
        assert_eq!(NetworkMode::from_env_or_default(), NetworkMode::Mainnet);
        match previous {
            Some(value) => std::env::set_var("OB_NETWORK", value),
            None => std::env::remove_var("OB_NETWORK"),
        }
    }
}
