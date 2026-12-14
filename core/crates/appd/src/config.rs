//! Daemon configuration: where data lives, which providers exist and which
//! models serve each role (PRV-004). Read from `config.toml` in the config
//! directory; every field has a default that targets a local Ollama.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use core_ai::ollama::OllamaProvider;
use core_ai::openai::OpenAiCompatProvider;
use core_ai::router::{ModelRef, Role, Router};
use core_ai::{ProviderKind, ToolStyle};
use serde::{Deserialize, Serialize};

/// Overrides the base directory for config, sessions and the socket.
pub const HOME_ENV: &str = "PROOT_IDE_HOME";
pub const DEFAULT_OLLAMA: &str = "http://127.0.0.1:11434";
pub const DEFAULT_MODEL: &str = "qwen3-coder:30b";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderApi {
    Ollama,
    /// OpenAI-compatible chat completions (llama-server, vLLM, LM Studio).
    Openai,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    Local,
    Lan,
    Cloud,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub api: ProviderApi,
    pub base_url: String,
    pub location: Location,
    /// Environment variable holding an API key; the key itself is never
    /// written to the config file.
    #[serde(default)]
    pub api_key_env: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// PRV-005: refuse every cloud provider.
    #[serde(default)]
    pub local_only: bool,
    #[serde(default = "default_providers")]
    pub providers: Vec<ProviderConfig>,
    /// Role name (`planner`, `coder`, `fast`, `fim`, `embed`) to fallback chain.
    #[serde(default = "default_roles")]
    pub roles: BTreeMap<String, Vec<ModelRef>>,
    /// Inference slots shared by every session (TOK-020).
    #[serde(default = "one")]
    pub parallel_slots: usize,
    /// Directory of bundled skills shipped with the app.
    #[serde(default)]
    pub bundled_skills: Option<PathBuf>,
}

fn one() -> usize {
    1
}

fn default_providers() -> Vec<ProviderConfig> {
    vec![ProviderConfig {
        id: "ollama".into(),
        api: ProviderApi::Ollama,
        base_url: std::env::var("OLLAMA_HOST")
            .map(|h| normalize_host(&h))
            .unwrap_or_else(|_| DEFAULT_OLLAMA.into()),
        location: Location::Local,
        api_key_env: None,
    }]
}

/// `OLLAMA_HOST` may be `host:port` without a scheme.
fn normalize_host(h: &str) -> String {
    if h.starts_with("http://") || h.starts_with("https://") {
        h.to_string()
    } else {
        format!("http://{h}")
    }
}

fn default_roles() -> BTreeMap<String, Vec<ModelRef>> {
    let model = std::env::var("PROOT_IDE_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
    let r = ModelRef {
        provider: "ollama".into(),
        model,
        tool_style: ToolStyle::Native,
        context_window: None,
    };
    BTreeMap::from([("coder".to_string(), vec![r])])
}

impl Default for Config {
    fn default() -> Self {
        Self {
            local_only: false,
            providers: default_providers(),
            roles: default_roles(),
            parallel_slots: 1,
            bundled_skills: None,
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(toml::from_str(&text)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn router(&self) -> Router {
        let mut router = Router::new();
        router.local_only = self.local_only;
        for p in &self.providers {
            let kind = match p.location {
                Location::Local => ProviderKind::Local,
                Location::Lan => ProviderKind::Lan,
                Location::Cloud => ProviderKind::Cloud,
            };
            let key = p.api_key_env.as_ref().and_then(|v| std::env::var(v).ok());
            match p.api {
                ProviderApi::Ollama => {
                    let mut prov = OllamaProvider::new(p.id.clone(), p.base_url.clone(), kind);
                    if let Some(k) = key {
                        prov = prov.with_api_key(k);
                    }
                    router.add_provider(Arc::new(prov));
                }
                ProviderApi::Openai => {
                    let mut prov =
                        OpenAiCompatProvider::new(p.id.clone(), p.base_url.clone(), kind);
                    if let Some(k) = key {
                        prov = prov.with_api_key(k);
                    }
                    router.add_provider(Arc::new(prov));
                }
            }
        }
        for (role, chain) in &self.roles {
            if let Some(r) = parse_role(role) {
                router.set_chain(r, chain.clone());
            } else {
                tracing::warn!(%role, "unknown role in config; ignored");
            }
        }
        router
    }
}

pub fn parse_role(s: &str) -> Option<Role> {
    Role::ALL.into_iter().find(|r| r.as_str() == s)
}

/// Where the daemon keeps its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl Paths {
    pub fn under(home: &Path) -> Self {
        Self {
            config_dir: home.join("config"),
            data_dir: home.join("data"),
            runtime_dir: home.join("run"),
        }
    }

    pub fn discover() -> Self {
        if let Ok(home) = std::env::var(HOME_ENV) {
            return Self::under(Path::new(&home));
        }
        match directories::ProjectDirs::from("", "", "proot-ide") {
            Some(d) => Self {
                config_dir: d.config_dir().to_path_buf(),
                data_dir: d.data_dir().to_path_buf(),
                runtime_dir: d
                    .runtime_dir()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| d.data_dir().join("run")),
            },
            None => Self::under(&std::env::temp_dir().join("proot-ide")),
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    pub fn sessions(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }
    /// Certificates, paired devices and paired Cores (ARC-004).
    pub fn pairing(&self) -> PathBuf {
        self.data_dir.join("pairing")
    }
    pub fn user_skills(&self) -> PathBuf {
        self.config_dir.join("skills")
    }
    /// Global AGENTS.md / CLAUDE.md (AGT-005).
    pub fn global_context(&self) -> PathBuf {
        self.config_dir.clone()
    }

    /// The endpoint Shells connect to (ARC-002).
    pub fn endpoint(&self) -> String {
        if cfg!(windows) {
            let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
            format!(r"\\.\pipe\proot-ide-{user}")
        } else {
            self.runtime_dir
                .join("appd.sock")
                .to_string_lossy()
                .into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prv_004_roles_and_providers_from_toml() {
        let c: Config = toml::from_str(
            r#"
            local_only = true
            [[providers]]
            id = "box"
            api = "openai"
            base_url = "http://192.168.1.20:8080/v1"
            location = "lan"
            [[providers]]
            id = "cloud"
            api = "ollama"
            base_url = "https://ollama.com"
            location = "cloud"
            api_key_env = "OLLAMA_API_KEY"
            [roles]
            coder = [{ provider = "box", model = "qwen3-coder" }, { provider = "cloud", model = "gpt-oss:120b" }]
            fast = [{ provider = "box", model = "small", tool_style = "prompt" }]
            "#,
        )
        .unwrap();
        let r = c.router();
        assert_eq!(r.chain(Role::Coder).len(), 2);
        let candidates = r.candidates(Role::Coder);
        assert_eq!(
            candidates.len(),
            1,
            "local_only drops the cloud fallback (PRV-005)"
        );
        assert_eq!(r.chain(Role::Fast)[0].tool_style, ToolStyle::Prompt);
    }

    #[test]
    fn defaults_target_local_ollama() {
        let c = Config::load(Path::new("/nonexistent/config.toml")).unwrap();
        assert_eq!(c.providers[0].location, Location::Local);
        assert!(c.roles.contains_key("coder"));
        assert_eq!(normalize_host("0.0.0.0:11434"), "http://0.0.0.0:11434");
    }
}
