//! The Shell's side: pairing with a Core, the book of paired Cores, and
//! opening the Shell protocol to one.

use std::path::{Path, PathBuf};

use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message as WsMessage, Utf8Bytes};

use crate::exchange::{PairMsg, ShellSide};
use crate::server::{PAIR_TIMEOUT, TLS_TIMEOUT, recv, send, ws_config};
use crate::{
    Fingerprint, Identity, PAIR_PATH, PairError, PairUri, Result, SHELL_PATH, tls, write_private,
};

pub type ClientWs = WebSocketStream<TlsStream<TcpStream>>;

/// A Core this Shell has paired with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedCore {
    /// What the user calls it; defaults to the address.
    pub name: String,
    pub addr: String,
    pub fingerprint: Fingerprint,
    /// This Shell's id on that Core, as shown in its device list.
    pub device_id: String,
}

async fn open(
    addr: &str,
    path: &str,
    identity: &Identity,
    pin: Option<Fingerprint>,
) -> Result<(ClientWs, Fingerprint)> {
    let cfg = tls::client_config(identity, pin)?;
    let tcp = tokio::time::timeout(TLS_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| PairError::Timeout)??;
    let _ = tcp.set_nodelay(true);
    let name = rustls::pki_types::ServerName::try_from(tls::SERVER_NAME)
        .map_err(|e| PairError::Cert(e.to_string()))?;
    let tls = tokio::time::timeout(TLS_TIMEOUT, TlsConnector::from(cfg).connect(name, tcp))
        .await
        .map_err(|_| PairError::Timeout)?
        .map_err(
            |e| match e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()) {
                Some(rustls::Error::InvalidCertificate(_)) => PairError::FingerprintMismatch,
                _ => PairError::Io(e),
            },
        )?;
    let core_fp = tls::peer_fingerprint(tls.get_ref().1.peer_certificates())
        .ok_or_else(|| PairError::Protocol("the Core sent no certificate".into()))?;
    let url = format!("wss://{}{path}", tls::SERVER_NAME);
    let req = url.into_client_request()?;
    let (ws, _) = tokio::time::timeout(
        TLS_TIMEOUT,
        tokio_tungstenite::client_async_with_config(req, tls, Some(ws_config())),
    )
    .await
    .map_err(|_| PairError::Timeout)?
    .map_err(|e| match e {
        WsError::Http(r) if r.status() == 403 => PairError::NotPaired,
        e => e.into(),
    })?;
    Ok((ws, core_fp))
}

/// Pairs with the Core at `target` using `code`. If the target carries the
/// Core's fingerprint (from a QR code), the connection is pinned to it from
/// the start; either way the pairing exchange proves the Core knows the code.
pub async fn pair(
    target: &PairUri,
    code: &str,
    identity: &Identity,
    device_name: &str,
) -> Result<PairedCore> {
    let code = crate::code::normalize_code(code)?;
    tokio::time::timeout(PAIR_TIMEOUT, async {
        let (mut ws, core_fp) = open(
            &target.addr,
            PAIR_PATH,
            identity,
            target.fingerprint.clone(),
        )
        .await?;
        let (side, start) = ShellSide::start(
            &code,
            core_fp.clone(),
            identity.fingerprint().clone(),
            device_name,
        );
        send(&mut ws, &start).await?;
        let spake = match recv(&mut ws).await? {
            PairMsg::Reply { spake } => spake,
            PairMsg::Refused { reason } => return Err(PairError::Refused(reason)),
            _ => return Err(PairError::Protocol("expected reply".into())),
        };
        let (keyed, confirm) = side.on_reply(&spake)?;
        send(&mut ws, &confirm).await?;
        match recv(&mut ws).await? {
            PairMsg::Paired { device_id, mac } => {
                keyed.verify_core(&mac)?;
                let _ = ws.close(None).await;
                Ok(PairedCore {
                    name: target.addr.clone(),
                    addr: target.addr.clone(),
                    fingerprint: core_fp,
                    device_id,
                })
            }
            PairMsg::Refused { reason } => Err(PairError::Refused(reason)),
            _ => Err(PairError::Protocol("expected paired".into())),
        }
    })
    .await
    .map_err(|_| PairError::Timeout)?
}

/// Opens the Shell protocol on a paired Core. Each WebSocket text message
/// carries one JSON-RPC message.
pub async fn connect(core: &PairedCore, identity: &Identity) -> Result<ClientWs> {
    let (ws, _) = open(
        &core.addr,
        SHELL_PATH,
        identity,
        Some(core.fingerprint.clone()),
    )
    .await?;
    Ok(ws)
}

/// Bridges a Shell-protocol WebSocket to an LF-delimited byte stream, so
/// line-based clients (the terminal Shell) use a paired Core unchanged.
pub fn into_lines(ws: ClientWs) -> DuplexStream {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (r, mut w) = tokio::io::split(ours);
    let (mut sink, mut stream) = ws.split();
    tokio::spawn(async move {
        let mut lines = BufReader::new(r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if line.trim().is_empty() {
                continue;
            }
            if sink
                .send(WsMessage::Text(Utf8Bytes::from(line)))
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = sink.close().await;
    });
    tokio::spawn(async move {
        while let Some(Ok(m)) = stream.next().await {
            let text = match m {
                WsMessage::Text(t) => t,
                WsMessage::Close(_) => break,
                _ => continue,
            };
            if w.write_all(text.as_bytes()).await.is_err() || w.write_all(b"\n").await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    });
    theirs
}

/// The Cores this Shell has paired with, kept in `cores.json`.
pub struct CoreBook {
    path: PathBuf,
    pub cores: Vec<PairedCore>,
}

impl CoreBook {
    pub fn open(path: &Path) -> Result<Self> {
        let cores = match std::fs::read(path) {
            Ok(b) => serde_json::from_slice(&b)
                .map_err(|e| PairError::Store(format!("{}: {e}", path.display())))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            path: path.to_path_buf(),
            cores,
        })
    }

    /// Adds or replaces the entry for the same address.
    pub fn add(&mut self, core: PairedCore) -> Result<()> {
        self.cores
            .retain(|c| c.addr != core.addr && c.name != core.name);
        self.cores.push(core);
        self.save()
    }

    pub fn remove(&mut self, name_or_addr: &str) -> Result<bool> {
        let n = self.cores.len();
        self.cores
            .retain(|c| c.name != name_or_addr && c.addr != name_or_addr);
        let removed = self.cores.len() != n;
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn find(&self, name_or_addr: &str) -> Option<&PairedCore> {
        self.cores
            .iter()
            .find(|c| c.name == name_or_addr)
            .or_else(|| self.cores.iter().find(|c| c.addr == name_or_addr))
    }

    fn save(&self) -> Result<()> {
        write_private(
            &self.path,
            &serde_json::to_vec_pretty(&self.cores).unwrap_or_default(),
        )
    }
}
