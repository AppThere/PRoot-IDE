//! Background jobs and TokenMaxxing (spec section 8).
//!
//! * [`shell`]: which shell runs commands on each platform (`PLT-003`, `PLT-004`).
//! * [`jobs`]: long-running processes with bounded output (`AGT-007`).
//! * [`catalog`]: wait-signal detection and the self-learning long-running catalog (`TOK-001`, `TOK-002`).
//! * [`slots`]: the shared inference slot; lanes switch only at turn boundaries (`TOK-020`..`TOK-022`).
//! * [`lanes`]: lane states, work-source order and utilization (`TOK-010`..`TOK-032`).
//! * [`worktree`]: one git worktree per lane (`TOK-010`).

pub mod catalog;
pub mod jobs;
pub mod lanes;
pub mod shell;
pub mod slots;
pub mod worktree;
