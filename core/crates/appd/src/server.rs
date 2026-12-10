//! Shell-protocol transports: any byte stream carrying LF-delimited JSON-RPC
//! (ARC-010), served over a Unix domain socket or a Windows named pipe (ARC-002).
//! Agents keep running when a Shell disconnects.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use core_protocol::rpc::{Message, RpcError, codes};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{broadcast, mpsc};
use tokio_util::codec::{FramedRead, FramedWrite, LinesCodec, LinesCodecError};

use crate::core::{Conn, Core};

/// Longest accepted line. Large enough for a big file in `fs.read` replies
/// travelling the other way; requests are much smaller.
pub const MAX_LINE: usize = 32 * 1024 * 1024;

/// Serves one connection until the peer closes it.
pub async fn serve_stream<R, W>(core: Core, reader: R, writer: W) -> std::io::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let mut lines = FramedRead::new(reader, LinesCodec::new_with_max_length(MAX_LINE));
    let mut sink = FramedWrite::new(writer, LinesCodec::new_with_max_length(MAX_LINE));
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
            if sink.send(line.trim_end_matches('\n')).await.is_err() {
                break;
            }
        }
    });
    let mut conn = Conn::default();
    while let Some(line) = lines.next().await {
        let reply = match line {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => match Message::from_line(&line) {
                Ok(msg) => {
                    let r = core.handle(msg, &mut conn).await;
                    hello.store(conn.hello, Ordering::Release);
                    r
                }
                Err(e) => Some(Message::error_response(None, e)),
            },
            Err(LinesCodecError::MaxLineLengthExceeded) => Some(Message::error_response(
                None,
                RpcError::new(codes::INVALID_REQUEST, "line too long"),
            )),
            Err(LinesCodecError::Io(e)) => {
                tracing::debug!(error = %e, "connection read failed");
                break;
            }
        };
        if let Some(r) = reply {
            if tx.send(r).await.is_err() {
                break;
            }
        }
    }
    drop(tx);
    let _ = writer.await;
    Ok(())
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
