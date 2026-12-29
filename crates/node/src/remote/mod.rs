//! Remote access to a home node from paired devices. Design and threat model:
//! `docs/home-node.md`; wire format: `docs/home-node-protocol.md`.
//!
//! As a server (`ob-node serve --remote`), the node publishes its admin API
//! as a restricted onion service that only paired devices can find
//! ([`services`]), and pipes it to a loopback [`gateway`]. The same Tor
//! client publishes a separate public onion that forwards only catalog,
//! order mail, reviews, and escrow mail. A device pairs
//! with a one-time code, its request is approved on the node after the owner
//! compares emoji ([`pairing`]), and it is registered with its own keys
//! ([`devices`]); from then on it signs every request ([`auth`]). With
//! `--lan` the same signed requests also arrive over an encrypted channel on
//! the local network ([`lan`]). There is no account and no relay.
//!
//! As a client, a node (the desktop app's sidecar) holds one device key for
//! one home node and forwards `/home/proxy/*` to it ([`home`]), so the same
//! shop window can manage a node elsewhere.

mod auth;
mod batch;
mod devices;
pub(crate) mod external_tor;
mod gateway;
mod home;
mod home_link;
mod home_pair;
mod lan;
mod local_http;
mod onion_check;
mod pair_cli;
mod pair_http;
mod pair_log;
mod pair_ready;
mod pairing;
mod passkeys;
mod policy;
mod protocol;
mod push;
mod services;
mod sync;
mod tor;
mod tor_counts;
mod tor_health;
pub(crate) mod tor_log;
pub(crate) use tor::{Tor, LIGHTNING_PORT};
mod web;
mod web_origin;
pub use web_origin::WebOrigin;

/// The web export for a browser on this machine. Unlike [`web::response`],
/// the page is not marked as a remote home-node client.
pub(crate) fn local_shop_page(dir: &Path, path: &str, head: &str) -> Option<Vec<u8>> {
    web::local_page(dir, path, web::accepts_gzip(head))
}

/// The shop page on the public store onion. No sign-in marker.
pub(crate) fn bare_shop_page(dir: &Path, path: &str, head: &str) -> Option<Vec<u8>> {
    web::bare_page(dir, path, web::accepts_gzip(head))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod vectors;

use std::io::IsTerminal;
use std::net::{SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::vault::Vault;
use crate::{Error, Node};

pub(crate) use home::{is_proxy_request, response as home_response};
pub(crate) use local_http::response as local_response;
pub use pair_cli::{devices_command, pair_command};

/// Set by the gateway on requests it forwards; names the signing device.
pub(crate) const REMOTE_DEVICE_HEADER: &str = "X-Ob-Remote-Device";
/// Set by the gateway: `tor:{generation}`, `lan`, or `loopback`.
pub(crate) const REMOTE_VIA_HEADER: &str = "X-Ob-Remote-Via";
pub(crate) const LAN_PORT: u16 = 8790;
/// On answers to signed requests while the node is moving: its new address.
pub(crate) const NEXT_ONION_HEADER: &str = "X-Ob-Next-Onion";

/// `serve` flags for remote access, taken out of the argument list before
/// the other flags are parsed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteConfig {
    /// `--remote`: publish the admin onion service.
    pub onion: bool,
    /// `--remote-listen 127.0.0.1:PORT`: the gateway's own address. Without
    /// `--remote` this is a loopback-only gateway for tests.
    pub listen: Option<SocketAddr>,
    /// `--lan` (all interfaces, port 8790) or `--lan-listen ADDR`: the
    /// encrypted LAN channel, the first-run setup page, and mDNS.
    pub lan: Option<SocketAddr>,
    /// `--web-dir DIR`: the web shop export served to remote browsers.
    pub web_dir: Option<PathBuf>,
    /// `--push-gateway http://….onion`: where content-free wake-ups go.
    pub push_gateway: Option<String>,
    /// `--allow-loopback-home`: as a client, accept a home node reached on a
    /// loopback LAN address. Tests only.
    pub loopback_homes: bool,
    /// `--web-listen ADDR` with `--web-origin https://HOST`: the admin
    /// gateway for a browser on the open web, behind a proxy that ends TLS.
    pub web: Option<(SocketAddr, WebOrigin)>,
    /// `--external-tor /data/tor-c`: use a C `tor` sidecar process instead
    /// of embedded Arti.  The value is the C `tor` DataDirectory, where the
    /// `control_auth_cookie` lives.
    pub external_tor: Option<PathBuf>,
}

impl RemoteConfig {
    /// Split remote flags from `args`; the rest go to `ServeOptions::parse`.
    pub fn extract(args: &[String]) -> Result<(Self, Vec<String>), String> {
        let mut config = Self::default();
        let mut rest = Vec::new();
        let (mut web_listen, mut web_origin) = (None, None);
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            let mut value =
                |name: &str| iter.next().cloned().ok_or(format!("{name} needs a value"));
            match arg.as_str() {
                "--remote" => config.onion = true,
                "--allow-loopback-home" => config.loopback_homes = true,
                "--lan" => config.lan = Some(SocketAddr::from(([0, 0, 0, 0], LAN_PORT))),
                "--lan-listen" => {
                    let text = value("--lan-listen")?;
                    config.lan = Some(text.parse().map_err(|_| {
                        format!("--lan-listen must look like 0.0.0.0:{LAN_PORT}, not {text:?}")
                    })?);
                }
                "--remote-listen" => {
                    let text = value("--remote-listen")?;
                    let addr: SocketAddr = text.parse().map_err(|_| {
                        format!("--remote-listen must look like 127.0.0.1:8791, not {text:?}")
                    })?;
                    if !addr.ip().is_loopback() {
                        return Err("--remote-listen must be a loopback address. The gateway speaks plain HTTP; devices reach it over Tor or the encrypted LAN channel (--lan).".into());
                    }
                    config.listen = Some(addr);
                }
                "--web-dir" => config.web_dir = Some(PathBuf::from(value("--web-dir")?)),
                "--web-listen" => {
                    let text = value("--web-listen")?;
                    web_listen = Some(text.parse::<SocketAddr>().map_err(|_| {
                        format!("--web-listen must look like 0.0.0.0:8080, not {text:?}")
                    })?);
                }
                "--web-origin" => web_origin = Some(WebOrigin::parse(&value("--web-origin")?)?),
                "--push-gateway" => {
                    let url = value("--push-gateway")?;
                    push::gateway_target(&url)?;
                    config.push_gateway = Some(url);
                }
                "--external-tor" => {
                    config.external_tor = Some(PathBuf::from(value("--external-tor")?));
                }
                _ => rest.push(arg.clone()),
            }
        }
        config.web = match (web_listen, web_origin) {
            (Some(listen), Some(origin)) => Some((listen, origin)),
            (None, None) => None,
            _ => return Err("--web-listen and --web-origin go together: the address to listen on, and the https address browsers use.".into()),
        };
        Ok((config, rest))
    }

    fn serves(&self) -> bool {
        self.onion || self.listen.is_some() || self.lan.is_some() || self.web.is_some()
    }
}

pub(crate) struct Remote {
    devices: Mutex<devices::Devices>,
    pairing: Mutex<pairing::Pairing>,
    pub(crate) replay: auth::ReplayGuard,
    pub(crate) batches: batch::Batches,
    pub(crate) push: push::PushState,
    pub(crate) passkey_challenges: passkeys::Challenges,
    config: OnceLock<RemoteConfig>,
    gateway: OnceLock<SocketAddr>,
    pairing_gateway: OnceLock<SocketAddr>,
    pub(crate) services: services::Services,
    tor: OnceLock<Result<Arc<tor::Tor>, String>>,
    ext_tor: OnceLock<Result<Arc<external_tor::ExternalTor>, String>>,
    tor_health: Mutex<tor_health::Tracker>,
    lan: lan::LanState,
    home: home::HomeState,
}

impl Remote {
    pub(crate) fn open(dir: &Path, vault: Vault) -> Result<Self, Error> {
        Ok(Self {
            devices: Mutex::new(devices::Devices::open(dir, vault.clone())?),
            pairing: Mutex::new(pairing::Pairing::default()),
            replay: auth::ReplayGuard::new(now_secs()),
            batches: batch::Batches::default(),
            push: push::PushState::default(),
            passkey_challenges: passkeys::Challenges::default(),
            config: OnceLock::new(),
            gateway: OnceLock::new(),
            pairing_gateway: OnceLock::new(),
            services: services::Services::default(),
            tor: OnceLock::new(),
            ext_tor: OnceLock::new(),
            tor_health: Mutex::new(tor_health::Tracker::new()),
            lan: lan::LanState::default(),
            home: home::HomeState::open(dir, vault)?,
        })
    }

    fn config(&self) -> RemoteConfig {
        self.config.get().cloned().unwrap_or_default()
    }

    pub(crate) fn devices(&self) -> MutexGuard<'_, devices::Devices> {
        self.devices.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn pairing(&self) -> MutexGuard<'_, pairing::Pairing> {
        self.pairing.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn node_id(&self) -> String {
        self.devices().node_id.clone()
    }

    pub(crate) fn web_dir(&self) -> Option<&Path> {
        self.config
            .get()
            .and_then(|config| config.web_dir.as_deref())
    }

    pub(crate) fn web_origin(&self) -> Option<&WebOrigin> {
        self.config
            .get()
            .and_then(|config| config.web.as_ref())
            .map(|(_, origin)| origin)
    }

    pub(crate) fn enabled(&self) -> bool {
        self.gateway.get().is_some()
    }

    /// `--remote`: this process starts the Tor client that can publish onions.
    pub(crate) fn onion_configured(&self) -> bool {
        self.config().onion
    }

    /// Publish one reply onion on the Tor client `--remote` already started.
    /// Returns `http://….onion`.
    pub(crate) fn publish_reply_onion(
        &self,
        _data_dir: &Path,
        seed: &[u8; 32],
    ) -> Result<String, String> {
        if let Some(ext) = self.running_ext_tor() {
            return self.services.open_reply_external(&ext, seed);
        }
        let tor = self
            .running_tor()
            .ok_or_else(|| "Tor is not running".to_string())?;
        self.services.open_reply(&tor, seed)
    }

    /// Publish the Lightning onion on the existing Tor client. Virtual port
    /// [`tor::LIGHTNING_PORT`] forwards to `local`. Returns `host.onion:port`.
    pub(crate) fn open_ln_onion(
        &self,
        data_dir: &Path,
        local: SocketAddr,
    ) -> Result<String, String> {
        if local.port() == 0 || !openbazaar_lightning::config::host_is_local(&local.to_string()) {
            return Err(format!(
                "Lightning will not bind {local}: that is a public clearnet address"
            ));
        }
        if let Some(ext) = self.running_ext_tor() {
            let onion = self.services.open_lightning_external(&ext, local)?;
            return Ok(format!("{onion}:{}", tor::LIGHTNING_PORT));
        }
        // `enable_lightning` runs before `remote::run()`, so ext_tor may
        // not be initialized yet.  Eagerly connect when the flag is set.
        if self.uses_external_tor() {
            let ext = self.ext_tor(data_dir)?;
            let onion = self.services.open_lightning_external(&ext, local)?;
            return Ok(format!("{onion}:{}", tor::LIGHTNING_PORT));
        }
        let tor = self.tor(data_dir)?;
        let onion = self.services.open_lightning(&tor, local)?;
        Ok(format!("{onion}:{}", tor::LIGHTNING_PORT))
    }

    fn tor(&self, data_dir: &Path) -> Result<Arc<tor::Tor>, String> {
        self.tor
            .get_or_init(|| tor::Tor::start_with_retry(data_dir).map(Arc::new))
            .as_ref()
            .map(Arc::clone)
            .map_err(Clone::clone)
    }

    fn running_tor(&self) -> Option<Arc<tor::Tor>> {
        self.tor
            .get()
            .and_then(|tor| tor.as_ref().ok().map(Arc::clone))
    }

    /// Connect to the external C `tor` sidecar.
    fn ext_tor(&self, data_dir: &Path) -> Result<Arc<external_tor::ExternalTor>, String> {
        let config = self.config();
        let Some(tor_data) = config.external_tor.as_deref() else {
            return Err("--external-tor is not set".into());
        };
        let tor_data = tor_data.to_path_buf();
        self.ext_tor
            .get_or_init(|| {
                let control: SocketAddr = external_tor::DEFAULT_CONTROL.parse().unwrap();
                let socks: SocketAddr = external_tor::DEFAULT_SOCKS.parse().unwrap();
                external_tor::ExternalTor::connect(control, socks, &tor_data, data_dir)
                    .map(Arc::new)
            })
            .as_ref()
            .map(Arc::clone)
            .map_err(Clone::clone)
    }

    fn running_ext_tor(&self) -> Option<Arc<external_tor::ExternalTor>> {
        self.ext_tor
            .get()
            .and_then(|r| r.as_ref().ok().map(Arc::clone))
    }

    /// Whether this node uses the C `tor` sidecar.
    pub(crate) fn uses_external_tor(&self) -> bool {
        self.config().external_tor.is_some()
    }

    /// Look at Tor, and say so on the console when its health has changed.
    fn check_tor(&self) {
        // This clock stops while the machine sleeps; the time of day does not.
        static START: OnceLock<Instant> = OnceLock::new();
        let awake = START.get_or_init(Instant::now).elapsed().as_secs();
        let now = now_secs();
        let onions = self.services.long_lived();
        let store_answered = self.services.store_answered();

        let reading = if let Some(ext) = self.running_ext_tor() {
            ext.reading(onions, store_answered)
        } else if let Some(tor) = self.running_tor() {
            tor.reading(onions, store_answered)
        } else {
            return;
        };

        let tally = tor_counts::COUNTS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .tally(now);
        let line = self
            .tor_health
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .observe(now, awake, &reading, &tally);
        if let Some(line) = line {
            tor_log::print(line);
        }
    }

    /// `tor` in `GET /remote`: see [`tor_health`]. `None` on a node without Tor.
    pub(crate) fn tor_health(&self) -> Option<serde_json::Value> {
        self.tor_health
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .summary()
    }

    /// Act as if the gateway were listening on `addr`, without a socket.
    #[cfg(test)]
    pub(crate) fn pretend_gateway(&self, addr: SocketAddr) {
        let _ = self.gateway.set(addr);
    }

    /// A new pairing code (and its pairing onion, when Tor is up), or `None`
    /// while remote access is off.
    pub(crate) fn issue_code(&self, by: Option<String>) -> Option<pairing::Code> {
        if !self.enabled() {
            return None;
        }
        let maker = by.clone().unwrap_or_else(|| "the node itself".into());
        let mut code = self.pairing().issue(by, Instant::now());
        if let Some(target) = self.pairing_gateway.get() {
            if let Some(ext) = self.running_ext_tor() {
                if self.services.open_pairing_external(&ext, &code, *target) {
                    // External pairing onions are "reached" immediately.
                    let reached = Arc::new(AtomicBool::new(true));
                    code = self
                        .pairing()
                        .watch_onion(&code.id, reached)
                        .unwrap_or(code);
                }
            } else if let Some(tor) = self.running_tor() {
                if let Some(reached) = self.services.open_pairing(&tor, &code, *target) {
                    code = self
                        .pairing()
                        .watch_onion(&code.id, reached)
                        .unwrap_or(code);
                }
            }
        }
        let onion = match code.onion(Instant::now()) {
            Some(_) => "its onion is starting",
            None => "it has no onion (Tor is off, or the onion could not start)",
        };
        pair_log::line(format!(
            "{} made by {maker}; {onion}",
            pair_log::label(&code)
        ));
        Some(code)
    }

    pub(crate) fn link_for(&self, code: &pairing::Code) -> String {
        let node_public = self.devices().node_public;
        pairing::link(
            &code.secret,
            &node_public,
            self.services.onion().as_deref(),
            &self.lan.addresses(),
        )
    }

    /// Tell the admin onion which discovery keys may find it.
    pub(crate) fn refresh_discovery(&self) {
        let clients = self.devices().discovery_clients();
        if let (Some(ext), Some(target)) = (self.running_ext_tor(), self.gateway.get()) {
            self.services.set_clients_external(&ext, &clients, *target);
        } else {
            self.services.set_clients(&clients);
        }
    }

    /// Remove `id` and the devices it paired, everywhere they are known.
    pub(crate) fn revoke(&self, id: &str) -> Result<Vec<String>, Error> {
        let removed = self.devices().revoke(id)?;
        if !removed.is_empty() {
            self.pairing().drop_from(&removed);
            for gone in &removed {
                self.replay.forget(gone);
                self.batches.forget(gone);
            }
            self.refresh_discovery();
        }
        Ok(removed)
    }
}

impl Node {
    /// Turn on remote access for the next [`Node::serve`]. Call once.
    pub fn set_remote(&self, config: RemoteConfig) -> Result<(), Error> {
        self.remote
            .config
            .set(config)
            .map_err(|_| Error::Detail("remote access is already configured".into()))
    }
}

/// Run the gateways, onion services, LAN channel, and upkeep until `stop`.
/// Returns at once when remote access is off.
pub(crate) fn run(node: &Node, main_port: u16, stop: &AtomicBool) {
    let remote = &node.remote;
    let config = remote.config();
    if !config.serves() {
        return;
    }
    let Some((admin, pairing)) = bind_gateways(config.listen) else {
        return;
    };
    let (Ok(admin_addr), Ok(pairing_addr)) = (admin.local_addr(), pairing.local_addr()) else {
        return;
    };
    let _ = remote.gateway.set(admin_addr);
    let _ = remote.pairing_gateway.set(pairing_addr);
    let sale_listener = if config.onion && config.external_tor.is_some() {
        // ── external C `tor` sidecar path ──
        match remote.ext_tor(&node.data_dir) {
            Ok(ext) => {
                node.peers.attach_external(Arc::clone(&ext));
                let generation = remote.devices().generation;
                let moving = remote.devices().moving;
                remote.services.open_admin_external(
                    &ext,
                    generation,
                    moving.map(|m| m.from),
                    admin_addr,
                );
                remote.refresh_discovery();
                match remote.services.onion() {
                    Some(onion) => eprintln!(
                        "ob-node: remote access at http://{onion}/ (C tor, paired devices only)"
                    ),
                    None => {
                        eprintln!("ob-node: remote access: the onion service has no address yet")
                    }
                }
                match crate::sale_gate::bind() {
                    Ok(listener) => match listener.local_addr() {
                        Ok(addr) => {
                            remote.services.open_sale_external(&ext, addr);
                            match remote.services.sale_onion() {
                                Some(onion) => eprintln!(
                                    "ob-node: store at http://{onion}/ (C tor; catalog, order mail, reviews, and escrow mail)"
                                ),
                                None => eprintln!("ob-node: store onion has no address yet"),
                            }
                            if remote.services.has_sale() {
                                node.republish_reply_onions();
                                if node.onion_requested() {
                                    match remote.services.open_orders_external(&ext, addr) {
                                        Some(onion) => {
                                            if let Ok(parsed) = tormail::OnionAddress::parse(&onion)
                                            {
                                                let _ = node.publish_onion(&parsed);
                                            }
                                            eprintln!(
                                                "ob-node: introduction at http://{onion}/ (C tor; directory, discovery, and the public store)"
                                            );
                                        }
                                        None => eprintln!(
                                            "ob-node: introduction onion was not published"
                                        ),
                                    }
                                }
                                Some(listener)
                            } else {
                                None
                            }
                        }
                        Err(err) => {
                            eprintln!("ob-node: store onion: {err}");
                            None
                        }
                    },
                    Err(err) => {
                        eprintln!("ob-node: store onion could not listen: {err}");
                        None
                    }
                }
            }
            Err(err) => {
                eprintln!("ob-node: external tor: {err}");
                None
            }
        }
    } else if config.onion {
        // ── embedded Arti path (unchanged) ──
        match remote.tor(&node.data_dir) {
            Ok(tor) => {
                node.peers.attach(Arc::clone(&tor));
                let generation = remote.devices().generation;
                let moving = remote.devices().moving;
                remote.services.open_admin(
                    &tor,
                    generation,
                    moving.map(|moving| moving.from),
                    admin_addr,
                );
                remote.refresh_discovery();
                match remote.services.onion() {
                    Some(onion) => eprintln!(
                        "ob-node: remote access at http://{onion}/ (Tor only, paired devices only)"
                    ),
                    None => {
                        eprintln!("ob-node: remote access: the onion service has no address yet")
                    }
                }
                match crate::sale_gate::bind() {
                    Ok(listener) => match listener.local_addr() {
                        Ok(addr) => {
                            remote.services.open_sale(&tor, addr);
                            match remote.services.sale_onion() {
                                Some(onion) => eprintln!(
                                    "ob-node: store at http://{onion}/ (Tor only; catalog, order mail, reviews, and escrow mail)"
                                ),
                                None => eprintln!("ob-node: store onion has no address yet"),
                            }
                            if remote.services.has_sale() {
                                node.republish_reply_onions();
                                Some(listener)
                            } else {
                                None
                            }
                        }
                        Err(err) => {
                            eprintln!("ob-node: store onion: {err}");
                            None
                        }
                    },
                    Err(err) => {
                        eprintln!("ob-node: store onion could not listen: {err}");
                        None
                    }
                }
            }
            Err(err) => {
                eprintln!("ob-node: remote access over Tor is off: {err}");
                None
            }
        }
    } else {
        eprintln!("ob-node: remote gateway on http://{admin_addr}/ (loopback only, no onion)");
        None
    };
    std::thread::scope(|scope| {
        if let Some(listener) = sale_listener {
            let shop = node.remote.web_dir().map(std::path::Path::to_path_buf);
            scope.spawn(move || {
                crate::sale_gate::serve(listener, main_port, shop, Some(node), stop)
            });
        }
        if let Some(addr) = config.lan {
            scope.spawn(move || lan::serve(node, addr, main_port, stop));
        }
        if let Some((addr, origin)) = &config.web {
            match TcpListener::bind(addr) {
                Ok(listener) => {
                    eprintln!(
                        "ob-node: web sign-in at {}/ (passkeys and access keys)",
                        origin.as_str()
                    );
                    if passkeys::claimable(node) {
                        eprintln!("ob-node: nobody owns this node yet: the first browser to open that address creates its passkey and owns it");
                    }
                    scope.spawn(move || {
                        gateway::serve(node, listener, gateway::Entry::Web, main_port, stop)
                    });
                }
                Err(err) => eprintln!("ob-node: the web gateway could not listen on {addr}: {err}"),
            }
        }
        scope
            .spawn(move || gateway::serve(node, pairing, gateway::Entry::Pairing, main_port, stop));
        scope.spawn(move || upkeep(node, main_port, stop));
        if remote.devices().list().is_empty() {
            std::thread::sleep(Duration::from_millis(300));
            if let Some(notice) =
                pair_cli::first_run_notice(remote, std::io::stderr().is_terminal())
            {
                eprintln!("{notice}");
            }
        }
        gateway::serve(node, admin, gateway::Entry::Admin, main_port, stop);
    });
}

fn bind_gateways(listen: Option<SocketAddr>) -> Option<(TcpListener, TcpListener)> {
    let any = SocketAddr::from(([127, 0, 0, 1], 0));
    let bind = |addr: SocketAddr| {
        TcpListener::bind(addr)
            .map_err(|err| eprintln!("ob-node: remote gateway could not listen on {addr}: {err}"))
            .ok()
    };
    Some((bind(listen.unwrap_or(any))?, bind(any)?))
}

/// Retire pairing onions, finish address moves, send push wake-ups, and
/// look at Tor's health.
fn upkeep(node: &Node, main_port: u16, stop: &AtomicBool) {
    let mut last = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(250));
        if last.elapsed() < Duration::from_secs(5) {
            continue;
        }
        last = Instant::now();
        let live = node.remote.pairing().live(Instant::now());
        node.remote
            .services
            .close_pairing_except(&live, &node.data_dir);
        services::finish_move(node);
        push::check(node, main_port);
        node.remote.check_tor();
    }
}

/// Requests from the gateway and the loopback server enter the router one
/// at a time.
pub(crate) fn dispatch_lock() -> MutexGuard<'static, ()> {
    static DISPATCH: Mutex<()> = Mutex::new(());
    DISPATCH.lock().unwrap_or_else(|err| err.into_inner())
}

/// The request target with its query string, which `http_parse` leaves out
/// of `path` but signatures cover.
pub(crate) fn request_target(head: &str) -> Option<&str> {
    head.lines().next()?.split(' ').nth(1)
}

pub(crate) fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
