//! Model roles, fallback chains and the local-only switch (`PRV-004`, `PRV-005`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::prompt_tools;
use crate::provider::{ChatRequest, EventStream, Provider, ProviderError, ToolStyle};
use crate::redacting::redact_request;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Planner,
    Coder,
    /// Compaction, summaries, commit messages, lane triage.
    Fast,
    /// Inline completion.
    Fim,
    /// Code search embeddings.
    Embed,
}

impl Role {
    pub const ALL: [Role; 5] = [
        Role::Planner,
        Role::Coder,
        Role::Fast,
        Role::Fim,
        Role::Embed,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Planner => "planner",
            Role::Coder => "coder",
            Role::Fast => "fast",
            Role::Fim => "fim",
            Role::Embed => "embed",
        }
    }
}

/// One entry of a fallback chain: which provider, which model, and how it calls tools.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelRef {
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub tool_style: ToolStyle,
    #[serde(default)]
    pub context_window: Option<u32>,
}

/// The model actually used for a request.
#[derive(Clone)]
pub struct Selected {
    pub provider: Arc<dyn Provider>,
    pub model: ModelRef,
}

#[derive(Default, Clone)]
pub struct Router {
    providers: BTreeMap<String, Arc<dyn Provider>>,
    chains: HashMap<Role, Vec<ModelRef>>,
    /// `PRV-005`: refuse every cloud provider, including as a fallback.
    pub local_only: bool,
}

impl Router {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_provider(&mut self, p: Arc<dyn Provider>) {
        self.providers.insert(p.id().to_string(), p);
    }

    pub fn set_chain(&mut self, role: Role, chain: Vec<ModelRef>) {
        self.chains.insert(role, chain);
    }

    pub fn chain(&self, role: Role) -> &[ModelRef] {
        self.chains.get(&role).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn providers(&self) -> impl Iterator<Item = &Arc<dyn Provider>> {
        self.providers.values()
    }

    /// Usable candidates for a role, in fallback order.
    pub fn candidates(&self, role: Role) -> Vec<Selected> {
        self.chain(role)
            .iter()
            .filter_map(|m| {
                self.providers.get(&m.provider).map(|p| Selected {
                    provider: p.clone(),
                    model: m.clone(),
                })
            })
            .filter(|s| !(self.local_only && s.provider.kind().is_cloud()))
            .collect()
    }

    /// Start a streamed request for `role`, falling back down the chain on
    /// transient or connection errors. The request's `model` is filled in.
    pub async fn stream(
        &self,
        role: Role,
        request: ChatRequest,
        cancel: CancellationToken,
    ) -> Result<(EventStream, Selected), ProviderError> {
        let candidates = self.candidates(role);
        if candidates.is_empty() {
            let why = if self.local_only && !self.chain(role).is_empty() {
                " (local-only project; cloud providers refused)"
            } else {
                ""
            };
            return Err(ProviderError::NoProvider(format!(
                "role {}{why}",
                role.as_str()
            )));
        }
        let mut last_err = None;
        for sel in candidates {
            let mut req = request.clone();
            req.model = sel.model.model.clone();
            if req.context_window.is_none() {
                req.context_window = sel.model.context_window;
            }
            if sel.provider.kind().is_cloud() {
                let (r, findings) = redact_request(req);
                if !findings.is_empty() {
                    tracing::info!(
                        provider = sel.provider.id(),
                        ?findings,
                        "redacted secrets before cloud request (SEC-021)"
                    );
                }
                req = r;
            }
            let prompt_style = sel.model.tool_style == ToolStyle::Prompt;
            if prompt_style {
                req = prompt_tools::adapt_request(req);
            }
            match sel.provider.stream(req, cancel.clone()).await {
                Ok(s) => {
                    let s = if prompt_style {
                        prompt_tools::adapt_stream(s)
                    } else {
                        s
                    };
                    return Ok((s, sel));
                }
                Err(ProviderError::Cancelled) => return Err(ProviderError::Cancelled),
                Err(e)
                    if e.is_transient() || matches!(e, ProviderError::Http { status: 404, .. }) =>
                {
                    tracing::warn!(provider = sel.provider.id(), model = %sel.model.model, error = %e, "falling back to next model");
                    last_err = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| ProviderError::NoProvider(role.as_str().into())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ProviderKind, collect};
    use crate::scripted::ScriptedProvider;

    fn mref(p: &str) -> ModelRef {
        ModelRef {
            provider: p.into(),
            model: format!("{p}-model"),
            tool_style: ToolStyle::Native,
            context_window: None,
        }
    }

    #[tokio::test]
    async fn prv_004_falls_back_down_the_chain() {
        let mut r = Router::new();
        r.add_provider(Arc::new(ScriptedProvider::failing(
            "cluster",
            ProviderKind::Local,
            ProviderError::Network("node dropped".into()),
        )));
        r.add_provider(Arc::new(ScriptedProvider::text(
            "lan",
            ProviderKind::Lan,
            "from lan",
        )));
        r.add_provider(Arc::new(ScriptedProvider::text(
            "cloud",
            ProviderKind::Cloud,
            "from cloud",
        )));
        r.set_chain(
            Role::Coder,
            vec![mref("cluster"), mref("lan"), mref("cloud")],
        );
        let cancel = CancellationToken::new();
        let (s, sel) = r
            .stream(Role::Coder, ChatRequest::default(), cancel.clone())
            .await
            .unwrap();
        assert_eq!(sel.provider.id(), "lan");
        let msg = collect(sel.provider.as_ref(), &sel.model.model, s, &mut (), &cancel)
            .await
            .unwrap();
        assert_eq!(msg.text(), "from lan");
    }

    #[tokio::test]
    async fn prv_005_local_only_refuses_cloud_even_as_fallback() {
        let mut r = Router::new();
        r.add_provider(Arc::new(ScriptedProvider::failing(
            "lan",
            ProviderKind::Lan,
            ProviderError::Network("down".into()),
        )));
        r.add_provider(Arc::new(ScriptedProvider::text(
            "cloud",
            ProviderKind::Cloud,
            "nope",
        )));
        r.set_chain(Role::Coder, vec![mref("lan"), mref("cloud")]);
        r.local_only = true;
        assert_eq!(r.candidates(Role::Coder).len(), 1);
        let err = r
            .stream(
                Role::Coder,
                ChatRequest::default(),
                CancellationToken::new(),
            )
            .await
            .err()
            .unwrap();
        assert!(matches!(err, ProviderError::Network(_)));

        r.set_chain(Role::Fast, vec![mref("cloud")]);
        let err = r
            .stream(Role::Fast, ChatRequest::default(), CancellationToken::new())
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("local-only"));
    }
}
