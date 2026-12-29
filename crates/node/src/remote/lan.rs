//! The LAN fast path: an encrypted channel on port 8790, an mDNS
//! announcement, and the first-run setup page.
//!
//! `POST /lan` carries one request sealed to the node key and gets the answer
//! sealed back ([`super::protocol::lan_open_request`]); inside, the request is
//! signed exactly as over Tor, so the LAN adds speed and nothing else. Every
//! answer, including an error, uses a new response nonce. The counter half of
//! that nonce is stored in the data directory, so a restart cannot seal the
//! next answer with a nonce this node already used. The only plaintext is
//! `GET /`: the setup page while no device is paired (or for 10 minutes after
//! `ob-node pair --lan-page`), and a paired status page once a device is
//! paired. The setup page shows a pairing code and, on first run only, lets
//! whoever sees it approve a request. That is the LAN setup risk
//! `docs/home-node.md` describes.

use std::io::{ErrorKind, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use bitcoin::hashes::{sha256, Hash};
use data_encoding::BASE64;

use super::gateway::{self, Entry};
use super::pair_cli::qr_svg;
use super::pairing::{Code, State};
use super::protocol::{lan_open_request, lan_seal_response_with_nonce, words};
use super::{pair_http, LAN_PORT};
use crate::http::http_response_cors;
use crate::http_parse::{self, header};
use crate::vault_key::{encode_hex, random_bytes};
use crate::Node;

const PAGE_WINDOW: Duration = Duration::from_secs(10 * 60);
const MDNS_SERVICE: &str = "_openbazaar._tcp.local.";
const MDNS_HOST: &str = "openbazaar.local.";
const MAX_LAN_BODY: usize = 80 * 1024;

#[derive(Default)]
pub(crate) struct LanState {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    addresses: Vec<String>,
    page_until: Option<Instant>,
    page_code: Option<Code>,
    /// Shown after Approve or Reject, including once the pairing form has closed.
    decision: Option<String>,
    /// Highest response-nonce counter issued by this process.
    counter: u64,
    /// Anti-CSRF nonce embedded in the setup page and required in the decide form.
    csrf_nonce: Option<String>,
}

impl LanState {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// `host:port` of each private LAN address the channel listens on.
    pub(crate) fn addresses(&self) -> Vec<String> {
        self.inner().addresses.clone()
    }

    pub(crate) fn show_page_for_a_while(&self) {
        self.inner().page_until = Some(Instant::now() + PAGE_WINDOW);
    }

    /// 16 random bytes plus an 8-byte counter that survives a restart.
    /// The counter is never zero, and the nonce is never all zeros.
    pub(crate) fn next_response_nonce(&self, dir: &std::path::Path) -> [u8; 24] {
        let counter = self.allocate_counter(dir);
        let mut nonce = random_bytes::<24>();
        nonce[16..].copy_from_slice(&counter.to_le_bytes());
        if nonce == [0; 24] {
            nonce[0] = 1;
        }
        nonce
    }

    fn allocate_counter(&self, dir: &std::path::Path) -> u64 {
        let mut inner = self.inner();
        let path = dir.join("lan-response-counter");
        // Atomic update: write the new counter to a temp file, then rename.
        // The in-process mutex serializes within one ob-node; the random
        // nonce prefix still makes a collision between two processes
        // negligible, but atomic rename prevents a half-written file (#255).
        let disk = std::fs::read(&path)
            .ok()
            .filter(|bytes| bytes.len() == 8)
            .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
            .map(u64::from_le_bytes)
            .unwrap_or(0);
        let next = inner.counter.max(disk).saturating_add(1).max(1);
        inner.counter = next;
        let tmp = path.with_extension("tmp");
        match std::fs::write(&tmp, next.to_le_bytes())
            .and_then(|()| std::fs::rename(&tmp, &path))
        {
            Ok(()) => {}
            Err(err) => eprintln!("ob-node: the LAN response nonce counter could not be saved ({err}); this process still will not reuse one"),
        }
        next
    }
}

fn first_run(node: &Node) -> bool {
    node.remote.devices().list().is_empty()
}

fn page_open(node: &Node) -> bool {
    first_run(node)
        || node
            .remote
            .lan
            .inner()
            .page_until
            .is_some_and(|until| until > Instant::now())
}

/// Private IPv4 and unique-local IPv6 addresses of this machine.
fn lan_ips() -> Vec<IpAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|iface| !iface.is_loopback())
        .map(|iface| iface.ip())
        .filter(|ip| match ip {
            IpAddr::V4(v4) => v4.is_private(),
            IpAddr::V6(v6) => (v6.segments()[0] & 0xfe00) == 0xfc00,
        })
        .collect()
}

pub(crate) fn serve(node: &Node, addr: SocketAddr, main_port: u16, stop: &AtomicBool) {
    let listener = match TcpListener::bind(addr)
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
    {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("ob-node: LAN channel could not listen on {addr}: {err}");
            return;
        }
    };
    let port = listener.local_addr().map_or(LAN_PORT, |addr| addr.port());
    let ips: Vec<IpAddr> = if addr.ip().is_unspecified() {
        lan_ips()
    } else {
        vec![addr.ip()]
    };
    node.remote.lan.inner().addresses = ips
        .iter()
        .map(|ip| SocketAddr::new(*ip, port).to_string())
        .collect();
    let _mdns = if addr.ip().is_loopback() {
        None
    } else {
        announce(&ips, port)
    };
    eprintln!("ob-node: LAN channel on port {port} (encrypted to the node key); setup page at http://openbazaar.local:{port}/ while no device is paired, status page once paired");
    std::thread::scope(|scope| {
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    scope.spawn(move || connection(node, stream, main_port));
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(err) => {
                    eprintln!("ob-node: LAN channel: {err}");
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    });
}

/// Announce `_openbazaar._tcp` under a random instance name with no
/// identifying data: an app tries the LAN channel and only its own node can
/// answer it. The daemon stops when the returned value is dropped.
fn announce(ips: &[IpAddr], port: u16) -> Option<mdns_sd::ServiceDaemon> {
    let off = |err: mdns_sd::Error| eprintln!("ob-node: mDNS is off: {err}");
    let daemon = mdns_sd::ServiceDaemon::new().map_err(off).ok()?;
    let instance = format!("openbazaar-{}", encode_hex(&random_bytes::<4>()));
    let info = mdns_sd::ServiceInfo::new(
        MDNS_SERVICE,
        &instance,
        MDNS_HOST,
        ips,
        port,
        &[("v", "2")][..],
    )
    .map_err(off)
    .ok()?;
    daemon.register(info).map_err(off).ok()?;
    Some(daemon)
}

fn connection(node: &Node, mut stream: TcpStream, main_port: u16) {
    if stream.set_nonblocking(false).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let Ok(raw) = http_parse::read_up_to(&mut stream, MAX_LAN_BODY) else {
        return;
    };
    let _ = stream.write_all(&respond(node, &raw, main_port));
}

pub(crate) fn respond(node: &Node, raw: &[u8], main_port: u16) -> Vec<u8> {
    let Ok(request) = http_parse::parse_up_to(raw, MAX_LAN_BODY) else {
        return bare("400 Bad Request");
    };
    match (request.method, request.path) {
        ("POST", "/lan") => {
            let secret = node.remote.devices().node_secret();
            let Some((inner, response_key)) = lan_open_request(&secret, request.body) else {
                return bare("400 Bad Request");
            };
            let answer = gateway::answer(node, &inner, Entry::Lan, main_port);
            let nonce = node.remote.lan.next_response_nonce(&node.data_dir);
            http_response_cors(
                "200 OK",
                "application/octet-stream",
                &lan_seal_response_with_nonce(&response_key, &answer, &nonce),
                None,
            )
        }
        ("GET", "/") if page_open(node) => page(node),
        ("GET", "/") if !first_run(node) => paired_status(node),
        ("GET", "/setup/decide") => see_other(
            decision(node)
                .as_deref()
                .unwrap_or("Return to the setup page."),
        ),
        ("POST", "/setup/decide") if first_run(node) => {
            if !decide_origin_ok(request.head) {
                return bare("403 Forbidden");
            }
            let form = String::from_utf8_lossy(request.body);
            let field = |name: &str| {
                form.split('&')
                    .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                    .unwrap_or_default()
                    .to_string()
            };
            let csrf = field("csrf");
            {
                let inner = node.remote.lan.inner();
                let valid = inner.csrf_nonce.as_deref() == Some(csrf.as_str());
                if csrf.is_empty() || !valid {
                    return bare("403 Forbidden");
                }
            }
            let id = field("id");
            let name = {
                let mut pairing = node.remote.pairing();
                pairing
                    .get(&id, Instant::now())
                    .map(|pending| pending.fields.name.clone())
                    .unwrap_or_else(|| "This device".into())
            };
            let message = match pair_http::decide(node, &id, field("approve") == "1") {
                Ok(Some(_)) => format!("{name} was approved."),
                Ok(None) => format!("{name} was rejected."),
                Err(message) => {
                    eprintln!("ob-node: setup page: {message}");
                    message
                }
            };
            node.remote.lan.inner().decision = Some(message.clone());
            see_other(&message)
        }
        _ => bare("404 Not Found"),
    }
}

/// Same-origin Approve posts. The setup page sends `Referrer-Policy:
/// no-referrer`, so a browser form POST uses `Origin: null`; that is allowed
/// only with `Sec-Fetch-Site: same-origin`. An HTTPS front sends
/// `Origin: https://<Host>`. A missing Origin stays allowed for non-browser
/// clients. Cross-site origins are refused. The CSRF nonce is checked after.
fn decide_origin_ok(head: &str) -> bool {
    let Some(origin) = header(head, "origin") else {
        return true;
    };
    let host = header(head, "host").unwrap_or_default();
    origin == format!("http://{host}")
        || origin == format!("https://{host}")
        || (origin == "null" && header(head, "sec-fetch-site") == Some("same-origin"))
}

fn decision(node: &Node) -> Option<String> {
    node.remote.lan.inner().decision.clone()
}

fn page_code(node: &Node) -> Option<Code> {
    let live = node.remote.pairing().live(Instant::now());
    let mut inner = node.remote.lan.inner();
    if let Some(code) = inner
        .page_code
        .as_ref()
        .and_then(|code| live.iter().find(|live| live.id == code.id && !live.taken))
    {
        return Some(code.clone());
    }
    drop(inner);
    let code = node.remote.issue_code(None)?;
    inner = node.remote.lan.inner();
    inner.page_code = Some(code.clone());
    Some(code)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn page(node: &Node) -> Vec<u8> {
    let Some(code) = page_code(node) else {
        return bare("409 Conflict");
    };
    // Generate a fresh CSRF nonce for the approve/reject forms.
    let csrf_nonce = encode_hex(&random_bytes::<16>());
    node.remote.lan.inner().csrf_nonce = Some(csrf_nonce.clone());
    let link = node.remote.link_for(&code);
    let code_words = words(&code.secret).join(" ");
    let noted = decision(node)
        .map(|message| format!("<p class=result>{}</p>", escape(&message)))
        .unwrap_or_default();
    let pending: String = if first_run(node) {
        node.remote
            .pairing()
            .pending(Instant::now())
            .into_iter()
            .filter(|(request, _)| request.state == State::Pending)
            .map(|(request, _)| {
                let (sas, names) = pair_http::sas(node, &request);
                format!(
                    "<form method=post action=/setup/decide class=req>\
                     <p class=who><b>{name}</b> ({platform}) wants to pair.</p>\
                     <p class=sas title=\"{title}\">{pictures}</p>\
                     <p class=match>Approve only if your device shows the same four pictures.</p>\
                     <input type=hidden name=id value={id}>\
                     <input type=hidden name=csrf value={csrf}>\
                     <div class=actions>\
                     <button type=submit name=approve value=1 class=approve>Approve</button>\
                     <button type=submit name=approve value=0 class=reject>Reject</button>\
                     </div></form>",
                    name = escape(&request.fields.name),
                    platform = escape(&request.fields.platform),
                    title = escape(&names.join(", ")),
                    pictures = sas.join(" "),
                    id = escape(&request.id),
                    csrf = escape(&csrf_nonce),
                )
            })
            .collect()
    } else {
        "<p class=note>Approve new devices in the app on a device you already paired.</p>".into()
    };
    let html = format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width, initial-scale=1\">\
         <meta http-equiv=refresh content=5>\
         <title>Set up your OpenBazaar home node</title><style>{style}</style></head><body>\
         <header><div class=wrap>\
         <p class=brand>OpenBazaar</p>\
         <h1>Pair a phone or computer</h1>\
         <p class=lead>In the OpenBazaar app choose <b>Connect to my home node</b> and scan this code, or type the eight words.</p>\
         </div></header><main>\
         {noted}\
         <section class=code><div class=qr>{qr}</div><div class=copy>\
         <p class=words>{words}</p>\
         <p class=hint>One use. It expires in {mins} minutes. This page is only on your home network.</p>\
         </div></section>{pending}</main></body></html>",
        style = STYLE,
        noted = noted,
        qr = qr_svg(&link),
        words = escape(&code_words),
        mins = code.expires_in(Instant::now()).as_secs().div_ceil(60),
    );
    html_response("200 OK", &html, None)
}

/// Once a device is paired, Umbrel/Start9 and similar hosts still open port
/// 8790 from the app icon. Show that the node is running — never a pairing
/// code, token, or passphrase.
fn paired_status(node: &Node) -> Vec<u8> {
    let noted = decision(node)
        .map(|message| format!("<p class=result>{}</p>", escape(&message)))
        .unwrap_or_default();
    let html = format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width, initial-scale=1\">\
         <title>OpenBazaar home node</title><style>{style}</style></head><body>\
         <header><div class=wrap>\
         <p class=brand>OpenBazaar</p>\
         <h1>Your home node is running</h1>\
         <p class=lead>This node is paired and ready. Open the OpenBazaar app on your phone or computer to connect.</p>\
         </div></header><main>\
         {noted}\
         <p class=note>In the OpenBazaar desktop or mobile app, open your home node connection. \
This page is only on your home network and does not show pairing codes once a device is paired.</p>\
         </main></body></html>",
        style = STYLE,
        noted = noted,
    );
    html_response("200 OK", &html, None)
}

fn see_other(message: &str) -> Vec<u8> {
    let body = result_body(message, true);
    html_response("303 See Other", &body, Some("Location: /\r\n"))
}

fn result_body(message: &str, refresh_home: bool) -> String {
    let refresh = if refresh_home {
        "<meta http-equiv=refresh content=\"0;url=/\">"
    } else {
        ""
    };
    format!(
        "<!doctype html><html lang=en><head><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width, initial-scale=1\">{refresh}\
         <title>Set up your OpenBazaar home node</title><style>{style}</style></head>\
         <body><header><div class=wrap><p class=brand>OpenBazaar</p>\
         <h1>Pair a phone or computer</h1></div></header><main>\
         <p class=result>{message}</p>\
         <p class=note><a href=\"/\">Back to the setup page</a></p></main></body></html>",
        style = STYLE,
        message = escape(message),
    )
}

/// One CSP for every LAN HTML page: no scripts, styles only by hash of the
/// inlined sheet (no `'unsafe-inline'`), QR SVG may use data URLs, forms post
/// back to this origin. Built here so we never stack a second CSP on top of
/// the API default from [`http_response_cors`].
fn page_csp() -> &'static str {
    static CSP: OnceLock<String> = OnceLock::new();
    CSP.get_or_init(|| {
        let hash = BASE64.encode(&sha256::Hash::hash(STYLE.as_bytes()).to_byte_array());
        format!(
            "default-src 'none'; style-src 'sha256-{hash}'; img-src data:; form-action 'self'; frame-ancestors 'none'"
        )
    })
}

fn html_response(status: &str, body: &str, extra: Option<&str>) -> Vec<u8> {
    let extra = extra.unwrap_or("");
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Connection: close\r\nCache-Control: no-store\r\nPragma: no-cache\r\n\
         X-Content-Type-Options: nosniff\r\nContent-Security-Policy: {}\r\n\
         X-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\n{extra}\r\n{body}",
        body.len(),
        page_csp(),
    );
    header.into_bytes()
}

fn bare(status: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()
}

/// Shop colors and Instrument Sans, inlined so this page does not load the web app.
const STYLE: &str = r#"
* { box-sizing: border-box; }
html, body { margin: 0; }
body {
  background: #f8fafc;
  color: #173b58;
  font: 16px/1.5 "Instrument Sans", Arial, sans-serif;
  -webkit-font-smoothing: antialiased;
}
header {
  background: #14263b;
  color: #fff;
  padding: 32px 0 72px;
}
.wrap, main {
  box-sizing: border-box;
  width: min(640px, 100%);
  margin: 0 auto;
  padding-left: 24px;
  padding-right: 24px;
}
main { margin-top: -48px; padding-bottom: 48px; }
.brand { margin: 0 0 16px; font-size: 22px; font-weight: 600; letter-spacing: -0.3px; }
h1 { margin: 0 0 8px; font-size: 32px; font-weight: 600; letter-spacing: -0.6px; line-height: 1.2; }
.lead { margin: 0; max-width: 36rem; color: #c9d9ea; }
.code, .req, .note {
  background: #fff;
  border: 1px solid #dce4ed;
  border-radius: 12px;
  box-shadow: 0 12px 32px rgba(9, 22, 38, 0.12);
}
.code { padding: 24px; }
.qr { width: min(240px, 100%); margin: 0 auto 16px; background: #fff; }
.qr svg { display: block; width: 100%; height: auto; }
.words {
  margin: 0;
  color: #14263b;
  font: 600 18px/1.6 ui-monospace, "SF Mono", Menlo, Consolas, monospace;
  overflow-wrap: anywhere;
}
.hint { margin: 12px 0 0; color: #536779; font-size: 14px; }
.req { margin-top: 20px; padding: 24px; }
.who { margin: 0; font-size: 18px; }
.who b { font-weight: 600; }
.sas { margin: 12px 0; font-size: 48px; line-height: 1.15; word-spacing: 8px; }
.match { margin: 0 0 20px; color: #536779; }
.actions { display: flex; flex-wrap: wrap; gap: 12px; }
button {
  flex: 1 1 140px;
  min-height: 48px;
  padding: 12px 20px;
  border-radius: 8px;
  font: 600 16px/1 "Instrument Sans", Arial, sans-serif;
  cursor: pointer;
  -webkit-appearance: none;
  appearance: none;
}
button.approve { border: 0; background: #1062a9; color: #fff; }
button.approve:hover { background: #025a92; }
button.reject { border: 1px solid #dce4ed; background: #fff; color: #173b58; }
button.reject:hover { background: #edf3f9; border-color: #1062a9; }
button:focus-visible { outline: 2px solid #467e97; outline-offset: 4px; }
.note { margin: 20px 0 0; padding: 20px 24px; color: #536779; }
.result { margin: 0 0 16px; padding: 16px 20px; background: #e7f2fb; border: 1px solid #1062a9; border-radius: 12px; color: #14263b; font-weight: 600; }
a { color: #1062a9; }
@media (min-width: 720px) {
  .code { display: grid; grid-template-columns: 240px 1fr; column-gap: 24px; align-items: center; }
  .qr { margin: 0; }
}
@media (max-width: 420px) {
  header { padding-top: 24px; padding-bottom: 64px; }
  .wrap, main { padding-left: 16px; padding-right: 16px; }
  main { padding-bottom: 32px; }
  h1 { font-size: 28px; }
  .code, .req { padding: 20px; }
  .sas { font-size: 40px; }
}
"#;
