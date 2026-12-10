//! Security primitives shared by every Core crate.
//!
//! * [`command`]: classifies shell commands before they are spawned (`AGT-021`).
//! * [`permission`]: the four permission modes and the decision table (section 3.3, `AGT-020`, `SEC-020`).
//! * [`host`]: the single host policy with the No GitHub preset (`SEC-010`, `SEC-011`).
//! * [`redact`]: secret redaction before anything is sent to a cloud provider (`SEC-021`).

pub mod command;
pub mod host;
pub mod permission;
pub mod redact;

pub use command::{CommandClass, classify_command};
pub use host::{HostPolicy, HostPreset};
pub use permission::{Action, Decision, PermissionMode, PermissionPolicy};
pub use redact::{Redaction, redact_secrets};
