//! A Shell-protocol client over any byte stream: the running `appd`'s socket
//! when there is one, otherwise a Core hosted in this process.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, anyhow};
use core_protocol::rpc::Message;
use core_protocol::{PROTOCOL_VERSION, methods};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// Which Core to talk to.
pub struct Via {
    /// Host a Core in this process even if appd is running.
    pub embedded: bool,
    /// A paired Core's name or address (ARC-004).
    pub core: Option<String>,
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Message>>>>;

pub struct Client {
    out: mpsc::Sender<String>,
    pending: Pending,
    next: Mutex<u64>,
    /// Where this client is connected, for display.
    pub endpoint: String,
}

impl Client {
    pub fn over<R, W>(reader: R, mut writer: W, endpoint: String) -> (Self, mpsc::Receiver<Message>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let pending: Pending = Arc::default();
        let (note_tx, note_rx) = mpsc::channel(4096);
        let (out, mut out_rx) = mpsc::channel::<String>(64);
        tokio::spawn(async move {
            while let Some(line) = out_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err()
                {
                    break;
                }
            }
        });
        let p = pending.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = Message::from_line(&line) else {
                    continue;
                };
                if msg.method.is_some() {
                    // Notifications; a newer Core may send types we do not know (ARC-012).
                    if note_tx.send(msg).await.is_err() {
                        break;
                    }
                } else if let Some(id) = msg.id.as_ref().and_then(Value::as_u64) {
                    if let Some(tx) = p.lock().unwrap().remove(&id) {
                        let _ = tx.send(msg);
                    }
                }
            }
            p.lock().unwrap().clear();
        });
        (
            Self {
                out,
                pending,
                next: Mutex::new(1),
                endpoint,
            },
            note_rx,
        )
    }

    /// Connects to a paired Core, the local `appd`, or a Core hosted
    /// in-process, as `via` says.
    pub async fn connect(via: &Via) -> anyhow::Result<(Self, mpsc::Receiver<Message>)> {
        let paths = appd::Paths::discover();
        if let Some(name) = &via.core {
            let book = core_pair::client::CoreBook::open(&crate::pairing::book_path(&paths))?;
            let core = book.find(name).cloned().with_context(|| {
                format!("no paired Core called {name}; run `app cores` to list them")
            })?;
            let id = crate::pairing::identity(&paths)?;
            let ws = core_pair::client::connect(&core, &id)
                .await
                .with_context(|| format!("connecting to {} ({})", core.name, core.addr))?;
            let (r, w) = tokio::io::split(core_pair::client::into_lines(ws));
            return Ok(Self::over(r, w, format!("{} ({})", core.name, core.addr)));
        }
        let endpoint = paths.endpoint();
        if !via.embedded {
            #[cfg(unix)]
            if let Ok(s) = tokio::net::UnixStream::connect(&endpoint).await {
                let (r, w) = s.into_split();
                return Ok(Self::over(r, w, endpoint));
            }
            #[cfg(windows)]
            if let Ok(p) = tokio::net::windows::named_pipe::ClientOptions::new().open(&endpoint) {
                let (r, w) = tokio::io::split(p);
                return Ok(Self::over(r, w, endpoint));
            }
        }
        let config = appd::Config::load(&paths.config_file())?;
        let core = appd::Core::new(paths, config);
        let (a, b) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(b);
        tokio::spawn(appd::server::serve_stream(core, sr, sw));
        let (r, w) = tokio::io::split(a);
        Ok(Self::over(r, w, "in-process".into()))
    }

    pub async fn call_value(&self, method: &str, params: impl Serialize) -> anyhow::Result<Value> {
        let id = {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            *n
        };
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        self.out
            .send(Message::request(id, method, params).to_line())
            .await
            .map_err(|_| anyhow!("connection closed"))?;
        let reply = rx
            .await
            .map_err(|_| anyhow!("connection closed before {method} replied"))?;
        if let Some(e) = reply.error {
            return Err(anyhow!("{method}: {}", e.message));
        }
        Ok(reply.result.unwrap_or(Value::Null))
    }

    pub async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> anyhow::Result<T> {
        let v = self.call_value(method, params).await?;
        serde_json::from_value(v).with_context(|| format!("decoding the {method} reply"))
    }

    pub async fn hello(&self) -> anyhow::Result<core_protocol::HelloResult> {
        self.call(
            methods::CORE_HELLO,
            json!({"clientName": "app-cli", "protocolVersion": PROTOCOL_VERSION}),
        )
        .await
    }
}
