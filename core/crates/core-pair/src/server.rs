//! The Core's side: its identity, the open pairing offer, paired devices and
//! accepting connections on the remote listener.

use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Message as WsMessage, Utf8Bytes};

use crate::code::{OFFER_TTL, PairingOffer, normalize_code, random_code};
use crate::devices::DeviceStore;
use crate::exchange::{CoreSide, PairMsg, Refusal, version_supported};
use crate::{
    Fingerprint, Identity, PAIR_PATH, PairError, PairUri, PairedDevice, Result, SHELL_PATH, tls,
};

pub const TLS_TIMEOUT: Duration = Duration::from_secs(10);
pub const PAIR_TIMEOUT: Duration = Duration::from_secs(30);

/// What a pairing offer looks like to the person pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferInfo {
    pub code: String,
    pub expires_at_ms: u64,
    pub core_fingerprint: Fingerprint,
    /// Addresses the remote listener can be reached at; empty if it is off.
    pub addresses: Vec<String>,
}

impl OfferInfo {
    /// The QR payload for the first address, if the listener is on.
    pub fn uri(&self) -> Option<String> {
        self.addresses.first().map(|a| {
            PairUri {
                addr: a.clone(),
                fingerprint: Some(self.core_fingerprint.clone()),
                code: Some(self.code.clone()),
            }
            .to_uri()
        })
    }
}

/// An accepted, authorised connection.
pub enum Accepted<S> {
    /// A paired device opened the Shell protocol.
    Shell {
        ws: Box<WebSocketStream<TlsStream<S>>>,
        device: PairedDevice,
    },
    /// A new device finished pairing; the connection is done.
    Paired(PairedDevice),
}

struct Inner {
    dir: PathBuf,
    core_name: String,
    identity: Mutex<Option<Identity>>,
    devices: DeviceStore,
    offer: Mutex<Option<PairingOffer>>,
    addresses: Mutex<Vec<String>>,
}

/// Pairing state for one Core. Cheap to clone.
#[derive(Clone)]
pub struct PairingService {
    inner: Arc<Inner>,
}

impl PairingService {
    /// Opens the pairing state kept in `dir` (created on first use).
    pub fn open(dir: &Path, core_name: &str) -> Result<Self> {
        Ok(Self {
            inner: Arc::new(Inner {
                dir: dir.to_path_buf(),
                core_name: core_name.to_string(),
                identity: Mutex::new(None),
                devices: DeviceStore::open(&dir.join("devices.json"))?,
                offer: Mutex::new(None),
                addresses: Mutex::new(Vec::new()),
            }),
        })
    }

    /// The Core's certificate, created the first time it is needed.
    pub fn identity(&self) -> Result<Identity> {
        let mut id = self.inner.identity.lock().unwrap();
        if let Some(i) = id.as_ref() {
            return Ok(i.clone());
        }
        let i = Identity::load_or_create(
            &self.inner.dir.join("core-identity.json"),
            &self.inner.core_name,
        )?;
        *id = Some(i.clone());
        Ok(i)
    }

    pub fn devices(&self) -> &DeviceStore {
        &self.inner.devices
    }

    /// Records where the remote listener can be reached, for offers.
    pub fn set_addresses(&self, addrs: Vec<String>) {
        *self.inner.addresses.lock().unwrap() = addrs;
    }

    pub fn addresses(&self) -> Vec<String> {
        self.inner.addresses.lock().unwrap().clone()
    }

    /// Opens a pairing offer, replacing any open one. `code` lets the caller
    /// choose it (the Android Shell does, when it starts a Core in Termux);
    /// otherwise it is random.
    pub fn open_offer(&self, code: Option<&str>) -> Result<OfferInfo> {
        let code = match code {
            Some(c) => normalize_code(c)?,
            None => random_code(),
        };
        let offer = PairingOffer::new(code, OFFER_TTL);
        let info = OfferInfo {
            code: offer.code.clone(),
            expires_at_ms: offer.expires_at_ms,
            core_fingerprint: self.identity()?.fingerprint().clone(),
            addresses: self.inner.addresses.lock().unwrap().clone(),
        };
        *self.inner.offer.lock().unwrap() = Some(offer);
        Ok(info)
    }

    /// Takes one attempt from the open offer. Attempts are taken before the
    /// exchange runs, so parallel guesses cannot exceed the limit.
    fn reserve(&self) -> std::result::Result<String, Refusal> {
        let mut offer = self.inner.offer.lock().unwrap();
        match offer.as_mut() {
            None => Err(Refusal::NoOffer),
            Some(o) if o.expired() => {
                *offer = None;
                Err(Refusal::Expired)
            }
            Some(o) if o.attempts_left == 0 => Err(Refusal::TooManyAttempts),
            Some(o) => {
                o.attempts_left -= 1;
                Ok(o.code.clone())
            }
        }
    }

    /// A code pairs one device; it is closed once used.
    fn consume(&self, code: &str) {
        let mut offer = self.inner.offer.lock().unwrap();
        if offer.as_ref().is_some_and(|o| o.code == code) {
            *offer = None;
        }
    }

    pub fn offer_open(&self) -> bool {
        self.inner
            .offer
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|o| !o.expired() && o.attempts_left > 0)
    }

    /// TLS-accepts `io`, upgrades to WebSocket and routes by path: `/pair`
    /// runs the pairing exchange, `/shell` is open to paired devices only
    /// (others get HTTP 403 before any protocol message).
    pub async fn accept<S>(&self, acceptor: &TlsAcceptor, io: S) -> Result<Accepted<S>>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let tls = tokio::time::timeout(TLS_TIMEOUT, acceptor.accept(io))
            .await
            .map_err(|_| PairError::Timeout)??;
        let peer = tls::peer_fingerprint(tls.get_ref().1.peer_certificates())
            .ok_or_else(|| PairError::Protocol("no client certificate".into()))?;
        let paired = self.inner.devices.find(&peer);
        let route: Arc<Mutex<Option<String>>> = Arc::default();
        let r = route.clone();
        let is_paired = paired.is_some();
        let callback =
            move |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
                let path = req.uri().path().to_string();
                let refuse = |code: StatusCode, why: &str| {
                    let mut e = ErrorResponse::new(Some(why.to_string()));
                    *e.status_mut() = code;
                    e
                };
                match path.as_str() {
                    PAIR_PATH => {}
                    SHELL_PATH if is_paired => {}
                    SHELL_PATH => {
                        return Err(refuse(StatusCode::FORBIDDEN, "this device is not paired"));
                    }
                    _ => return Err(refuse(StatusCode::NOT_FOUND, "unknown path")),
                }
                *r.lock().unwrap() = Some(path);
                Ok(resp)
            };
        let ws = tokio::time::timeout(
            TLS_TIMEOUT,
            tokio_tungstenite::accept_hdr_async_with_config(tls, callback, Some(ws_config())),
        )
        .await
        .map_err(|_| PairError::Timeout)??;
        let path = route.lock().unwrap().clone().unwrap_or_default();
        if path == SHELL_PATH {
            let device = paired.ok_or(PairError::NotPaired)?;
            return Ok(Accepted::Shell {
                ws: Box::new(ws),
                device,
            });
        }
        let device = tokio::time::timeout(PAIR_TIMEOUT, self.pair(ws, &peer))
            .await
            .map_err(|_| PairError::Timeout)??;
        Ok(Accepted::Paired(device))
    }

    async fn pair<S>(&self, mut ws: WebSocketStream<S>, peer: &Fingerprint) -> Result<PairedDevice>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let PairMsg::Start { v, name, spake } = recv(&mut ws).await? else {
            return Err(PairError::Protocol("expected start".into()));
        };
        if !version_supported(v) {
            return Err(refuse(&mut ws, Refusal::Unsupported).await);
        }
        let code = match self.reserve() {
            Ok(c) => c,
            Err(r) => return Err(refuse(&mut ws, r).await),
        };
        let core_fp = self.identity()?.fingerprint().clone();
        let (side, reply) = CoreSide::respond(&code, &core_fp, peer, &name, &spake)?;
        send(&mut ws, &reply).await?;
        let PairMsg::Confirm { mac } = recv(&mut ws).await? else {
            return Err(PairError::Protocol("expected confirm".into()));
        };
        if !side.shell_confirmed(&mac) {
            tracing::warn!(peer = %peer.short(), "pairing attempt with a wrong code");
            return Err(refuse(&mut ws, Refusal::WrongCode).await);
        }
        self.consume(&code);
        let device = self.inner.devices.add(peer, &side.name)?;
        send(
            &mut ws,
            &PairMsg::Paired {
                device_id: device.device_id.clone(),
                mac: side.core_mac(),
            },
        )
        .await?;
        let _ = ws.close(None).await;
        tracing::info!(device = %device.device_id, name = %device.name, "device paired");
        Ok(device)
    }
}

async fn refuse<S>(ws: &mut WebSocketStream<S>, reason: Refusal) -> PairError
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let _ = send(ws, &PairMsg::Refused { reason }).await;
    let _ = ws.close(None).await;
    PairError::Refused(reason)
}

pub fn ws_config() -> WebSocketConfig {
    let mut c = WebSocketConfig::default();
    c.max_message_size = Some(crate::MAX_MESSAGE);
    c.max_frame_size = Some(crate::MAX_MESSAGE);
    c
}

pub(crate) async fn send<S>(ws: &mut WebSocketStream<S>, msg: &PairMsg) -> Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    ws.send(WsMessage::Text(Utf8Bytes::from(msg.to_text())))
        .await?;
    Ok(())
}

pub(crate) async fn recv<S>(ws: &mut WebSocketStream<S>) -> Result<PairMsg>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        match ws.next().await {
            Some(Ok(WsMessage::Text(t))) => return PairMsg::from_text(&t),
            Some(Ok(WsMessage::Close(_))) | None => {
                return Err(PairError::Protocol(
                    "connection closed during pairing".into(),
                ));
            }
            Some(Ok(_)) => continue, // ping, pong, binary: ignored
            Some(Err(e)) => return Err(e.into()),
        }
    }
}

/// Addresses to advertise for a listener bound to `bound`. A wildcard bind
/// advertises this machine's primary LAN address (found by asking the OS
/// which address would route to a documentation-only IP; nothing is sent).
pub fn advertised_addresses(bound: SocketAddr) -> Vec<String> {
    let port = bound.port();
    let fmt = |ip: IpAddr| SocketAddr::new(ip, port).to_string();
    if !bound.ip().is_unspecified() {
        return vec![fmt(bound.ip())];
    }
    let mut out = Vec::new();
    let probe = |local: &str, remote: &str| -> Option<IpAddr> {
        let s = UdpSocket::bind(local).ok()?;
        s.connect(remote).ok()?;
        Some(s.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified())
    };
    if bound.is_ipv4() {
        if let Some(ip) = probe("0.0.0.0:0", "192.0.2.1:9") {
            out.push(fmt(ip));
        }
    } else if let Some(ip) = probe("[::]:0", "[2001:db8::1]:9") {
        out.push(fmt(ip));
    }
    out.push(fmt(if bound.is_ipv4() {
        IpAddr::from([127, 0, 0, 1])
    } else {
        IpAddr::from(std::net::Ipv6Addr::LOCALHOST)
    }));
    out
}

/// A paired device's Shell-protocol channel: one JSON-RPC message per text
/// frame. The inbound stream ends when the peer closes or the device is
/// revoked (`SEC-030`); dropping both halves closes the connection. The
/// guard marks the device connected until it drops.
pub struct ShellChannel {
    pub incoming: futures::stream::BoxStream<'static, String>,
    pub outgoing: std::pin::Pin<Box<dyn futures::Sink<String, Error = PairError> + Send>>,
    pub guard: crate::devices::LiveGuard,
}

pub fn shell_channel<S>(
    ws: WebSocketStream<S>,
    devices: &DeviceStore,
    device: &PairedDevice,
) -> ShellChannel
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // Subscribe before re-checking, so a revoke racing the accept is not missed.
    let mut revoked = devices.subscribe_revoked();
    let still_paired = devices.find(&device.fingerprint).is_some();
    let fp = device.fingerprint.clone();
    let revoked = async move {
        if !still_paired {
            return;
        }
        loop {
            match revoked.recv().await {
                Ok(f) if f == fp => return,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    futures::future::pending::<()>().await
                }
            }
        }
    };
    let (sink, stream) = ws.split();
    let incoming = stream
        .take_while(|m| {
            futures::future::ready(matches!(m, Ok(m) if !matches!(m, WsMessage::Close(_))))
        })
        .filter_map(|m| {
            futures::future::ready(match m {
                Ok(WsMessage::Text(t)) => Some(t.as_str().to_owned()),
                _ => None,
            })
        })
        .take_until(Box::pin(revoked))
        .boxed();
    let outgoing = Box::pin(sink.sink_map_err(PairError::from).with(|s: String| {
        futures::future::ready(Ok::<_, PairError>(WsMessage::Text(Utf8Bytes::from(s))))
    }));
    ShellChannel {
        incoming,
        outgoing,
        guard: devices.track(&device.fingerprint),
    }
}
