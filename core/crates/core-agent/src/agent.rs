//! The agent loop (Pi's loop, ported): prompt → model turn → tool calls →
//! repeat until the model stops, with steering and follow-up queues
//! (`AGT-006`), compaction (`AGT-004`), budgets (`AGT-009`), checkpoints
//! (`EDT-003`) and turn-boundary slot sharing (`TOK-020`).

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use core_a2ui::SurfaceStore;
use core_ai::message::{Message, ToolCall, Usage};
use core_ai::provider::{ChatRequest, DeltaSink, ProviderError, collect};
use core_ai::router::{Role, Router};
use core_ide::checkpoint::Checkpoints;
use core_ide::files::LiveFiles;
use core_protocol::{
    NoticeLevel, PermissionMode as WireMode, PromptDisposition, SessionInfo, SessionSnapshot,
    SessionState, ToolStatus, UsageInfo,
};
use core_sched::catalog::{DEFAULT_WAIT_THRESHOLD, LongRunningCatalog};
use core_sched::jobs::JobRunner;
use core_sched::shell::ShellKind;
use core_sched::slots::{InferenceSlots, Priority};
use core_security::command::classify_command;
use core_security::permission::{PermissionMode, PermissionPolicy, PolicyContext};
use core_skills::Skill;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::compaction::{Compactor, DEFAULT_THRESHOLD, DefaultCompactor, should_compact};
use crate::events::Emitter;
use crate::interact::Interaction;
use crate::prompt;
use crate::session::SessionFile;
use crate::tools::{Capability, ToolContext, ToolRegistry};

#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub cwd: PathBuf,
    pub role: Role,
    /// Context window used for compaction when the model does not declare one.
    pub context_window: u32,
    pub compaction_threshold: f32,
    /// `AGT-009`. `None` means unlimited.
    pub token_budget: Option<u64>,
    pub cost_budget_usd: Option<f64>,
    pub priority: Priority,
    /// A background TokenMaxxing lane (`TOK-011`, `TOK-012`).
    pub background: bool,
    pub wait_threshold: Duration,
    pub capabilities: Vec<Capability>,
    pub shell: ShellKind,
    /// Directory holding global AGENTS.md / CLAUDE.md (`AGT-005`).
    pub global_config_dir: Option<PathBuf>,
    pub skills: BTreeMap<String, Skill>,
    pub skill_description_budget: usize,
    /// Record per-turn checkpoints when the workspace is a git repository.
    pub checkpoints: bool,
}

impl AgentConfig {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            role: Role::Coder,
            context_window: 32_768,
            compaction_threshold: DEFAULT_THRESHOLD,
            token_budget: None,
            cost_budget_usd: None,
            priority: Priority::Foreground,
            background: false,
            wait_threshold: DEFAULT_WAIT_THRESHOLD,
            capabilities: Vec::new(),
            shell: ShellKind::detect(),
            global_config_dir: None,
            skills: BTreeMap::new(),
            skill_description_budget: core_skills::DEFAULT_DESCRIPTION_BUDGET,
            checkpoints: true,
        }
    }
}

pub struct AgentDeps {
    pub router: Arc<Router>,
    pub files: LiveFiles,
    pub jobs: JobRunner,
    pub slots: InferenceSlots,
    pub catalog: Arc<Mutex<LongRunningCatalog>>,
    pub compactor: Arc<dyn Compactor>,
    pub surfaces: SurfaceStore,
}

impl AgentDeps {
    pub fn new(router: Arc<Router>) -> Self {
        Self {
            router,
            files: LiveFiles::new(),
            jobs: JobRunner::default(),
            slots: InferenceSlots::new(1, None),
            catalog: Arc::new(Mutex::new(LongRunningCatalog::default())),
            compactor: Arc::new(DefaultCompactor::default()),
            surfaces: SurfaceStore::default(),
        }
    }
}

struct Inner {
    cfg: AgentConfig,
    deps: AgentDeps,
    session: Arc<Mutex<SessionFile>>,
    session_id: String,
    emitter: Emitter,
    interaction: Arc<Interaction>,
    tools: Mutex<ToolRegistry>,
    permissions: Arc<Mutex<PermissionPolicy>>,
    steering: Mutex<VecDeque<String>>,
    follow_ups: Mutex<VecDeque<String>>,
    run: Mutex<Option<CancellationToken>>,
    usage: Mutex<Usage>,
    budget: Mutex<Option<u64>>,
    context_files: Vec<PathBuf>,
    prompt_extra: String,
    title: Mutex<String>,
    turn: AtomicU64,
    untrusted: AtomicBool,
    cloud: AtomicBool,
    last_model: Mutex<Option<(String, String)>>,
}

#[derive(Clone)]
pub struct Agent {
    inner: Arc<Inner>,
}

pub fn wire_mode(m: PermissionMode) -> WireMode {
    match m {
        PermissionMode::ReadOnly => WireMode::ReadOnly,
        PermissionMode::Ask => WireMode::Ask,
        PermissionMode::SandboxedAuto => WireMode::SandboxedAuto,
        PermissionMode::Unrestricted => WireMode::Unrestricted,
    }
}

pub fn core_mode(m: WireMode) -> PermissionMode {
    match m {
        WireMode::ReadOnly => PermissionMode::ReadOnly,
        WireMode::Ask => PermissionMode::Ask,
        WireMode::SandboxedAuto => PermissionMode::SandboxedAuto,
        WireMode::Unrestricted => PermissionMode::Unrestricted,
    }
}

struct Sink<'a> {
    emitter: &'a Emitter,
    item: &'a str,
}

impl DeltaSink for Sink<'_> {
    fn text(&mut self, d: &str) {
        self.emitter.text_delta(self.item, d);
    }
    fn thinking(&mut self, d: &str) {
        self.emitter.thinking_delta(self.item, d);
    }
}

enum TurnEnd {
    ToolsRan,
    Stopped,
}

impl Agent {
    pub fn new(
        mut cfg: AgentConfig,
        deps: AgentDeps,
        mut permissions: PermissionPolicy,
        session: SessionFile,
    ) -> Self {
        if cfg.background {
            // TOK-012: background lanes run in Sandboxed auto mode at most.
            if matches!(
                permissions.mode,
                PermissionMode::Unrestricted | PermissionMode::Ask
            ) {
                permissions.mode = PermissionMode::SandboxedAuto;
            }
        }
        let mut tools = ToolRegistry::new();
        for c in &cfg.capabilities {
            tools.enable(*c);
        }
        let files = prompt::load_context_files(cfg.global_config_dir.as_deref(), &cfg.cwd);
        let context_files = files.iter().map(|(p, _)| p.clone()).collect();
        let (skills_block, omitted) =
            core_skills::catalog_prompt(&cfg.skills, cfg.skill_description_budget);
        if !omitted.is_empty() {
            tracing::info!(
                ?omitted,
                "skill descriptions left out to stay within the budget (SKL-002)"
            );
        }
        let prompt_extra = format!("{}{}", prompt::context_block(&files), skills_block);
        let session_id = session.id.clone();
        let session = Arc::new(Mutex::new(session));
        let emitter = Emitter::new();
        let interaction = Arc::new(Interaction::new(
            emitter.clone(),
            session.clone(),
            deps.surfaces.clone(),
            cfg.background,
        ));
        cfg.capabilities = tools.enabled().iter().copied().collect();
        let budget = cfg.token_budget;
        let restored: Vec<Message> = session.lock().unwrap().context_messages();
        let agent = Self {
            inner: Arc::new(Inner {
                cfg,
                deps,
                session,
                session_id,
                emitter,
                interaction,
                tools: Mutex::new(tools),
                permissions: Arc::new(Mutex::new(permissions)),
                steering: Mutex::default(),
                follow_ups: Mutex::default(),
                run: Mutex::new(None),
                usage: Mutex::default(),
                budget: Mutex::new(budget),
                context_files,
                prompt_extra,
                title: Mutex::new(String::new()),
                turn: AtomicU64::new(0),
                untrusted: AtomicBool::new(false),
                cloud: AtomicBool::new(false),
                last_model: Mutex::new(None),
            }),
        };
        agent.replay_transcript(&restored);
        agent
    }

    /// Rebuild the rendered transcript from a reopened session (`NFR-022`).
    fn replay_transcript(&self, messages: &[Message]) {
        let e = &self.inner.emitter;
        for m in messages {
            match m {
                Message::User(u) => {
                    if self.inner.title.lock().unwrap().is_empty() {
                        *self.inner.title.lock().unwrap() = title_from(&u.content.as_text());
                    }
                    e.user_message(&u.content.as_text());
                }
                Message::Assistant(a) => {
                    let id = e.assistant_started(&a.model);
                    if !a.text().is_empty() {
                        e.text_delta(&id, &a.text());
                    }
                    for c in a.tool_calls() {
                        let t = e.tool_started(&c.name, &c.arguments, None);
                        e.tool_status(&t, ToolStatus::Succeeded, None);
                    }
                }
                Message::ToolResult(_) => {}
            }
        }
    }

    pub fn id(&self) -> &str {
        &self.inner.session_id
    }

    pub fn emitter(&self) -> &Emitter {
        &self.inner.emitter
    }

    pub fn is_running(&self) -> bool {
        self.inner.run.lock().unwrap().is_some()
    }

    pub fn model_label(&self) -> String {
        if let Some((_, m)) = self.inner.last_model.lock().unwrap().clone() {
            return m;
        }
        self.inner
            .deps
            .router
            .candidates(self.inner.cfg.role)
            .first()
            .map(|s| s.model.model.clone())
            .unwrap_or_else(|| "unconfigured".into())
    }

    pub fn info(&self) -> SessionInfo {
        let u = self.inner.usage.lock().unwrap();
        let s = self.inner.session.lock().unwrap();
        let title = self.inner.title.lock().unwrap().clone();
        SessionInfo {
            session_id: self.inner.session_id.clone(),
            title: if title.is_empty() {
                "New session".into()
            } else {
                title
            },
            cwd: self.inner.cfg.cwd.to_string_lossy().into_owned(),
            state: self.inner.emitter.state(),
            permission_mode: wire_mode(self.inner.permissions.lock().unwrap().mode),
            model: self.model_label(),
            session_file: s.path().to_string_lossy().into_owned(),
            context_files: self
                .inner
                .context_files
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            usage: usage_info(&u, *self.inner.budget.lock().unwrap()),
        }
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            info: self.info(),
            items: self.inner.emitter.items(),
            open_surfaces: self.inner.interaction.open_surfaces(),
        }
    }

    pub fn set_mode(&self, mode: PermissionMode) {
        let mode = if self.inner.cfg.background
            && matches!(mode, PermissionMode::Unrestricted | PermissionMode::Ask)
        {
            PermissionMode::SandboxedAuto
        } else {
            mode
        };
        self.inner.permissions.lock().unwrap().mode = mode;
    }

    /// Send a prompt. If a run is in progress it becomes a follow-up.
    pub fn prompt(&self, text: &str) -> PromptDisposition {
        let mut run = self.inner.run.lock().unwrap();
        if run.is_some() {
            self.inner.follow_ups.lock().unwrap().push_back(text.into());
            return PromptDisposition::Queued;
        }
        let cancel = CancellationToken::new();
        *run = Some(cancel.clone());
        drop(run);
        let inner = self.inner.clone();
        let text = text.to_string();
        tokio::spawn(async move { run_loop(inner, text, cancel).await });
        PromptDisposition::Started
    }

    /// `AGT-006`: read at the next turn, after the current tool calls.
    pub fn steer(&self, text: &str) {
        if self.is_running() {
            self.inner.steering.lock().unwrap().push_back(text.into());
        } else {
            self.prompt(text);
        }
    }

    /// `AGT-006`: delivered when the agent would otherwise stop.
    pub fn follow_up(&self, text: &str) {
        if self.is_running() {
            self.inner.follow_ups.lock().unwrap().push_back(text.into());
        } else {
            self.prompt(text);
        }
    }

    pub fn abort(&self) {
        if let Some(c) = self.inner.run.lock().unwrap().as_ref() {
            c.cancel();
        }
        self.inner.follow_ups.lock().unwrap().clear();
        self.inner.steering.lock().unwrap().clear();
    }

    pub fn answer(&self, surface_id: &str, action: &str, context: Value) -> bool {
        self.inner.interaction.answer(surface_id, action, context)
    }

    /// Wait until the agent is idle (tests and the CLI).
    pub async fn wait_idle(&self) {
        loop {
            if !self.is_running() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn title_from(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() > 60 {
        format!("{}…", line.chars().take(59).collect::<String>())
    } else {
        line.to_string()
    }
}

fn usage_info(u: &Usage, budget: Option<u64>) -> UsageInfo {
    UsageInfo {
        input_tokens: u.input,
        output_tokens: u.output,
        cost_usd: u.cost.total,
        token_budget: budget,
    }
}

async fn run_loop(inner: Arc<Inner>, first: String, cancel: CancellationToken) {
    inner.emitter.state_changed(SessionState::Running, None);
    let mut pending = Some(first);
    'outer: loop {
        if let Some(text) = pending.take() {
            add_user(&inner, &text);
        }
        loop {
            if cancel.is_cancelled() {
                break 'outer;
            }
            let steer: Vec<String> = inner.steering.lock().unwrap().drain(..).collect();
            for s in steer {
                add_user(&inner, &s);
            }
            maybe_compact(&inner, &cancel).await;
            match turn(&inner, &cancel).await {
                Ok(TurnEnd::ToolsRan) => {}
                Ok(TurnEnd::Stopped) => break,
                Err(ProviderError::Cancelled) => {
                    inner.emitter.notice(NoticeLevel::Info, "Stopped.");
                    break 'outer;
                }
                Err(e) => {
                    inner
                        .emitter
                        .notice(NoticeLevel::Error, &format!("Model request failed: {e}"));
                    let _ = inner.session.lock().unwrap().sync();
                    let mut run = inner.run.lock().unwrap();
                    *run = None;
                    drop(run);
                    inner
                        .emitter
                        .state_changed(SessionState::Error, Some(e.to_string()));
                    return;
                }
            }
            if !check_budget(&inner, &cancel).await {
                break 'outer;
            }
            if !inner.steering.lock().unwrap().is_empty() {
                continue;
            }
        }
        // Only stop when no follow-up arrived meanwhile.
        let mut run = inner.run.lock().unwrap();
        if let Some(f) = inner.follow_ups.lock().unwrap().pop_front() {
            drop(run);
            pending = Some(f);
            continue;
        }
        *run = None;
        drop(run);
        let _ = inner.session.lock().unwrap().sync();
        inner.emitter.state_changed(SessionState::Idle, None);
        return;
    }
    let _ = inner.session.lock().unwrap().sync();
    *inner.run.lock().unwrap() = None;
    inner.emitter.state_changed(SessionState::Idle, None);
}

/// Append a user message, expanding `/skill` invocations (`SKL-003`, `SKL-004`).
fn add_user(inner: &Inner, text: &str) {
    inner.untrusted.store(false, Ordering::SeqCst);
    let mut content = text.to_string();
    if let Some((name, args)) = core_skills::parse_invocation(text) {
        if let Some(skill) = inner.cfg.skills.get(&name) {
            match core_skills::load_body(skill, &args) {
                Ok(body) => {
                    content = body;
                    let mut tools = inner.tools.lock().unwrap();
                    for r in &skill.requires {
                        if let Some(c) = Capability::parse(r) {
                            tools.enable(c);
                        }
                    }
                }
                Err(e) => inner.emitter.notice(
                    NoticeLevel::Warning,
                    &format!("Could not load skill {name}: {e}"),
                ),
            }
        }
    }
    {
        let mut title = inner.title.lock().unwrap();
        if title.is_empty() {
            *title = title_from(text);
            let _ = inner.session.lock().unwrap().set_name(&title);
        }
    }
    inner.emitter.user_message(text);
    let _ = inner
        .session
        .lock()
        .unwrap()
        .append_message(&Message::user(content));
}

fn system_prompt(inner: &Inner) -> String {
    let names: Vec<String> = inner
        .tools
        .lock()
        .unwrap()
        .specs()
        .into_iter()
        .map(|s| s.name)
        .collect();
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    format!(
        "{}{}",
        prompt::base_system_prompt(&inner.cfg.cwd, inner.cfg.shell, &names, &date),
        inner.prompt_extra
    )
}

fn window(inner: &Inner) -> u32 {
    inner
        .deps
        .router
        .candidates(inner.cfg.role)
        .first()
        .and_then(|s| s.model.context_window)
        .unwrap_or(inner.cfg.context_window)
}

async fn maybe_compact(inner: &Inner, cancel: &CancellationToken) {
    let entries = inner.session.lock().unwrap().context_entries();
    let (ids, msgs): (Vec<Option<String>>, Vec<Message>) = entries.into_iter().unzip();
    let w = window(inner);
    if !should_compact(&msgs, w, inner.cfg.compaction_threshold) {
        return;
    }
    compact_messages(inner, &ids, &msgs, w, cancel).await;
}

async fn compact_messages(
    inner: &Inner,
    ids: &[Option<String>],
    msgs: &[Message],
    window: u32,
    cancel: &CancellationToken,
) {
    let Some(plan) = inner.deps.compactor.plan(msgs, ids, window) else {
        return;
    };
    let Some(first_kept) = ids[plan.keep_from].clone() else {
        return;
    };
    inner.emitter.notice(
        NoticeLevel::Info,
        "Compacting the conversation to fit the context window…",
    );
    match inner
        .deps
        .compactor
        .summarize(&msgs[..plan.keep_from], &inner.deps.router, cancel)
        .await
    {
        Ok(summary) => {
            let _ = inner.session.lock().unwrap().append_compaction(
                &summary,
                &first_kept,
                plan.tokens_before,
            );
        }
        Err(e) => inner
            .emitter
            .notice(NoticeLevel::Warning, &format!("Compaction failed: {e}")),
    }
}

async fn turn(inner: &Arc<Inner>, cancel: &CancellationToken) -> Result<TurnEnd, ProviderError> {
    let request = ChatRequest {
        system: system_prompt(inner),
        messages: inner.session.lock().unwrap().context_messages(),
        tools: inner.tools.lock().unwrap().specs(),
        context_window: Some(window(inner)),
        ..Default::default()
    };
    // TOK-020: hold the inference slot for exactly one generation.
    let slot = tokio::select! {
        s = inner.deps.slots.acquire(&inner.session_id, inner.cfg.priority) => s,
        _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
    };
    let (stream, sel) = inner
        .deps
        .router
        .stream(inner.cfg.role, request, cancel.clone())
        .await?;
    inner
        .cloud
        .store(sel.provider.kind().is_cloud(), Ordering::SeqCst);
    let model_key = (sel.provider.id().to_string(), sel.model.model.clone());
    if inner.last_model.lock().unwrap().as_ref() != Some(&model_key) {
        let _ = inner
            .session
            .lock()
            .unwrap()
            .append_model_change(&model_key.0, &model_key.1);
        *inner.last_model.lock().unwrap() = Some(model_key);
    }
    let item = inner.emitter.assistant_started(&sel.model.model);
    let mut sink = Sink {
        emitter: &inner.emitter,
        item: &item,
    };
    let msg = collect(
        sel.provider.as_ref(),
        &sel.model.model,
        stream,
        &mut sink,
        cancel,
    )
    .await;
    drop(slot);
    let msg = msg?;
    {
        let mut u = inner.usage.lock().unwrap();
        u.add(&msg.usage);
        inner
            .emitter
            .usage_update(usage_info(&u, *inner.budget.lock().unwrap()));
    }
    inner
        .session
        .lock()
        .unwrap()
        .append_message(&Message::Assistant(msg.clone()))
        .map_err(|e| ProviderError::Decode(e.to_string()))?;
    let calls = msg.tool_calls();
    if calls.is_empty() {
        return Ok(TurnEnd::Stopped);
    }
    let mut changed = false;
    for call in calls {
        if cancel.is_cancelled() {
            // Keep the transcript well-formed: every call gets a result.
            let _ = inner
                .session
                .lock()
                .unwrap()
                .append_message(&Message::tool_result(&call, "Cancelled by the user.", true));
            continue;
        }
        let (result, did_change) = execute_tool(inner, &call, cancel).await;
        changed |= did_change;
        let _ = inner.session.lock().unwrap().append_message(&result);
    }
    let n = inner.turn.fetch_add(1, Ordering::SeqCst) + 1;
    if changed && inner.cfg.checkpoints {
        let cwd = inner.cfg.cwd.clone();
        let sid = inner.session_id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let cps = Checkpoints::new(&cwd);
            if cps.is_repo() {
                if let Err(e) = cps.create(&sid, n, &format!("checkpoint {sid} turn {n}")) {
                    tracing::warn!(error = %e, "checkpoint failed");
                }
            }
        })
        .await;
    }
    Ok(TurnEnd::ToolsRan)
}

async fn execute_tool(
    inner: &Arc<Inner>,
    call: &ToolCall,
    cancel: &CancellationToken,
) -> (Message, bool) {
    let risk = (call.name == "bash")
        .then(|| {
            call.arguments
                .get("command")
                .and_then(Value::as_str)
                .map(|c| classify_command(c).risk())
        })
        .flatten();
    let risk_str = risk
        .and_then(|r| serde_json::to_value(r).ok())
        .and_then(|v| v.as_str().map(str::to_string));
    let item = inner
        .emitter
        .tool_started(&call.name, &call.arguments, risk_str.as_deref());
    let tool = inner.tools.lock().unwrap().get(&call.name);
    let Some(tool) = tool else {
        let text = format!(
            "Unknown tool '{}'. Available: {}",
            call.name,
            inner
                .tools
                .lock()
                .unwrap()
                .specs()
                .iter()
                .map(|s| s.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        );
        inner
            .emitter
            .tool_status(&item, ToolStatus::Failed, Some(text.clone()));
        return (Message::tool_result(call, text, true), false);
    };
    let mut policy_ctx = PolicyContext::new(&inner.cfg.cwd);
    policy_ctx.untrusted_in_turn = inner.untrusted.load(Ordering::SeqCst);
    policy_ctx.cloud_provider_active = inner.cloud.load(Ordering::SeqCst);
    policy_ctx.background_lane = inner.cfg.background;
    let ctx = ToolContext {
        cwd: inner.cfg.cwd.clone(),
        session_id: inner.session_id.clone(),
        item_id: item.clone(),
        files: inner.deps.files.clone(),
        jobs: inner.deps.jobs.clone(),
        shell: inner.cfg.shell,
        cancel: cancel.clone(),
        interaction: inner.interaction.clone(),
        emitter: inner.emitter.clone(),
        permissions: inner.permissions.clone(),
        policy_ctx,
        catalog: inner.deps.catalog.clone(),
        wait_threshold: inner.cfg.wait_threshold,
    };
    let out = tool.run(call.arguments.clone(), &ctx).await;
    if out.untrusted {
        inner.untrusted.store(true, Ordering::SeqCst);
    }
    let status = if out.text.starts_with("Denied by") || out.text.starts_with("The user denied") {
        ToolStatus::Denied
    } else if out.is_error {
        ToolStatus::Failed
    } else {
        ToolStatus::Succeeded
    };
    let preview: String = out.text.chars().take(8000).collect();
    inner.emitter.tool_status(&item, status, Some(preview));
    (
        Message::tool_result(call, out.text, out.is_error),
        out.changed_files,
    )
}

/// `AGT-009`: pause at the budget and ask whether to continue.
async fn check_budget(inner: &Arc<Inner>, cancel: &CancellationToken) -> bool {
    let used = {
        let u = inner.usage.lock().unwrap();
        (u.input + u.output, u.cost.total)
    };
    let token_limit = *inner.budget.lock().unwrap();
    let over_tokens = token_limit.is_some_and(|b| used.0 >= b);
    let over_cost = inner.cfg.cost_budget_usd.is_some_and(|b| used.1 >= b);
    if !over_tokens && !over_cost {
        return true;
    }
    inner
        .emitter
        .state_changed(SessionState::PausedBudget, None);
    let sid = inner.interaction.next_surface_id("budget");
    let detail = match token_limit {
        Some(b) if over_tokens => format!(
            "This session used {} of its {} token budget. Allow another {} tokens?",
            used.0,
            b,
            inner.cfg.token_budget.unwrap_or(b)
        ),
        _ => format!(
            "This session spent ${:.2}, its cost budget. Continue?",
            used.1
        ),
    };
    let msgs = core_a2ui::helpers::approve_action(&sid, "Budget reached", &detail);
    let answer = inner.interaction.ask(&sid, msgs, cancel).await;
    match answer {
        Ok(a) if a.action == "approve" => {
            if over_tokens {
                let step = inner.cfg.token_budget.unwrap_or(0);
                let mut b = inner.budget.lock().unwrap();
                *b = b.map(|v| v + step);
            }
            inner.emitter.state_changed(SessionState::Running, None);
            true
        }
        _ => {
            inner
                .emitter
                .notice(NoticeLevel::Warning, "Stopped at the session budget.");
            false
        }
    }
}

/// Compact now, on demand (`AGT-004`).
pub async fn compact_now(agent: &Agent) {
    let inner = &agent.inner;
    let entries = inner.session.lock().unwrap().context_entries();
    let (ids, msgs): (Vec<Option<String>>, Vec<Message>) = entries.into_iter().unzip();
    compact_messages(inner, &ids, &msgs, window(inner), &CancellationToken::new()).await;
}
