//! Reusable directory / discovery Tor transport.
//!
//! Phase 1–2 created a fresh Tokio runtime and Arti client (or a fresh SOCKS
//! auth identity) on every INV / GET / submit. Phase 3 keeps one backend for
//! the process: a shared Arti client, or a configured external Tor SOCKS5
//! proxy when `--proxy` / `--tor` / `--external-tor` is set.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use arti_client::TorClient;
use tor_rtcompat::PreferredRuntime;

const DIRECTORY_TIMEOUT: Duration = Duration::from_secs(60);
const FRAME_VERSION: u8 = 1;
static NEXT_DIR_STREAM: AtomicU64 = AtomicU64::new(0);

/// How directory bytes leave this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransportKind {
    /// Shared embedded Arti client under `{data}/tor-client`.
    Arti,
    /// External or built-in SOCKS5 proxy (`--proxy`, `--tor`, `--external-tor`).
    Socks5,
}

enum Backend {
    Arti {
        _runtime: tokio::runtime::Runtime,
        client: Arc<TorClient<PreferredRuntime>>,
    },
    Socks5 {
        proxy: String,
    },
}

/// Process-wide reusable directory dialer.
pub(crate) struct DirectoryTransport {
    backend: Backend,
    /// How many Arti clients this transport opened (0 for SOCKS5, 1 for Arti).
    arti_opens: AtomicUsize,
    query_magic: &'static [u8; 4],
    submit_magic: &'static [u8; 4],
}

impl DirectoryTransport {
    /// Shared Arti client under `state_dir` (`{data}/tor-client`).
    pub(crate) fn open_arti(state_dir: &Path, mainnet: bool) -> Result<Arc<Self>, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ob-dir-transport")
            .enable_all()
            .build()
            .map_err(|err| err.to_string())?;
        // Arti's client builder requires an entered Tokio runtime context.
        let client = {
            let _enter = runtime.enter();
            tormail::open_client(state_dir).map_err(|err| err.to_string())?
        };
        Ok(Arc::new(Self {
            backend: Backend::Arti {
                _runtime: runtime,
                client,
            },
            arti_opens: AtomicUsize::new(1),
            query_magic: tormail::query_magic(mainnet),
            submit_magic: tormail::submit_magic(mainnet),
        }))
    }

    /// Outbound directory traffic through an already-running SOCKS5 proxy.
    pub(crate) fn open_socks5(
        proxy: impl Into<String>,
        mainnet: bool,
    ) -> Result<Arc<Self>, String> {
        let proxy = proxy.into();
        crate::egress::proxy_addr(&proxy)?;
        Ok(Arc::new(Self {
            backend: Backend::Socks5 { proxy },
            arti_opens: AtomicUsize::new(0),
            query_magic: tormail::query_magic(mainnet),
            submit_magic: tormail::submit_magic(mainnet),
        }))
    }

    /// Prefer SOCKS5 when a proxy is configured; otherwise the shared Arti client.
    pub(crate) fn open(
        state_dir: &Path,
        proxy: Option<&str>,
        mainnet: bool,
    ) -> Result<Arc<Self>, String> {
        match proxy {
            Some(proxy) => Self::open_socks5(proxy, mainnet),
            None => Self::open_arti(state_dir, mainnet),
        }
    }

    pub(crate) fn kind(&self) -> TransportKind {
        match self.backend {
            Backend::Arti { .. } => TransportKind::Arti,
            Backend::Socks5 { .. } => TransportKind::Socks5,
        }
    }

    pub(crate) fn arti_opens(&self) -> usize {
        self.arti_opens.load(Ordering::Relaxed)
    }

    pub(crate) fn ask(
        &self,
        onion: &str,
        kind: u8,
        id: [u8; 32],
    ) -> Result<Option<Vec<u8>>, String> {
        self.ask_with_body(onion, kind, id, &[])
    }

    pub(crate) fn ask_with_body(
        &self,
        onion: &str,
        kind: u8,
        id: [u8; 32],
        body: &[u8],
    ) -> Result<Option<Vec<u8>>, String> {
        let onion = tormail::OnionAddress::parse(onion).map_err(|err| err.to_string())?;
        match &self.backend {
            Backend::Socks5 { proxy } => {
                ask_via_socks5(proxy, &onion, kind, id, body, self.query_magic)
            }
            Backend::Arti {
                _runtime, client, ..
            } => _runtime
                .block_on(async {
                    tokio::time::timeout(
                        DIRECTORY_TIMEOUT,
                        tormail::ask_directory_with_magic(
                            client,
                            &onion,
                            kind,
                            id,
                            body,
                            self.query_magic,
                        ),
                    )
                    .await
                    .map_err(|_| tormail::Error::Transport("introduction timed out"))?
                })
                .map_err(|err| err.to_string()),
        }
    }

    pub(crate) fn submit(&self, onion: &str, kind: u8, body: &[u8]) -> Result<bool, String> {
        let onion = tormail::OnionAddress::parse(onion).map_err(|err| err.to_string())?;
        match &self.backend {
            Backend::Socks5 { proxy } => {
                submit_via_socks5(proxy, &onion, kind, body, self.submit_magic)
            }
            Backend::Arti {
                _runtime, client, ..
            } => _runtime
                .block_on(async {
                    tokio::time::timeout(
                        DIRECTORY_TIMEOUT,
                        tormail::submit_directory_with_magic(
                            client,
                            &onion,
                            kind,
                            body,
                            self.submit_magic,
                        ),
                    )
                    .await
                    .map_err(|_| tormail::Error::Transport("introduction timed out"))?
                })
                .map_err(|err| err.to_string()),
        }
    }
}

fn socks5_connect(
    proxy: &str,
    host: &str,
    port: u16,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let addr = crate::egress::proxy_addr(proxy)?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|err| err.to_string())?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| err.to_string())?;

    // Offer no-auth (0) and username/password (2) so Tor's IsolateSOCKSAuth gives a fresh circuit.
    stream
        .write_all(&[5, 2, 0, 2])
        .map_err(|err| err.to_string())?;
    let mut method = [0u8; 2];
    stream
        .read_exact(&mut method)
        .map_err(|err| err.to_string())?;
    if method[0] != 5 {
        return Err("not a SOCKS5 proxy".into());
    }
    if method[1] == 2 {
        let id = NEXT_DIR_STREAM.fetch_add(1, Ordering::Relaxed);
        let user = format!("ob-dir-{}-{id}", std::process::id());
        let pass = b"x";
        let mut auth = Vec::with_capacity(3 + user.len() + pass.len());
        auth.push(1);
        auth.push(u8::try_from(user.len()).map_err(|_| "SOCKS5 username too long".to_string())?);
        auth.extend_from_slice(user.as_bytes());
        auth.push(pass.len() as u8);
        auth.extend_from_slice(pass);
        stream.write_all(&auth).map_err(|err| err.to_string())?;
        let mut reply = [0u8; 2];
        stream
            .read_exact(&mut reply)
            .map_err(|err| err.to_string())?;
        if reply[1] != 0 {
            return Err("SOCKS5 auth rejected".into());
        }
    } else if method[1] != 0 {
        return Err(format!(
            "SOCKS5 proxy chose unsupported auth method {}",
            method[1]
        ));
    }

    let host_bytes = host.as_bytes();
    let host_len = u8::try_from(host_bytes.len()).map_err(|_| "onion host too long".to_string())?;
    let mut cmd = Vec::with_capacity(7 + host_bytes.len());
    cmd.extend_from_slice(&[5, 1, 0, 3, host_len]);
    cmd.extend_from_slice(host_bytes);
    cmd.push((port >> 8) as u8);
    cmd.push(port as u8);
    stream.write_all(&cmd).map_err(|err| err.to_string())?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).map_err(|err| err.to_string())?;
    if hdr[0] != 5 || hdr[1] != 0 {
        return Err(format!("SOCKS5 CONNECT failed with code {}", hdr[1]));
    }
    match hdr[3] {
        1 => {
            let mut skip = [0u8; 6];
            stream
                .read_exact(&mut skip)
                .map_err(|err| err.to_string())?;
        }
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).map_err(|err| err.to_string())?;
            let mut skip = vec![0u8; len[0] as usize + 2];
            stream
                .read_exact(&mut skip)
                .map_err(|err| err.to_string())?;
        }
        4 => {
            let mut skip = [0u8; 18];
            stream
                .read_exact(&mut skip)
                .map_err(|err| err.to_string())?;
        }
        other => return Err(format!("SOCKS5 unknown address type {other}")),
    }
    Ok(stream)
}

fn submit_via_socks5(
    proxy: &str,
    onion: &tormail::OnionAddress,
    kind: u8,
    body: &[u8],
    magic: &[u8; 4],
) -> Result<bool, String> {
    if body.len() > tormail::MAX_QUERY_LEN {
        return Err("directory submission too large".into());
    }
    let len =
        u32::try_from(body.len()).map_err(|_| "directory submission too large".to_string())?;
    let mut stream = socks5_connect(
        proxy,
        onion.as_str(),
        tormail::ORDER_PORT,
        DIRECTORY_TIMEOUT,
    )?;
    stream.write_all(magic).map_err(|err| err.to_string())?;
    stream
        .write_all(&[FRAME_VERSION, kind])
        .map_err(|err| err.to_string())?;
    stream
        .write_all(&len.to_le_bytes())
        .map_err(|err| err.to_string())?;
    stream.write_all(body).map_err(|err| err.to_string())?;
    stream.flush().map_err(|err| err.to_string())?;
    let mut status = [0u8; 1];
    stream
        .read_exact(&mut status)
        .map_err(|err| err.to_string())?;
    match status[0] {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err("malformed directory submission reply".into()),
    }
}

fn ask_via_socks5(
    proxy: &str,
    onion: &tormail::OnionAddress,
    kind: u8,
    id: [u8; 32],
    request_body: &[u8],
    magic: &[u8; 4],
) -> Result<Option<Vec<u8>>, String> {
    if !request_body.is_empty() && !tormail::query_kind_has_body(kind) {
        return Err("unexpected directory query body".into());
    }
    if request_body.len() > tormail::MAX_QUERY_LEN {
        return Err("directory query body too large".into());
    }
    let mut stream = socks5_connect(
        proxy,
        onion.as_str(),
        tormail::ORDER_PORT,
        DIRECTORY_TIMEOUT,
    )?;
    stream.write_all(magic).map_err(|err| err.to_string())?;
    stream
        .write_all(&[FRAME_VERSION, kind])
        .map_err(|err| err.to_string())?;
    stream.write_all(&id).map_err(|err| err.to_string())?;
    if tormail::query_kind_has_body(kind) {
        let len = u32::try_from(request_body.len())
            .map_err(|_| "directory query body too large".to_string())?;
        stream
            .write_all(&len.to_le_bytes())
            .map_err(|err| err.to_string())?;
        if !request_body.is_empty() {
            stream
                .write_all(request_body)
                .map_err(|err| err.to_string())?;
        }
    }
    stream.flush().map_err(|err| err.to_string())?;
    let mut status = [0u8; 1];
    stream
        .read_exact(&mut status)
        .map_err(|err| err.to_string())?;
    let mut len_bytes = [0u8; 4];
    stream
        .read_exact(&mut len_bytes)
        .map_err(|err| err.to_string())?;
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len > tormail::MAX_QUERY_LEN {
        return Err("directory reply too large".into());
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        stream
            .read_exact(&mut body)
            .map_err(|err| err.to_string())?;
    }
    match status[0] {
        0 => Ok(Some(body)),
        1 => Ok(None),
        _ => Err("malformed directory query reply".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::TempDir;

    #[test]
    fn socks5_transport_does_not_open_an_arti_client() {
        let transport = DirectoryTransport::open_socks5("socks5h://127.0.0.1:9050", false).unwrap();
        assert_eq!(transport.kind(), TransportKind::Socks5);
        assert_eq!(transport.arti_opens(), 0);
    }

    #[test]
    fn arti_transport_opens_exactly_one_shared_client() {
        let dir = TempDir::new();
        let state = dir.0.join("tor-client");
        let transport = DirectoryTransport::open_arti(&state, false).unwrap();
        assert_eq!(transport.kind(), TransportKind::Arti);
        assert_eq!(transport.arti_opens(), 1);
        // A second open is a different transport with its own client; reuse is
        // by holding the Arc, not by re-opening.
        let again = Arc::clone(&transport);
        assert_eq!(again.arti_opens(), 1);
        assert!(Arc::ptr_eq(&transport, &again));
    }

    #[test]
    fn open_prefers_socks5_when_proxy_is_set() {
        let dir = TempDir::new();
        let transport = DirectoryTransport::open(
            &dir.0.join("tor-client"),
            Some("socks5h://127.0.0.1:9050"),
            false,
        )
        .unwrap();
        assert_eq!(transport.kind(), TransportKind::Socks5);
        assert_eq!(transport.arti_opens(), 0);
    }
}
