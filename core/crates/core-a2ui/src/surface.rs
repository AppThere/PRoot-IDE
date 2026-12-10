//! Surface state kept by the Core (`A2U-021`, `A2U-022`, `A2U-025`).
//!
//! The Core keeps every surface it sent, so a Shell that attaches later (or
//! reconnects) gets the open ones replayed, and answered surfaces are stored
//! read-only.

use std::collections::BTreeMap;

use core_security::HostPolicy;
use serde_json::{Value, json};

use crate::EMIT_VERSION;
use crate::validate::{SurfaceLookup, ValidationError, validate_message};

#[derive(Debug, Clone, PartialEq)]
pub struct Surface {
    pub id: String,
    pub catalog: String,
    pub components: BTreeMap<String, Value>,
    /// Order components were first defined, for replay.
    order: Vec<String>,
    pub data: Value,
    pub answer: Option<Answer>,
}

/// The user's answer to a surface: the action that fired and its resolved context.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub action: String,
    pub context: Value,
}

#[derive(Debug, Default, Clone)]
pub struct SurfaceStore {
    surfaces: BTreeMap<String, Surface>,
    pub hosts: HostPolicy,
}

impl SurfaceLookup for SurfaceStore {
    fn catalog_of(&self, surface_id: &str) -> Option<String> {
        self.surfaces.get(surface_id).map(|s| s.catalog.clone())
    }

    fn has_component(&self, surface_id: &str, id: &str) -> bool {
        self.surfaces
            .get(surface_id)
            .is_some_and(|s| s.components.contains_key(id))
    }
}

/// Set `value` at JSON pointer `path` inside `root`, creating objects as needed.
pub fn set_pointer(root: &mut Value, path: &str, value: Value) {
    if path.is_empty() || path == "/" {
        *root = value;
        return;
    }
    let mut cur = root;
    let parts: Vec<String> = path
        .trim_start_matches('/')
        .split('/')
        .map(|p| p.replace("~1", "/").replace("~0", "~"))
        .collect();
    for (i, part) in parts.iter().enumerate() {
        if !cur.is_object() {
            *cur = json!({});
        }
        let obj = cur.as_object_mut().unwrap();
        if i == parts.len() - 1 {
            obj.insert(part.clone(), value);
            return;
        }
        cur = obj.entry(part.clone()).or_insert_with(|| json!({}));
    }
}

impl SurfaceStore {
    pub fn new(hosts: HostPolicy) -> Self {
        Self {
            surfaces: BTreeMap::new(),
            hosts,
        }
    }

    pub fn get(&self, id: &str) -> Option<&Surface> {
        self.surfaces.get(id)
    }

    /// Validate and apply one message.
    pub fn apply(&mut self, msg: &Value) -> Result<(), ValidationError> {
        validate_message(msg, self, &self.hosts.clone())?;
        if let Some(b) = msg.get("createSurface") {
            let id = b["surfaceId"].as_str().unwrap().to_string();
            self.surfaces.insert(
                id.clone(),
                Surface {
                    id,
                    catalog: b["catalogId"].as_str().unwrap().into(),
                    components: BTreeMap::new(),
                    order: vec![],
                    data: json!({}),
                    answer: None,
                },
            );
        } else if let Some(b) = msg.get("updateComponents") {
            let s = self
                .surfaces
                .get_mut(b["surfaceId"].as_str().unwrap())
                .unwrap();
            for c in b["components"].as_array().unwrap() {
                let cid = c["id"].as_str().unwrap().to_string();
                if !s.components.contains_key(&cid) {
                    s.order.push(cid.clone());
                }
                s.components.insert(cid, c.clone());
            }
        } else if let Some(b) = msg.get("updateDataModel") {
            let s = self
                .surfaces
                .get_mut(b["surfaceId"].as_str().unwrap())
                .unwrap();
            let path = b.get("path").and_then(Value::as_str).unwrap_or("");
            set_pointer(
                &mut s.data,
                path,
                b.get("value").cloned().unwrap_or(Value::Null),
            );
        } else if let Some(b) = msg.get("deleteSurface") {
            self.surfaces.remove(b["surfaceId"].as_str().unwrap());
        }
        Ok(())
    }

    /// Record the user's answer. Returns false if the surface is unknown or already answered.
    pub fn answer(&mut self, surface_id: &str, action: &str, context: Value) -> bool {
        match self.surfaces.get_mut(surface_id) {
            Some(s) if s.answer.is_none() => {
                s.answer = Some(Answer {
                    action: action.into(),
                    context,
                });
                true
            }
            _ => false,
        }
    }

    /// Messages that recreate every unanswered surface, for a Shell that attaches late.
    pub fn replay_open(&self) -> Vec<Value> {
        self.surfaces
            .values()
            .filter(|s| s.answer.is_none())
            .flat_map(replay_surface)
            .collect()
    }

    pub fn open_ids(&self) -> Vec<String> {
        self.surfaces
            .values()
            .filter(|s| s.answer.is_none())
            .map(|s| s.id.clone())
            .collect()
    }
}

pub fn replay_surface(s: &Surface) -> Vec<Value> {
    let comps: Vec<Value> = s
        .order
        .iter()
        .filter_map(|id| s.components.get(id).cloned())
        .collect();
    vec![
        json!({"version": EMIT_VERSION, "createSurface": {"surfaceId": s.id, "catalogId": s.catalog}}),
        json!({"version": EMIT_VERSION, "updateComponents": {"surfaceId": s.id, "components": comps}}),
        json!({"version": EMIT_VERSION, "updateDataModel": {"surfaceId": s.id, "path": "/", "value": s.data}}),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers;

    #[test]
    fn a2u_021_answers_and_replay() {
        let mut store = SurfaceStore::default();
        for m in helpers::confirm("c1", "Delete build/?", None, None) {
            store.apply(&m).unwrap();
        }
        assert_eq!(store.open_ids(), vec!["c1"]);
        let replay = store.replay_open();
        assert_eq!(replay.len(), 3);
        // Replaying into a fresh store reproduces the surface.
        let mut other = SurfaceStore::default();
        for m in &replay {
            other.apply(m).unwrap();
        }
        assert_eq!(
            other.get("c1").unwrap().components,
            store.get("c1").unwrap().components
        );

        assert!(store.answer("c1", "confirm", json!({})));
        assert!(
            !store.answer("c1", "deny", json!({})),
            "answered surfaces are read-only"
        );
        assert!(store.replay_open().is_empty());
    }

    #[test]
    fn json_pointer_set() {
        let mut v = json!({});
        set_pointer(&mut v, "/a/b", json!(1));
        set_pointer(&mut v, "/a/c~1d", json!(2));
        assert_eq!(v, json!({"a": {"b": 1, "c/d": 2}}));
    }
}
