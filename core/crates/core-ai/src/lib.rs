//! Model providers (spec section 6).
//!
//! * [`message`]: Pi-compatible message types, shared with the session format (`AGT-003`).
//! * [`provider`]: the streaming [`Provider`] trait every backend implements.
//! * [`ollama`], [`openai`]: HTTP backends. Managed llama.cpp runs `llama-server`,
//!   which speaks the OpenAI-compatible API, so it reuses [`openai`].
//! * [`retry`]: uniform retry, backoff, jitter and `Retry-After` handling (`PRV-006`).
//! * [`router`]: model roles, fallback chains and the local-only switch (`PRV-004`, `PRV-005`).
//! * [`prompt_tools`]: prompt-based tool calling for models without native tools (`AGT-010`).
//! * [`redacting`]: secret redaction in front of cloud providers (`SEC-021`).
//! * [`scripted`]: deterministic replay of recorded responses for tests (section 14.4).

pub mod message;
pub mod ollama;
pub mod openai;
pub mod prompt_tools;
pub mod provider;
pub mod redacting;
pub mod retry;
pub mod router;
pub mod scripted;
pub mod tokens;

pub use message::*;
pub use provider::*;
