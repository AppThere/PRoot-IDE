//! Paired Shells reach the Core over WebSocket with mutual TLS (ARC-004):
//! pairing from a code opened by a local Shell, the full Shell protocol over
//! the remote link, the local-only rule for opening codes, and device
//! listing and revocation (SEC-030).

use std::sync::Arc;
use std::time::{Duration, Instant};

use appd::{Config, Core, Paths};
use core_ai::ProviderKind;
use core_ai::router::{ModelRef, Role, Router};
use core_ai::scripted::{ScriptedProvider, ScriptedTurn};
use core_pair::client::{self, PairedCore};
use core_pair::{Identity, PairError, PairUri};
use core_protocol::rpc::{Message, codes};
use core_protocol::{PROTOCOL_VERSION, methods, notifications};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};

fn core(dir: &std::path::Path, turns: Vec<ScriptedTurn>) -> Core {
    let provider = Arc::new(ScriptedProvider::new("local", ProviderKind::Local, turns));
    let mut router = Router::new();
    router.add_provider(provider);
    router.set_chain(
        Role::Coder,
        vec![ModelRef {
            provider: "local".into(),
            model: "m".into(),
            tool_style: Default::default(),
            context_window: None,
        }],
    );
    Core::with_router(Paths::under(&dir.join("home")), Config::default(), router)
}

/// Starts the remote listener on an ephemeral loopback port.
async fn listen(core: &Core) -> std::net::SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(appd::server::serve_remote(core.clone(), l));
    // serve_remote records the advertised addresses before accepting.
    for _ in 0..100 {
        if !core.pairing().unwrap().addresses().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    addr
}

struct Client {
    w: tokio::io::WriteHalf<DuplexStream>,
    r: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    next: u64,
    notes: Vec<Message>,
}

impl Client {
    fn over(stream: DuplexStream) -> Self {
        let (r, w) = tokio::io::split(stream);
        Self {
            w,
            r: BufReader::new(r),
            next: 1,
            notes: Vec::new(),
        }
    }

    fn local(core: Core) -> Self {
        let (a, b) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(b);
        tokio::spawn(appd::server::serve_stream(core, sr, sw));
        Self::over(a)
    }

    async fn remote(core: &PairedCore, id: &Identity) -> Self {
        Self::over(client::into_lines(client::connect(core, id).await.unwrap()))
    }

    /// The next message, or `None` once the connection has closed.
    async fn try_read(&mut self) -> Option<Message> {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(10), self.r.read_line(&mut line))
            .await
            .expect("timely reply")
            .ok()?;
        (n > 0).then(|| Message::from_line(&line).unwrap())
    }

    async fn call(&mut self, method: &str, params: Value) -> Message {
        let id = self.next;
        self.next += 1;
        self.w
            .write_all(Message::request(id, method, params).to_line().as_bytes())
            .await
            .unwrap();
        loop {
            let m = self.try_read().await.expect("connection open");
            if m.id == Some(json!(id)) {
                return m;
            }
            self.notes.push(m);
        }
    }

    async fn ok(&mut self, method: &str, params: Value) -> Value {
        let m = self.call(method, params).await;
        assert!(m.error.is_none(), "{method}: {:?}", m.error);
        m.result.unwrap()
    }

    async fn hello(&mut self) -> Value {
        self.ok(
            methods::CORE_HELLO,
            json!({"clientName": "test", "protocolVersion": PROTOCOL_VERSION}),
        )
        .await
    }

    async fn until(&mut self, pred: impl Fn(&Message) -> bool) -> Message {
        if let Some(i) = self.notes.iter().position(&pred) {
            return self.notes.remove(i);
        }
        loop {
            let m = self.try_read().await.expect("connection open");
            if pred(&m) {
                return m;
            }
            self.notes.push(m);
        }
    }
}

fn state_is(m: &Message, s: &str) -> bool {
    m.method.as_deref() == Some(notifications::SESSION_EVENT)
        && m.params.as_ref().unwrap()["event"]["type"] == "state_changed"
        && m.params.as_ref().unwrap()["event"]["state"] == s
}

/// Pairs a new Shell identity using a code opened over the local socket.
async fn pair_new_shell(local: &mut Client, name: &str) -> (PairedCore, Identity) {
    let offer = local.ok(methods::PAIRING_START, json!({})).await;
    let uri = offer["uri"].as_str().expect("QR link while listening");
    let target = PairUri::parse(uri).unwrap();
    assert_eq!(
        target.fingerprint.as_ref().unwrap().as_str(),
        offer["coreFingerprint"].as_str().unwrap()
    );
    let id = Identity::generate(name).unwrap();
    let core = client::pair(&target, offer["code"].as_str().unwrap(), &id, name)
        .await
        .unwrap();
    (core, id)
}

#[tokio::test]
async fn arc_004_paired_shell_drives_a_session_over_mutual_tls() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let core = core(
        dir.path(),
        vec![ScriptedTurn::text("Hello from the workstation.")],
    );
    listen(&core).await;
    let mut local = Client::local(core.clone());
    local.hello().await;
    let (paired, id) = pair_new_shell(&mut local, "Pixel 9").await;

    let mut phone = Client::remote(&paired, &id).await;
    // The version gate applies on the remote link too (ARC-012).
    let early = phone.call(methods::SESSION_LIST, json!({})).await;
    assert_eq!(early.error.unwrap().code, codes::INVALID_REQUEST);
    let hello = phone.hello().await;
    assert_eq!(hello["protocolVersion"], PROTOCOL_VERSION);

    let info = phone
        .ok(
            methods::SESSION_CREATE,
            json!({"cwd": ws.to_string_lossy()}),
        )
        .await;
    let sid = info["sessionId"].as_str().unwrap().to_string();
    let r = phone
        .ok(
            methods::SESSION_PROMPT,
            json!({"sessionId": sid, "text": "hi"}),
        )
        .await;
    assert_eq!(r["disposition"], "started");
    phone.until(|m| state_is(m, "idle")).await;
    let snap = phone
        .ok(methods::SESSION_GET, json!({"sessionId": sid}))
        .await;
    let items = snap["items"].as_array().unwrap();
    assert_eq!(items.last().unwrap()["text"], "Hello from the workstation.");

    // The local Shell sees the same session: one Core, many Shells.
    let list = local.ok(methods::SESSION_LIST, json!({})).await;
    assert_eq!(list["sessions"][0]["sessionId"], sid.as_str());

    let devices = local.ok(methods::DEVICES_LIST, json!({})).await;
    let d = &devices["devices"][0];
    assert_eq!(d["name"], "Pixel 9");
    assert_eq!(d["deviceId"], paired.device_id.as_str());
    assert_eq!(d["fingerprint"], id.fingerprint().as_str());
    assert_eq!(d["connected"], true);
}

/// A paired device can list and revoke devices but cannot open pairing
/// codes, so a lost phone cannot let further devices in.
#[tokio::test]
async fn arc_004_only_local_shells_open_pairing_codes() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path(), vec![]);
    listen(&core).await;
    let mut local = Client::local(core.clone());
    local.hello().await;
    let (paired, id) = pair_new_shell(&mut local, "phone").await;
    let mut phone = Client::remote(&paired, &id).await;
    phone.hello().await;
    let denied = phone.call(methods::PAIRING_START, json!({})).await;
    assert_eq!(denied.error.unwrap().code, codes::DENIED);
    let list = phone.ok(methods::DEVICES_LIST, json!({})).await;
    assert_eq!(list["devices"].as_array().unwrap().len(), 1);
}

/// The Android Shell picks the code when it starts a Core in Termux.
#[tokio::test]
async fn plt_005_caller_chosen_code_pairs_over_loopback() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path(), vec![]);
    let addr = listen(&core).await;
    let mut local = Client::local(core.clone());
    local.hello().await;
    let offer = local
        .ok(methods::PAIRING_START, json!({"code": "314159"}))
        .await;
    assert_eq!(offer["code"], "314159");
    let bad = local
        .call(methods::PAIRING_START, json!({"code": "12ab"}))
        .await;
    assert_eq!(bad.error.unwrap().code, codes::INVALID_PARAMS);
    // The bad request did not replace the open code.
    let id = Identity::generate("termux shell").unwrap();
    let target = PairUri::parse(&addr.to_string()).unwrap();
    let paired = client::pair(&target, "314159", &id, "This phone")
        .await
        .unwrap();
    let mut shell = Client::remote(&paired, &id).await;
    assert_eq!(shell.hello().await["protocolVersion"], PROTOCOL_VERSION);
}

#[tokio::test]
async fn sec_030_revoke_from_the_local_shell_closes_the_device_within_5_s() {
    let dir = tempfile::tempdir().unwrap();
    let core = core(dir.path(), vec![]);
    listen(&core).await;
    let mut local = Client::local(core.clone());
    local.hello().await;
    let (paired, id) = pair_new_shell(&mut local, "phone").await;
    let (other, other_id) = pair_new_shell(&mut local, "tablet").await;
    let mut phone = Client::remote(&paired, &id).await;
    phone.hello().await;
    let mut tablet = Client::remote(&other, &other_id).await;
    tablet.hello().await;

    let start = Instant::now();
    let r = local
        .ok(
            methods::DEVICES_REVOKE,
            json!({"deviceId": paired.device_id}),
        )
        .await;
    assert_eq!(r["ok"], true);
    while phone.try_read().await.is_some() {}
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );

    let again = client::connect(&paired, &id).await;
    assert!(
        matches!(again, Err(PairError::NotPaired)),
        "{:?}",
        again.err()
    );
    // Other devices are untouched.
    let list = tablet.ok(methods::DEVICES_LIST, json!({})).await;
    let names: Vec<&str> = list["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["tablet"]);
    let r = local
        .ok(
            methods::DEVICES_REVOKE,
            json!({"deviceId": paired.device_id}),
        )
        .await;
    assert_eq!(r["ok"], false);
}

/// Paired devices survive a Core restart; the Core keeps its fingerprint.
#[tokio::test]
async fn arc_004_pairing_survives_a_core_restart() {
    let dir = tempfile::tempdir().unwrap();
    let first = core(dir.path(), vec![]);
    listen(&first).await;
    let mut local = Client::local(first.clone());
    local.hello().await;
    let (paired, id) = pair_new_shell(&mut local, "phone").await;

    let second = core(dir.path(), vec![]);
    let addr = listen(&second).await;
    let moved = PairedCore {
        addr: addr.to_string(),
        ..paired
    };
    let mut phone = Client::remote(&moved, &id).await;
    phone.hello().await;
}
