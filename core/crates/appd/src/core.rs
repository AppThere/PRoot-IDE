//! The Core: many concurrent agent sessions in one process (ARC-005), shared
//! buffers, jobs and inference slots, and the Shell-protocol request handler.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use core_a2ui::surface::SurfaceStore;
use core_agent::session::SessionFile;
use core_agent::tools::Capability;
use core_agent::{Agent, AgentConfig, AgentDeps, AgentEvent};
use core_ai::router::{ModelRef, Role, Router};
use core_ide::files::{FileError, LiveFiles};
use core_protocol::rpc::{Message, RpcError, codes};
use core_protocol::{
    A2uiActionParams, A2uiMessageParams, Ack, FsEntry, FsListResult, FsReadResult, HelloParams,
    HelloResult, ModelInfo, ModelListResult, PROTOCOL_VERSION, PathParams, PromptResult,
    SessionCreateParams, SessionEventParams, SessionInfo, SessionListResult, SessionRef,
    SessionTextParams, SetPermissionModeParams, methods, notifications,
};
use core_sched::catalog::LongRunningCatalog;
use core_sched::jobs::JobRunner;
use core_sched::slots::InferenceSlots;
use core_security::permission::PermissionPolicy;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

use crate::config::{Config, Paths};

/// Notifications buffered per connection before a slow Shell starts missing
/// events (it can resynchronise with `session.get`).
const NOTIFY_BUFFER: usize = 4096;

pub use core_a2ui::catalog::IDE_CATALOG_ID as IDE_CATALOG;

struct Inner {
    paths: Paths,
    config: Config,
    router: Arc<Router>,
    files: LiveFiles,
    jobs: JobRunner,
    slots: InferenceSlots,
    catalog: Arc<Mutex<LongRunningCatalog>>,
    surfaces: SurfaceStore,
    sessions: Mutex<BTreeMap<String, Agent>>,
    notify: broadcast::Sender<Message>,
}

#[derive(Clone)]
pub struct Core {
    inner: Arc<Inner>,
}

/// Per-connection state.
#[derive(Debug, Default)]
pub struct Conn {
    pub hello: bool,
    pub client: String,
}

fn err(code: i64, msg: impl Into<String>) -> RpcError {
    RpcError::new(code, msg)
}

fn ok<T: Serialize>(v: T) -> Result<Value, RpcError> {
    serde_json::to_value(v).map_err(|e| err(codes::INTERNAL_ERROR, e.to_string()))
}

pub fn platform() -> &'static str {
    if cfg!(target_os = "android") {
        "android"
    } else if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

impl Core {
    pub fn new(paths: Paths, config: Config) -> Self {
        let router = config.router();
        Self::with_router(paths, config, router)
    }

    pub fn with_router(paths: Paths, config: Config, router: Router) -> Self {
        let (notify, _) = broadcast::channel(NOTIFY_BUFFER);
        let slots = InferenceSlots::new(config.parallel_slots.max(1), None);
        Self {
            inner: Arc::new(Inner {
                paths,
                config,
                router: Arc::new(router),
                files: LiveFiles::new(),
                jobs: JobRunner::default(),
                slots,
                catalog: Arc::new(Mutex::new(LongRunningCatalog::default())),
                surfaces: SurfaceStore::default(),
                sessions: Mutex::default(),
                notify,
            }),
        }
    }

    pub fn paths(&self) -> &Paths {
        &self.inner.paths
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Message> {
        self.inner.notify.subscribe()
    }

    pub fn session(&self, id: &str) -> Option<Agent> {
        self.inner.sessions.lock().unwrap().get(id).cloned()
    }

    pub fn sessions(&self) -> Vec<Agent> {
        self.inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    /// Handles one inbound message. Returns the response for requests.
    pub async fn handle(&self, msg: Message, conn: &mut Conn) -> Option<Message> {
        let id = msg.id.clone();
        let method = msg.method.clone()?;
        let result = self.dispatch(&method, &msg, conn).await;
        let id = id?; // notifications get no response
        Some(match result {
            Ok(v) => Message::response(id, v),
            Err(e) => Message::error_response(Some(id), e),
        })
    }

    async fn dispatch(
        &self,
        method: &str,
        msg: &Message,
        conn: &mut Conn,
    ) -> Result<Value, RpcError> {
        if method == methods::CORE_HELLO {
            let p: HelloParams = msg.params_as()?;
            if !core_protocol::is_compatible(PROTOCOL_VERSION, &p.protocol_version) {
                return Err(err(
                    codes::INCOMPATIBLE_VERSION,
                    format!(
                        "Shell protocol {} is incompatible with Core protocol {PROTOCOL_VERSION}",
                        p.protocol_version
                    ),
                ));
            }
            conn.hello = true;
            conn.client = p.client_name;
            return ok(HelloResult {
                a2ui_catalogs: vec![
                    core_a2ui::catalog::BASIC_CATALOG_ID.into(),
                    IDE_CATALOG.into(),
                ],
                core_version: env!("CARGO_PKG_VERSION").into(),
                local_only: self.inner.config.local_only,
                platform: platform().into(),
                protocol_version: PROTOCOL_VERSION.into(),
            });
        }
        if !conn.hello {
            return Err(err(codes::INVALID_REQUEST, "call core.hello first"));
        }
        match method {
            methods::SESSION_CREATE => ok(self.create_session(msg.params_as()?)?),
            methods::SESSION_LIST => ok(SessionListResult {
                sessions: self.sessions().iter().map(Agent::info).collect(),
            }),
            methods::SESSION_GET => ok(self.agent(msg)?.snapshot()),
            methods::SESSION_PROMPT => {
                let p: SessionTextParams = msg.params_as()?;
                let a = self.agent_by(&p.session_id)?;
                ok(PromptResult {
                    disposition: a.prompt(&p.text),
                })
            }
            methods::SESSION_STEER => {
                let p: SessionTextParams = msg.params_as()?;
                self.agent_by(&p.session_id)?.steer(&p.text);
                ok(Ack { ok: true })
            }
            methods::SESSION_FOLLOW_UP => {
                let p: SessionTextParams = msg.params_as()?;
                self.agent_by(&p.session_id)?.follow_up(&p.text);
                ok(Ack { ok: true })
            }
            methods::SESSION_ABORT => {
                self.agent(msg)?.abort();
                ok(Ack { ok: true })
            }
            methods::SESSION_SET_PERMISSION_MODE => {
                let p: SetPermissionModeParams = msg.params_as()?;
                self.agent_by(&p.session_id)?
                    .set_mode(core_agent::agent::core_mode(p.mode));
                ok(Ack { ok: true })
            }
            methods::A2UI_ACTION => {
                let p: A2uiActionParams = msg.params_as()?;
                let answered =
                    self.agent_by(&p.session_id)?
                        .answer(&p.surface_id, &p.name, p.context);
                ok(Ack { ok: answered })
            }
            methods::FS_LIST => ok(self.fs_list(msg.params_as()?)?),
            methods::FS_READ => ok(self.fs_read(msg.params_as()?)?),
            methods::MODELS_LIST => ok(self.models()),
            other => Err(err(
                codes::METHOD_NOT_FOUND,
                format!("unknown method {other}"),
            )),
        }
    }

    fn agent(&self, msg: &Message) -> Result<Agent, RpcError> {
        let r: SessionRef = msg.params_as()?;
        self.agent_by(&r.session_id)
    }

    fn agent_by(&self, id: &str) -> Result<Agent, RpcError> {
        self.session(id)
            .ok_or_else(|| err(codes::NOT_FOUND, format!("no session {id}")))
    }

    /// The router for a session; `model` overrides the coder role.
    fn router_for(&self, model: Option<&str>) -> Result<Arc<Router>, RpcError> {
        let Some(model) = model.filter(|m| !m.is_empty()) else {
            return Ok(self.inner.router.clone());
        };
        let base = &self.inner.router;
        let (provider, name) = match model.split_once('/') {
            Some((p, m)) if base.providers().any(|x| x.id() == p) => (p.to_string(), m.to_string()),
            _ => {
                let p = base
                    .chain(Role::Coder)
                    .first()
                    .map(|r| r.provider.clone())
                    .or_else(|| base.providers().next().map(|p| p.id().to_string()))
                    .ok_or_else(|| err(codes::INVALID_PARAMS, "no providers are configured"))?;
                (p, model.to_string())
            }
        };
        let template = base
            .chain(Role::Coder)
            .iter()
            .find(|r| r.provider == provider && r.model == name)
            .cloned();
        let mut router = (**base).clone();
        router.set_chain(
            Role::Coder,
            vec![template.unwrap_or(ModelRef {
                provider,
                model: name,
                tool_style: Default::default(),
                context_window: None,
            })],
        );
        Ok(Arc::new(router))
    }

    pub fn create_session(&self, p: SessionCreateParams) -> Result<SessionInfo, RpcError> {
        let cwd = PathBuf::from(&p.cwd)
            .canonicalize()
            .map_err(|e| err(codes::INVALID_PARAMS, format!("workspace {}: {e}", p.cwd)))?;
        if !cwd.is_dir() {
            return Err(err(
                codes::INVALID_PARAMS,
                format!("{} is not a directory", cwd.display()),
            ));
        }
        let paths = &self.inner.paths;
        let mut cfg = AgentConfig::new(&cwd);
        cfg.global_config_dir = Some(paths.global_context());
        cfg.capabilities = vec![
            Capability::Grep,
            Capability::Find,
            Capability::Ls,
            Capability::Jobs,
            Capability::Ask,
        ];
        let user_skills = paths.user_skills();
        let dirs = core_skills::search_dirs(
            &cwd,
            Some(&user_skills),
            self.inner.config.bundled_skills.as_deref(),
        );
        let discovery = core_skills::discover(&dirs);
        for e in &discovery.errors {
            tracing::warn!(error = %e, "skill skipped");
        }
        cfg.skills = discovery.skills;
        if let Some(window) = self
            .router_for(p.model.as_deref())?
            .chain(Role::Coder)
            .first()
            .and_then(|m| m.context_window)
        {
            cfg.context_window = window;
        }
        let deps = AgentDeps {
            router: self.router_for(p.model.as_deref())?,
            files: self.inner.files.clone(),
            jobs: self.inner.jobs.clone(),
            slots: self.inner.slots.clone(),
            catalog: self.inner.catalog.clone(),
            compactor: Arc::new(core_agent::compaction::DefaultCompactor::default()),
            surfaces: self.inner.surfaces.clone(),
        };
        let mode = p
            .permission_mode
            .map(core_agent::agent::core_mode)
            .unwrap_or(core_security::permission::PermissionMode::Ask);
        let session = SessionFile::create(&paths.sessions(), &cwd, None)
            .map_err(|e| err(codes::INTERNAL_ERROR, e.to_string()))?;
        let agent = Agent::new(cfg, deps, PermissionPolicy::new(mode), session);
        let id = agent.id().to_string();
        self.forward_events(&agent);
        self.inner
            .sessions
            .lock()
            .unwrap()
            .insert(id, agent.clone());
        let mut info = agent.info();
        if let Some(t) = p.title {
            info.title = t;
        }
        Ok(info)
    }

    /// Re-emits an agent's events as Shell notifications.
    fn forward_events(&self, agent: &Agent) {
        let mut rx = agent.emitter().subscribe();
        let tx = self.inner.notify.clone();
        let session_id = agent.id().to_string();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(AgentEvent::Session(event)) => {
                        let _ = tx.send(Message::notification(
                            notifications::SESSION_EVENT,
                            SessionEventParams {
                                event,
                                session_id: session_id.clone(),
                            },
                        ));
                    }
                    Ok(AgentEvent::A2ui { message, inbox }) => {
                        let params = A2uiMessageParams {
                            inbox: inbox.then_some(true),
                            message,
                            session_id: session_id.clone(),
                        };
                        let _ = tx.send(Message::notification(notifications::A2UI_MESSAGE, params));
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        tracing::warn!(n, %session_id, "event forwarder lagged")
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    /// Paths the Shell may browse: inside some session's workspace.
    fn check_workspace(&self, path: &str) -> Result<PathBuf, RpcError> {
        let p = Path::new(path)
            .canonicalize()
            .map_err(|e| err(codes::NOT_FOUND, format!("{path}: {e}")))?;
        let inside = self.sessions().iter().any(|a| {
            Path::new(&a.info().cwd)
                .canonicalize()
                .is_ok_and(|root| p.starts_with(root))
        });
        if inside {
            Ok(p)
        } else {
            Err(err(
                codes::DENIED,
                format!("{path} is outside every open workspace"),
            ))
        }
    }

    fn fs_list(&self, p: PathParams) -> Result<FsListResult, RpcError> {
        let dir = self.check_workspace(&p.path)?;
        let rd = std::fs::read_dir(&dir).map_err(|e| err(codes::NOT_FOUND, e.to_string()))?;
        let mut entries: Vec<FsEntry> = rd
            .flatten()
            .map(|e| {
                let meta = e.metadata().ok();
                let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
                FsEntry {
                    is_dir,
                    name: e.file_name().to_string_lossy().into_owned(),
                    path: e.path().to_string_lossy().into_owned(),
                    size: if is_dir { None } else { meta.map(|m| m.len()) },
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(FsListResult { entries })
    }

    fn fs_read(&self, p: PathParams) -> Result<FsReadResult, RpcError> {
        let path = self.check_workspace(&p.path)?;
        match self.inner.files.read(&path, "shell") {
            Ok(r) => Ok(FsReadResult {
                path: p.path,
                read_only: false,
                text: r.text,
                version: r.version,
            }),
            Err(FileError::TooLarge(_)) => {
                // EDT-006: degraded read-only view of the first part of the file.
                use std::io::Read;
                let mut buf = Vec::new();
                std::fs::File::open(&path)
                    .and_then(|f| {
                        f.take(core_ide::files::LARGE_FILE_BYTES)
                            .read_to_end(&mut buf)
                    })
                    .map_err(|e| err(codes::INTERNAL_ERROR, e.to_string()))?;
                Ok(FsReadResult {
                    path: p.path,
                    read_only: true,
                    text: String::from_utf8_lossy(&buf).into_owned(),
                    version: None,
                })
            }
            Err(e) => Err(err(codes::NOT_FOUND, e.to_string())),
        }
    }

    fn models(&self) -> ModelListResult {
        let router = &self.inner.router;
        let mut by_model: BTreeMap<(String, String), ModelInfo> = BTreeMap::new();
        for role in Role::ALL {
            for m in router.chain(role) {
                let local = router
                    .providers()
                    .find(|p| p.id() == m.provider)
                    .is_some_and(|p| !p.kind().is_cloud());
                let entry = by_model
                    .entry((m.provider.clone(), m.model.clone()))
                    .or_insert_with(|| ModelInfo {
                        context_length: m.context_window.map(u64::from),
                        id: m.model.clone(),
                        local,
                        provider: m.provider.clone(),
                        roles: Vec::new(),
                    });
                entry.roles.push(role.as_str().into());
            }
        }
        ModelListResult {
            models: by_model.into_values().collect(),
        }
    }

    /// Stops every running turn; used on shutdown.
    pub fn abort_all(&self) {
        for a in self.sessions() {
            a.abort();
        }
    }
}
