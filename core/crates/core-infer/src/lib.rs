//! Distributed on-device inference (section 7): GGUF metadata, model profiles,
//! the cluster planner and a store of last good plans.

pub mod gguf;
pub mod plan;
pub mod profile;
pub mod store;

pub use plan::{NodeSpec, Plan, PlanKind, PlanRequest, Planning, plan};
pub use profile::{KvType, ModelProfile};
