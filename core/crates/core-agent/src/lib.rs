//! The agent core: a Rust port of Pi's loop (spec section 3).
//!
//! Pi's thesis is kept: four core tools, a system prompt under 1,000 tokens,
//! and everything else opt-in. The IDE additions (jobs, structured questions,
//! search tools) are capabilities that stay off the model's schema until a
//! profile or skill enables them.

pub mod agent;
pub mod compaction;
pub mod events;
pub mod interact;
pub mod prompt;
pub mod session;
pub mod tools;

pub use agent::{Agent, AgentConfig, AgentDeps};
pub use events::{AgentEvent, Emitter};
