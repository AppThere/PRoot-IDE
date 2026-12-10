//! A2UI: agent-generated UI (spec section 11).
//!
//! * [`catalog`]: Basic Catalog and the app's IDE catalog (`A2U-010`..`A2U-012`).
//! * [`validate`]: message validation; errors go back to the agent as tool errors (`A2U-002`).
//! * [`surface`]: per-session surface state, answers and replay (`A2U-021`).
//! * [`helpers`]: `ask.*` helper tools compiled into valid A2UI (`A2U-001`).
//!
//! Wire format (A2UI v1.0, checked against a2ui.org): messages are
//! `{"version": "1.0", "<kind>": {...}}` with kinds `createSurface`,
//! `updateComponents`, `updateDataModel` and `deleteSurface`; components are
//! flat objects `{"id", "component", ...props}`; bound values are
//! `{"@path": "/json/pointer"}`; function calls are `{"@call", "args"}`;
//! validation rules sit under `@checks`; button actions are
//! `{"event": {"name", "context"}}` or `{"functionCall": {...}}`. v0.9 input
//! (`"path"`, `"call"`, `"checks"`) is still accepted. The function RPC
//! messages new in v1.0 are not implemented yet; see
//! docs/adr/0004-a2ui-wire-format.md.

pub mod catalog;
pub mod helpers;
pub mod surface;
pub mod validate;

pub use surface::{Answer, SurfaceStore};
pub use validate::{ValidationError, validate_message};

/// Protocol versions accepted from agents. v0.8 is not supported.
pub const ACCEPTED_VERSIONS: &[&str] = &["1.0", "v1.0", "0.9", "v0.9"];
pub const EMIT_VERSION: &str = "1.0";

/// The JSON Pointer of a data binding: `{"@path": ..}` (v1.0) or `{"path": ..}` (v0.9).
pub fn binding_path(v: &serde_json::Value) -> Option<&str> {
    let o = v.as_object()?;
    if o.len() != 1 {
        return None;
    }
    o.get("@path").or_else(|| o.get("path"))?.as_str()
}
