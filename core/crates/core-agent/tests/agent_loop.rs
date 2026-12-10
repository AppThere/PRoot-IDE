//! Agent-loop tests with recorded model responses replayed deterministically
//! (spec section 14.4). Each test names the requirement IDs it covers.

use std::sync::Arc;
use std::time::Duration;

use core_agent::events::AgentEvent;
use core_agent::session::SessionFile;
use core_agent::tools::Capability;
use core_agent::{Agent, AgentConfig, AgentDeps};
use core_ai::provider::ProviderKind;
use core_ai::router::{ModelRef, Role, Router};
use core_ai::scripted::{ScriptedProvider, ScriptedTurn};
use core_protocol::{PromptDisposition, SessionEvent, SessionState, ToolStatus, TranscriptItem};
use core_security::permission::{PermissionMode, PermissionPolicy};
use serde_json::{Value, json};
use tokio::sync::broadcast;

struct Harness {
    agent: Agent,
    provider: Arc<ScriptedProvider>,
    events: broadcast::Receiver<AgentEvent>,
    dir: tempfile::TempDir,
    files: core_ide::files::LiveFiles,
}

fn harness(
    turns: Vec<ScriptedTurn>,
    mode: PermissionMode,
    tweak: impl FnOnce(&mut AgentConfig),
) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let provider = Arc::new(ScriptedProvider::new(
        "scripted",
        ProviderKind::Local,
        turns,
    ));
    let mut router = Router::new();
    router.add_provider(provider.clone());
    router.set_chain(
        Role::Coder,
        vec![ModelRef {
            provider: "scripted".into(),
            model: "replay".into(),
            tool_style: Default::default(),
            context_window: Some(100_000),
        }],
    );
    let mut cfg = AgentConfig::new(&ws);
    cfg.checkpoints = false;
    cfg.wait_threshold = Duration::from_millis(200);
    tweak(&mut cfg);
    let session = SessionFile::create(&dir.path().join("sessions"), &ws, None).unwrap();
    let deps = AgentDeps::new(Arc::new(router));
    let files = deps.files.clone();
    let agent = Agent::new(cfg, deps, PermissionPolicy::new(mode), session);
    let events = agent.emitter().subscribe();
    Harness {
        agent,
        provider,
        events,
        dir,
        files,
    }
}

impl Harness {
    fn ws(&self) -> std::path::PathBuf {
        self.dir.path().join("ws")
    }

    /// Wait for the next createSurface and return its id.
    async fn next_surface(&mut self) -> String {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(AgentEvent::A2ui { message, .. }) = self.events.recv().await {
                    if let Some(id) = message
                        .pointer("/createSurface/surfaceId")
                        .and_then(Value::as_str)
                    {
                        return id.to_string();
                    }
                }
            }
        })
        .await
        .expect("a surface was raised")
    }

    async fn idle(&self) {
        tokio::time::timeout(Duration::from_secs(20), self.agent.wait_idle())
            .await
            .expect("agent finished");
    }

    fn tool_items(&self) -> Vec<(String, ToolStatus)> {
        self.agent
            .emitter()
            .items()
            .into_iter()
            .filter_map(|i| {
                if let TranscriptItem::ToolCall(t) = i {
                    Some((t.tool_name, t.status))
                } else {
                    None
                }
            })
            .collect()
    }

    fn final_text(&self) -> String {
        self.agent
            .emitter()
            .items()
            .into_iter()
            .rev()
            .find_map(|i| {
                if let TranscriptItem::AssistantMessage(a) = i {
                    Some(a.text)
                } else {
                    None
                }
            })
            .unwrap_or_default()
    }
}

#[tokio::test]
async fn agt_001_core_tools_write_read_edit_and_session_is_pi_jsonl() {
    let h = harness(
        vec![
            ScriptedTurn::call(
                "write",
                json!({"path": "hello.txt", "content": "hello world\n"}),
            ),
            ScriptedTurn::call(
                "edit",
                json!({"path": "hello.txt", "edits": [{"oldText": "world", "newText": "agent"}]}),
            ),
            ScriptedTurn::call("read", json!({"path": "hello.txt"})),
            ScriptedTurn::text("Done: hello.txt says hello agent."),
        ],
        PermissionMode::Ask,
        |_| {},
    );
    assert_eq!(
        h.agent.prompt("create hello.txt"),
        PromptDisposition::Started
    );
    h.idle().await;
    assert_eq!(
        std::fs::read_to_string(h.ws().join("hello.txt")).unwrap(),
        "hello agent\n"
    );
    assert_eq!(
        h.tool_items()
            .iter()
            .map(|(n, s)| (n.as_str(), *s))
            .collect::<Vec<_>>(),
        vec![
            ("write", ToolStatus::Succeeded),
            ("edit", ToolStatus::Succeeded),
            ("read", ToolStatus::Succeeded)
        ]
    );
    assert_eq!(h.final_text(), "Done: hello.txt says hello agent.");

    // The model saw only the four core tools and a short system prompt.
    let reqs = h.provider.requests.lock().unwrap();
    let names: Vec<&str> = reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["read", "write", "edit", "bash"]);
    assert!(
        reqs[3]
            .messages
            .iter()
            .any(|m| m.text().contains("hello agent")),
        "read result reached the model"
    );

    // AGT-003: reopen the JSONL and rebuild the same context.
    let info = h.agent.info();
    let reopened = SessionFile::open(std::path::Path::new(&info.session_file)).unwrap();
    assert_eq!(reopened.context_messages().len(), 8);
    assert_eq!(info.title, "create hello.txt");
}

#[tokio::test]
async fn agt_020_bash_asks_through_a2ui_and_remembers_always_allow() {
    let mut h = harness(
        vec![
            ScriptedTurn::call("bash", json!({"command": "echo first"})),
            ScriptedTurn::call("bash", json!({"command": "echo first"})),
            ScriptedTurn::text("ok"),
        ],
        PermissionMode::Ask,
        |_| {},
    );
    h.agent.prompt("run it twice");
    let sid = h.next_surface().await;
    assert!(sid.starts_with("approve-"));
    assert_eq!(h.agent.emitter().state(), SessionState::WaitingOnUser);
    assert!(
        !h.agent.snapshot().open_surfaces.is_empty(),
        "open surfaces replay for late Shells"
    );
    assert!(h.agent.answer(&sid, "approve", json!({"always": true})));
    h.idle().await;
    // Second identical command ran without asking.
    let tools = h.tool_items();
    assert_eq!(tools.len(), 2);
    assert!(
        tools.iter().all(|(_, s)| *s == ToolStatus::Succeeded),
        "{tools:?}"
    );
    let reqs = h.provider.requests.lock().unwrap();
    assert!(reqs[1].messages.last().unwrap().text().contains("first"));
}

#[tokio::test]
async fn agt_021_destructive_command_denied_then_reported_to_model() {
    let mut h = harness(
        vec![
            ScriptedTurn::call("bash", json!({"command": "rm -rf build"})),
            ScriptedTurn::text("I will not delete it."),
        ],
        PermissionMode::SandboxedAuto,
        |_| {},
    );
    std::fs::create_dir_all(h.ws().join("build")).unwrap();
    h.agent.prompt("clean");
    let sid = h.next_surface().await;
    h.agent.answer(&sid, "deny", json!({}));
    h.idle().await;
    assert!(h.ws().join("build").exists());
    assert_eq!(h.tool_items()[0].1, ToolStatus::Denied);
    let reqs = h.provider.requests.lock().unwrap();
    assert!(reqs[1].messages.last().unwrap().text().contains("denied"));
}

#[tokio::test]
async fn read_only_mode_denies_writes_without_asking() {
    let h = harness(
        vec![
            ScriptedTurn::call("write", json!({"path": "x", "content": "y"})),
            ScriptedTurn::text("blocked"),
        ],
        PermissionMode::ReadOnly,
        |_| {},
    );
    h.agent.prompt("write x");
    h.idle().await;
    assert!(!h.ws().join("x").exists());
    assert_eq!(h.tool_items()[0].1, ToolStatus::Denied);
}

#[tokio::test]
async fn agt_006_steering_is_read_at_the_next_turn_and_follow_ups_queue() {
    let mut h = harness(
        vec![
            ScriptedTurn::call("bash", json!({"command": "echo hi"})),
            ScriptedTurn::text("first done"),
            ScriptedTurn::text("follow-up done"),
        ],
        PermissionMode::Ask,
        |_| {},
    );
    h.agent.prompt("start");
    let sid = h.next_surface().await;
    // While the agent waits on approval: steer and queue a follow-up.
    h.agent.steer("also mention the date");
    assert_eq!(h.agent.prompt("then summarize"), PromptDisposition::Queued);
    h.agent.answer(&sid, "approve", json!({}));
    h.idle().await;
    let reqs = h.provider.requests.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    let second: Vec<String> = reqs[1].messages.iter().map(|m| m.text()).collect();
    assert_eq!(
        second.last().unwrap(),
        "also mention the date",
        "steering delivered after the tool call, before the next model call"
    );
    assert_eq!(reqs[2].messages.last().unwrap().text(), "then summarize");
    assert_eq!(h.final_text(), "follow-up done");
}

#[tokio::test]
async fn agt_009_budget_pauses_and_asks() {
    let mut turn = ScriptedTurn::call("read", json!({"path": "missing"}));
    turn.input_tokens = 600;
    turn.output_tokens = 500;
    let mut h = harness(
        vec![turn, ScriptedTurn::text("never")],
        PermissionMode::Unrestricted,
        |c| c.token_budget = Some(1000),
    );
    h.agent.prompt("go");
    let sid = h.next_surface().await;
    assert!(sid.starts_with("budget-"));
    assert_eq!(h.agent.emitter().state(), SessionState::WaitingOnUser);
    h.agent.answer(&sid, "deny", json!({}));
    h.idle().await;
    assert_eq!(
        h.provider.request_count(),
        1,
        "no further model calls after the user stops at the budget"
    );
    assert_eq!(h.agent.info().usage.output_tokens, 500);
}

#[tokio::test]
async fn tok_001_slow_bash_marks_lane_waiting_on_job() {
    let mut h = harness(
        vec![
            ScriptedTurn::call("bash", json!({"command": "sleep 0.6; echo built"})),
            ScriptedTurn::text("built"),
        ],
        PermissionMode::Unrestricted,
        |_| {},
    );
    h.agent.prompt("build");
    let mut saw_wait = false;
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        while let Ok(e) = h.events.recv().await {
            if let AgentEvent::Session(SessionEvent::StateChanged(s)) = e {
                if s.state == SessionState::WaitingOnJob {
                    saw_wait = true;
                }
                if s.state == SessionState::Idle {
                    break;
                }
            }
        }
    })
    .await;
    assert!(saw_wait, "lane reported WaitingOnJob");
    let reqs = h.provider.requests.lock().unwrap();
    assert!(
        reqs[1].messages.last().unwrap().text().contains("built"),
        "job output arrives as the bash result"
    );
}

#[tokio::test]
async fn skl_004_skill_invocation_loads_body_and_enables_capabilities() {
    let h = harness(
        vec![ScriptedTurn::text("asked")],
        PermissionMode::Ask,
        |c| {
            let dir = c.cwd.join(".agents/skills/grill-me");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), "---\nname: grill-me\ndescription: Interview the user.\nrequires: [ask]\n---\nAsk one question at a time.\n").unwrap();
            let d = core_skills::discover(&core_skills::search_dirs(&c.cwd, None, None));
            c.skills = d.skills;
        },
    );
    let base = h.provider.requests.lock().unwrap().len();
    assert_eq!(base, 0);
    h.agent.prompt("/grill-me my plan");
    h.idle().await;
    let reqs = h.provider.requests.lock().unwrap();
    let r = &reqs[0];
    assert!(r.messages[0].text().contains("Ask one question at a time."));
    assert!(r.messages[0].text().ends_with("my plan"));
    assert!(
        r.tools.iter().any(|t| t.name == "ask_choice"),
        "ask capability enabled by the skill"
    );
    assert!(
        r.system.contains("grill-me: Interview the user."),
        "skill listed in the system prompt"
    );
}

#[tokio::test]
async fn a2u_001_ask_choice_round_trip() {
    let mut h = harness(
        vec![
            ScriptedTurn::call(
                "ask_choice",
                json!({"question": "Which DB?", "options": [{"label": "SQLite", "value": "sqlite"}, {"label": "Postgres", "value": "pg"}], "recommended": "sqlite"}),
            ),
            ScriptedTurn::text("Using SQLite."),
        ],
        PermissionMode::Ask,
        |c| c.capabilities = vec![Capability::Ask],
    );
    h.agent.prompt("set up storage");
    let sid = h.next_surface().await;
    h.agent
        .answer(&sid, "submit", json!({"choice": ["sqlite"], "other": ""}));
    h.idle().await;
    let reqs = h.provider.requests.lock().unwrap();
    let answer = reqs[1].messages.last().unwrap().text();
    assert!(
        answer.contains("sqlite") && answer.contains("submit"),
        "{answer}"
    );
    let entries = std::fs::read_to_string(h.agent.info().session_file).unwrap();
    assert!(
        entries.contains("\"customType\":\"a2ui\""),
        "answered surface stored in the session (A2U-021)"
    );
}

#[tokio::test]
async fn edt_002_agent_edit_conflicts_with_unsaved_user_change() {
    let mut h = harness(
        vec![
            ScriptedTurn::call("read", json!({"path": "a.txt"})),
            // A command that needs approval gives the user time to type.
            ScriptedTurn::call("bash", json!({"command": "echo checking"})),
            ScriptedTurn::call(
                "edit",
                json!({"path": "a.txt", "edits": [{"oldText": "one", "newText": "ONE"}]}),
            ),
            ScriptedTurn::call("read", json!({"path": "a.txt"})),
            ScriptedTurn::call(
                "edit",
                json!({"path": "a.txt", "edits": [{"oldText": "uno", "newText": "UNO"}]}),
            ),
            ScriptedTurn::text("done"),
        ],
        PermissionMode::Ask,
        |_| {},
    );
    let file = h.ws().join("a.txt");
    std::fs::write(&file, "one two\n").unwrap();
    let (_, v0) = h.files.open(&file).unwrap();
    h.agent.prompt("edit");
    let sid = h.next_surface().await;
    // The user changes the same word in the open buffer without saving.
    h.files
        .user_edit(
            &file,
            v0,
            core_ide::buffer::Edit {
                start: 0,
                end: 3,
                text: "uno".into(),
            },
        )
        .unwrap();
    h.agent.answer(&sid, "approve", json!({}));
    h.idle().await;
    let reqs = h.provider.requests.lock().unwrap();
    let conflict = reqs[3].messages.last().unwrap().text();
    assert!(
        conflict.contains("re-read"),
        "edit over the user's change fails: {conflict}"
    );
    assert!(
        reqs[4].messages.last().unwrap().text().contains("uno two"),
        "agent reads the live buffer, not the file on disk"
    );
    let live = h.files.read(&file, "check").unwrap().text;
    assert_eq!(live, "UNO two\n");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "one two\n",
        "the user's unsaved buffer is not written behind their back"
    );
}

#[tokio::test]
async fn unknown_tool_is_reported_not_fatal() {
    let h = harness(
        vec![
            ScriptedTurn::call("teleport", json!({})),
            ScriptedTurn::text("sorry"),
        ],
        PermissionMode::Ask,
        |_| {},
    );
    h.agent.prompt("go");
    h.idle().await;
    assert_eq!(h.tool_items()[0].1, ToolStatus::Failed);
    assert_eq!(h.final_text(), "sorry");
}
