//! IDE services owned by the Core (spec section 4).
//!
//! * [`buffer`]: versioned rope buffers with edit rebasing (`EDT-001`).
//! * [`files`]: live-buffer-aware file access used by the agent's tools (`EDT-002`, `EDT-006`).
//! * [`checkpoint`]: per-turn shadow commits under `refs/app/checkpoints` (`EDT-003`).
//! * [`finder`]: fuzzy file finder (`EDT-031`).
//!
//! Tree-sitter, LSP and DAP clients are planned in this crate (`EDT-010`..`EDT-030`).

pub mod buffer;
pub mod checkpoint;
pub mod files;
pub mod finder;
