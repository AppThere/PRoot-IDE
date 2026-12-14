//! Shell-protocol transports: any byte stream carrying LF-delimited JSON-RPC
//! (ARC-010), served over a Unix domain socket or a Windows named pipe (ARC-002),
//! and WebSocket text frames over mutual TLS for paired Shells (ARC-004).
//! Agents keep running when a Shell disconnects.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use core_protocol::rpc::{Message, RpcError, codes};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, mpsc};
use tokio_util::codec::{FramedRead, FramedWrite, LinesCodec, LinesCodecError};

use core_pair::server::Accepted;

use crate::core::{Conn, Core};

/// Longest accepted line. Large enough for a big file in `fs.read` replies
/// travelling the other way; requests are much smaller.
pub const MAX_LINE: usize = 32 * 1024 * 1024;

/// One inbound protocol message, or a framing problem the Shell is told about.
pub enum Frame {
    Text(String),
    TooLong,
}

/// Serves one connection until the peer closes it.
pub async fn serve_stream<R, W>(core: Core, reader: R, writer: W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let lines = FramedRead::new(reader, LinesCodec::new_with_max_length(MAX_LINE))
        .take_while(|l| {
            let go = !matches!(l, Err(LinesCodecError::Io(_)));
            if let Err(LinesCodecError::Io(e)) = l {
                tracing::debug!(error = %e, "connection read failed");
            }
            futures::future::ready(go)
        })
        .map(|l| match l {
            Ok(line) => Frame::Text(line),
            Err(_) => Frame::TooLong,
        });
    let sink = FramedWrite::new(writer, LinesCodec::new_with_max_length(MAX_LINE));
    serve_frames(core, Conn::default(), lines, sink).await;
    Ok(())
}

/// Serves the Shell protocol over any message stream: LF-delimited lines on
/// the local socket, WebSocket text frames for paired Shells (ARC-004).
pub async fn serve_frames<St, Si>(core: Core, mut conn: Conn, frames: St, mut sink: Si)
where
    St: futures::Stream<Item = Frame> + Unpin + Send,
    Si: futures::Sink<String> + Unpin + Send + 'static,
{
    let mut frames = frames;
    let (tx, mut rx) = mpsc::channel::<Message>(256);
    let hello = Arc::new(AtomicBool::new(false));
    let mut notes = core.subscribe();
    let hello_w = hello.clone();
    let writer = tokio::spawn(async move {
        loop {
            let msg = tokio::select! {
                m = rx.recv() => match m { Some(m) => m, None => break },
                n = notes.recv() => match n {
                    Ok(m) if hello_w.load(Ordering::Acquire) => m,
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(n, "Shell is reading slowly; notifications dropped");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            };
            let line = msg.to_line();
            if sink
                .send(line.trim_end_matches('\n').to_string())
                .await
                .is_err()
            {
                break;
            }
        }
        let _ = sink.close().await;
    });
    while let Some(frame) = frames.next().await {
        let reply = match frame {
            Frame::Text(line) if line.trim().is_empty() => continue,
            Frame::Text(line) => match Message::from_line(&line) {
                Ok(msg) => {
                    let r = core.handle(msg, &mut conn).await;
                    hello.store(conn.hello, Ordering::Release);
                    r
                }
                Err(e) => Some(Message::error_response(None, e)),
            },
            Frame::TooLong => Some(Message::error_response(
                None,
                RpcError::new(codes::INVALID_REQUEST, "line too long"),
            )),
        };
        if let Some(r) = reply {
            if tx.send(r).await.is_err() {
                break;
            }
        }
    }
    drop(tx);
    let _ = writer.await;
}

/// Serves paired Shells over WebSocket with mutual TLS (ARC-004). Each
/// connection is either a one-time pairing or, for a paired device, the
/// Shell protocol until the peer leaves or the device is revoked (SEC-030).
pub async fn serve_remote(core: Core, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    let pairing = core
        .pairing()
        .ok_or_else(|| anyhow::anyhow!("pairing state is unavailable; see the earlier error"))?
        .clone();
    let identity = pairing.identity()?;
    let acceptor = tokio_rustls::TlsAcceptor::from(core_pair::tls::server_config(&identity)?);
    let local = listener.local_addr()?;
    pairing.set_addresses(core_pair::server::advertised_addresses(local));
    tracing::info!(addr = %local, fingerprint = %identity.fingerprint().short(), "remote listener on");
    loop {
        let (tcp, peer) = listener.accept().await?;
        let _ = tcp.set_nodelay(true);
        let (core, pairing, acceptor) = (core.clone(), pairing.clone(), acceptor.clone());
        tokio::spawn(async move {
            match pairing.accept(&acceptor, tcp).await {
                Ok(Accepted::Shell { ws, device }) => {
                    tracing::info!(device = %device.device_id, %peer, "paired Shell connected");
                    let ch = core_pair::server::shell_channel(*ws, pairing.devices(), &device);
                    let conn = Conn {
                        remote: Some(device.device_id.clone()),
                        ..Conn::default()
                    };
                    let _guard = ch.guard;
                    serve_frames(core, conn, ch.incoming.map(Frame::Text), ch.outgoing).await;
                    tracing::info!(device = %device.device_id, "paired Shell disconnected");
                }
                Ok(Accepted::Paired(_)) => {}
                Err(e) => tracing::debug!(error = %e, %peer, "remote connection refused"),
            }
        });
    }
}

#[cfg(unix)]
pub async fn serve_unix(core: Core, path: &std::path::Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::{UnixListener, UnixStream};

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            anyhow::bail!("appd is already running at {}", path.display());
        }
        std::fs::remove_file(path)?; // stale socket from a crash
    }
    let listener = UnixListener::bind(path)?;
    // Only this user may connect.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    tracing::info!(socket = %path.display(), "appd listening");
    loop {
        let (stream, _) = listener.accept().await?;
        let core = core.clone();
        tokio::spawn(async move {
            let (r, w) = stream.into_split();
            if let Err(e) = serve_stream(core, r, w).await {
                tracing::debug!(error = %e, "connection ended");
            }
        });
    }
}

#[cfg(windows)]
pub async fn serve_pipe(core: Core, name: &str) -> anyhow::Result<()> {
    use tokio::net::windows::named_pipe::ServerOptions;

    // `first_pipe_instance` fails if another appd owns the name; remote
    // clients are rejected (tokio's default).
    let mut server = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(name)?;
    tracing::info!(pipe = name, "appd listening");
    loop {
        server.connect().await?;
        let client = server;
        server = ServerOptions::new()
            .reject_remote_clients(true)
            .create(name)?;
        let core = core.clone();
        tokio::spawn(async move {
            let (r, w) = tokio::io::split(client);
            if let Err(e) = serve_stream(core, r, w).await {
                tracing::debug!(error = %e, "connection ended");
            }
        });
    }
}

/// Serves on the platform's local endpoint.
pub async fn serve_local(core: Core, endpoint: &str) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        serve_unix(core, std::path::Path::new(endpoint)).await
    }
    #[cfg(windows)]
    {
        serve_pipe(core, endpoint).await
    }
}
