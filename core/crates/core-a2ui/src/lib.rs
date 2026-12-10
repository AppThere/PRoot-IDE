//! A2UI: agent-generated UI (spec section 11).
//!
//! * [`catalog`]: Basic Catalog and the app's IDE catalog (`A2U-010`..`A2U-012`).
//! * [`validate`]: message validation; errors go back to the agent as tool errors (`A2U-002`).
//! * [`surface`]: per-session surface state, answers and replay (`A2U-021`).
//! * [`helpers`]: `ask.*` helper tools compiled into valid A2UI (`A2U-001`).
//!
//! Wire format: messages are `{"version": "v1.0", "<kind>": {...}}` with
//! kinds `createSurface`, `updateComponents`, `updateDataModel` and
//! `deleteSurface`; components are flat objects `{"id", "component", ...props}`;
//! bound values are `{"path": "/json/pointer"}`; button actions are
//! `{"event": {"name", "context"}}`. This module is the only place that knows
//! the wire format, so aligning with the published v1.0 JSON schemas is a
//! local change (see docs/adr/0004-a2ui-wire-format.md).

pub mod catalog;
pub mod helpers;
pub mod surface;
pub mod validate;

pub use surface::{Answer, SurfaceStore};
pub use validate::{ValidationError, validate_message};

/// Protocol versions accepted from agents. v0.8 is not supported.
pub const ACCEPTED_VERSIONS: &[&str] = &["v1.0", "v0.9"];
pub const EMIT_VERSION: &str = "v1.0";
