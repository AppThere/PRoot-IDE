//! The Shell protocol end to end over an in-memory stream (ARC-002, ARC-005,
//! ARC-010, ARC-012, ARC-013).

use std::sync::Arc;
use std::time::Duration;

use appd::{Config, Core, Paths};
use core_ai::ProviderKind;
use core_ai::router::{ModelRef, Role, Router};
use core_ai::scripted::{ScriptedProvider, ScriptedTurn};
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

struct Client {
    w: tokio::io::WriteHalf<DuplexStream>,
    r: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    next: u64,
    /// Notifications read while waiting for a response.
    notes: Vec<Message>,
}

impl Client {
    fn connect(core: Core) -> Self {
        let (a, b) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(b);
        tokio::spawn(appd::server::serve_stream(core, sr, sw));
        let (r, w) = tokio::io::split(a);
        Self {
            w,
            r: BufReader::new(r),
            next: 1,
            notes: Vec::new(),
        }
    }

    async fn read(&mut self) -> Message {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(10), self.r.read_line(&mut line))
            .await
            .expect("timely reply")
            .unwrap();
        Message::from_line(&line).unwrap()
    }

    async fn call(&mut self, method: &str, params: Value) -> Message {
        let id = self.next;
        self.next += 1;
        self.w
            .write_all(Message::request(id, method, params).to_line().as_bytes())
            .await
            .unwrap();
        loop {
            let m = self.read().await;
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

    /// Reads notifications until one matches.
    async fn until(&mut self, pred: impl Fn(&Message) -> bool) -> Message {
        if let Some(i) = self.notes.iter().position(&pred) {
            return self.notes.remove(i);
        }
        loop {
            let m = self.read().await;
            if pred(&m) {
                return m;
            }
            self.notes.push(m);
        }
    }
}

fn event_type(m: &Message) -> Option<String> {
    (m.method.as_deref() == Some(notifications::SESSION_EVENT)).then(|| {
        m.params.as_ref().unwrap()["event"]["type"]
            .as_str()
            .unwrap()
            .to_string()
    })
}

fn state_is(m: &Message, s: &str) -> bool {
    event_type(m).as_deref() == Some("state_changed")
        && m.params.as_ref().unwrap()["event"]["state"] == s
}

#[tokio::test]
async fn arc_012_hello_first_and_major_version_gate() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::connect(core(dir.path(), vec![]));
    let early = c.call(methods::SESSION_LIST, json!({})).await;
    assert_eq!(early.error.unwrap().code, codes::INVALID_REQUEST);
    let bad = c
        .call(
            methods::CORE_HELLO,
            json!({"clientName": "old", "protocolVersion": "99.0.0"}),
        )
        .await;
    assert_eq!(bad.error.unwrap().code, codes::INCOMPATIBLE_VERSION);
    let hello = c.hello().await;
    assert_eq!(hello["protocolVersion"], PROTOCOL_VERSION);
    assert!(hello["a2uiCatalogs"].as_array().unwrap().len() >= 2);
    let unknown = c.call("session.teleport", json!({})).await;
    assert_eq!(unknown.error.unwrap().code, codes::METHOD_NOT_FOUND);
}

#[tokio::test]
async fn arc_010_prompt_streams_events_and_snapshot_matches() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("notes.txt"), "hello\n").unwrap();
    let mut c = Client::connect(core(
        dir.path(),
        vec![
            ScriptedTurn::call("read", json!({"path": "notes.txt"})),
            ScriptedTurn::text("The file says hello."),
        ],
    ));
    c.hello().await;
    let info = c
        .ok(
            methods::SESSION_CREATE,
            json!({"cwd": ws.to_string_lossy()}),
        )
        .await;
    let sid = info["sessionId"].as_str().unwrap().to_string();
    assert_eq!(info["permissionMode"], "ask");
    assert!(
        std::path::Path::new(info["sessionFile"].as_str().unwrap()).exists(),
        "Pi-format session file (AGT-003)"
    );
    let r = c
        .ok(
            methods::SESSION_PROMPT,
            json!({"sessionId": sid, "text": "what is in notes.txt?"}),
        )
        .await;
    assert_eq!(r["disposition"], "started");
    c.until(|m| state_is(m, "running")).await;
    c.until(|m| event_type(m).as_deref() == Some("text_delta"))
        .await;
    c.until(|m| state_is(m, "idle")).await;
    let snap = c.ok(methods::SESSION_GET, json!({"sessionId": sid})).await;
    let kinds: Vec<&str> = snap["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_message",
            "assistant_message",
            "tool_call",
            "assistant_message"
        ],
        "{snap:#}"
    );
    assert_eq!(snap["items"][3]["text"], "The file says hello.");
    let list = c.ok(methods::SESSION_LIST, json!({})).await;
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn arc_002_agents_survive_a_shell_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let core = core(
        dir.path(),
        vec![
            ScriptedTurn::call("bash", json!({"command": "rm -rf build"})),
            ScriptedTurn::text("cleaned"),
        ],
    );
    let mut c = Client::connect(core.clone());
    c.hello().await;
    let sid = c
        .ok(
            methods::SESSION_CREATE,
            json!({"cwd": ws.to_string_lossy()}),
        )
        .await["sessionId"]
        .as_str()
        .unwrap()
        .to_string();
    c.ok(
        methods::SESSION_PROMPT,
        json!({"sessionId": sid, "text": "clean"}),
    )
    .await;
    // A destructive command raises an approval surface (AGT-021, A2U-001).
    let surface = c
        .until(|m| m.method.as_deref() == Some(notifications::A2UI_MESSAGE))
        .await;
    let surface_id = surface.params.unwrap()["message"]["createSurface"]["surfaceId"]
        .as_str()
        .unwrap()
        .to_string();
    drop(c); // the Shell crashes

    let mut c2 = Client::connect(core);
    c2.hello().await;
    let snap = c2.ok(methods::SESSION_GET, json!({"sessionId": sid})).await;
    assert_eq!(snap["info"]["state"], "waiting_on_user");
    assert!(
        !snap["openSurfaces"].as_array().unwrap().is_empty(),
        "a reattached Shell can redraw the open approval"
    );
    let ack = c2
        .ok(
            methods::A2UI_ACTION,
            json!({"sessionId": sid, "surfaceId": surface_id, "name": "deny", "context": {}}),
        )
        .await;
    assert_eq!(ack["ok"], true);
    c2.until(|m| state_is(m, "idle")).await;
    assert!(!ws.join("build").exists());
}

#[tokio::test]
async fn arc_005_many_sessions_and_workspace_scoped_fs() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    for d in [&a, &b] {
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/main.rs"), "fn main() {}\n").unwrap();
    }
    let mut c = Client::connect(core(dir.path(), vec![]));
    c.hello().await;
    let s1 = c
        .ok(methods::SESSION_CREATE, json!({"cwd": a.to_string_lossy()}))
        .await;
    let s2 = c
        .ok(
            methods::SESSION_CREATE,
            json!({"cwd": b.to_string_lossy(), "permissionMode": "read_only"}),
        )
        .await;
    assert_ne!(s1["sessionId"], s2["sessionId"]);
    let listing = c
        .ok(methods::FS_LIST, json!({"path": a.to_string_lossy()}))
        .await;
    assert_eq!(listing["entries"][0]["name"], "src");
    assert_eq!(listing["entries"][0]["isDir"], true);
    let file = c
        .ok(
            methods::FS_READ,
            json!({"path": a.join("src/main.rs").to_string_lossy()}),
        )
        .await;
    assert_eq!(file["text"], "fn main() {}\n");
    let outside = c
        .call(methods::FS_READ, json!({"path": "/etc/hostname"}))
        .await;
    assert!(matches!(
        outside.error.unwrap().code,
        codes::DENIED | codes::NOT_FOUND
    ));
    let models = c.ok(methods::MODELS_LIST, json!({})).await;
    assert_eq!(models["models"][0]["roles"], json!(["coder"]));
    let missing = c
        .call(
            methods::SESSION_PROMPT,
            json!({"sessionId": "nope", "text": "x"}),
        )
        .await;
    assert_eq!(missing.error.unwrap().code, codes::NOT_FOUND);
}

#[tokio::test]
async fn arc_013_pi_rpc_mode_on_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let core = core(dir.path(), vec![ScriptedTurn::text("Hi from the Core.")]);
    let (client, server) = tokio::io::duplex(1 << 20);
    let (sr, sw) = tokio::io::split(server);
    let task = tokio::spawn(appd::pi_rpc::run(
        core,
        ws.to_string_lossy().into(),
        None,
        sr,
        sw,
    ));
    let (r, mut w) = tokio::io::split(client);
    let mut r = BufReader::new(r);
    w.write_all(b"{\"id\":\"1\",\"type\":\"prompt\",\"message\":\"hello\"}\n")
        .await
        .unwrap();
    let mut seen = Vec::new();
    loop {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(10), r.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        seen.push(v.clone());
        if v["type"] == "agent_end" {
            break;
        }
    }
    let resp = seen.iter().find(|v| v["type"] == "response").unwrap();
    assert_eq!(resp["command"], "prompt");
    assert_eq!(resp["success"], true);
    assert_eq!(resp["id"], "1");
    assert!(seen.iter().any(|v| v["type"] == "agent_start"));
    let text: String = seen
        .iter()
        .filter(|v| v["type"] == "message_update")
        .map(|v| v["assistantMessageEvent"]["delta"].as_str().unwrap())
        .collect();
    assert_eq!(text, "Hi from the Core.");
    w.write_all(b"{\"id\":\"2\",\"type\":\"get_state\"}\n{\"type\":\"bogus\"}\n")
        .await
        .unwrap();
    let mut line = String::new();
    loop {
        line.clear();
        r.read_line(&mut line).await.unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        if v["type"] == "response" && v["command"] == "get_state" {
            assert_eq!(v["data"]["isStreaming"], false);
            break;
        }
    }
    line.clear();
    r.read_line(&mut line).await.unwrap();
    let v: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["success"], false);
    w.shutdown().await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
