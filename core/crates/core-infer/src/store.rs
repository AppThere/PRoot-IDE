//! INF-015: plans and measured speeds, stored per model and cluster so the
//! next load starts from the last good plan.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::plan::{NodeSpec, Plan};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredPlan {
    pub plan: Plan,
    /// Generation speed measured after loading, if any.
    pub measured_gen_tps: Option<f64>,
}

pub struct PlanStore {
    dir: PathBuf,
}

impl PlanStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Key for a model (by content hash) on a cluster (node ids and builds).
    pub fn key(model_hash: &str, nodes: &[NodeSpec]) -> String {
        let mut members: Vec<String> = nodes
            .iter()
            .map(|n| format!("{}@{}", n.id, n.build_hash))
            .collect();
        members.sort();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in model_hash.bytes().chain(members.join(",").bytes()) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        format!("{h:016x}")
    }

    fn path(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{key}.json"))
    }

    pub fn save(&self, key: &str, stored: &StoredPlan) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join(format!(".{key}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(stored)?)?;
        std::fs::rename(tmp, self.path(key))
    }

    pub fn load(&self, key: &str) -> Option<StoredPlan> {
        serde_json::from_slice(&std::fs::read(self.path(key)).ok()?).ok()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{PlanRequest, plan, reference_cluster};
    use crate::profile::ModelProfile;

    #[test]
    fn inf_015_last_good_plan_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = PlanStore::new(dir.path());
        let nodes = reference_cluster();
        let model = ModelProfile::synthetic_dense(24.0, 4.0, 40, 5120, 8, 32);
        let best = plan(
            &model,
            &nodes,
            &PlanRequest {
                ctx: 8192,
                ..Default::default()
            },
        )
        .plans
        .remove(0);
        let key = PlanStore::key("sha256:abc", &nodes);
        assert!(store.load(&key).is_none());
        store
            .save(
                &key,
                &StoredPlan {
                    plan: best.clone(),
                    measured_gen_tps: Some(7.5),
                },
            )
            .unwrap();
        let back = store.load(&key).unwrap();
        assert_eq!(back.plan.nodes, best.nodes);
        assert_eq!(back.plan.tensor_split.len(), best.tensor_split.len());
        assert!((back.plan.predicted_gen_tps - best.predicted_gen_tps).abs() < 1e-9);
        assert_eq!(back.measured_gen_tps, Some(7.5));
        let mut reordered = nodes.clone();
        reordered.reverse();
        assert_eq!(
            PlanStore::key("sha256:abc", &reordered),
            key,
            "node order does not matter"
        );
        let mut rebuilt = nodes;
        rebuilt[1].build_hash = "b2".into();
        assert_ne!(
            PlanStore::key("sha256:abc", &rebuilt),
            key,
            "a new build invalidates the plan"
        );
    }
}
