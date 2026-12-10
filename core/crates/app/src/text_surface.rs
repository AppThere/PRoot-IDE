//! Renders A2UI surfaces as text for the terminal Shell: a question, a few
//! inputs and a numbered list of actions.

use std::collections::BTreeMap;

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// Pick one (or several) of `options` and store at `path`.
    Choice {
        path: String,
        options: Vec<(String, Value)>,
        multiple: bool,
    },
    Text {
        path: String,
        label: String,
    },
    Check {
        path: String,
        label: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Action {
    pub label: String,
    pub name: String,
    /// Unresolved context; see [`TextSurface::resolve`].
    pub context: Value,
}

#[derive(Debug, Clone, Default)]
pub struct TextSurface {
    pub id: String,
    components: BTreeMap<String, Value>,
    pub data: Value,
    pub has_components: bool,
    pub has_data: bool,
}

#[derive(Debug, Default)]
pub struct Surfaces {
    open: BTreeMap<String, TextSurface>,
}

impl Surfaces {
    /// Applies a message; returns the id of a surface that is now complete
    /// (components and data both received).
    pub fn apply(&mut self, msg: &Value) -> Option<String> {
        if let Some(c) = msg.get("createSurface") {
            let id = c["surfaceId"].as_str()?.to_string();
            self.open.insert(
                id.clone(),
                TextSurface {
                    id,
                    data: json!({}),
                    ..Default::default()
                },
            );
            return None;
        }
        if let Some(d) = msg.get("deleteSurface") {
            self.open.remove(d["surfaceId"].as_str()?);
            return None;
        }
        let (body, is_data) = match (msg.get("updateComponents"), msg.get("updateDataModel")) {
            (Some(b), _) => (b, false),
            (_, Some(b)) => (b, true),
            _ => return None,
        };
        let id = body["surfaceId"].as_str()?;
        let s = self.open.get_mut(id)?;
        if is_data {
            let path = body["path"].as_str().unwrap_or("/");
            set_pointer(
                &mut s.data,
                path,
                body.get("value").cloned().unwrap_or(Value::Null),
            );
            s.has_data = true;
        } else {
            for c in body["components"].as_array()? {
                if let Some(cid) = c["id"].as_str() {
                    s.components.insert(cid.to_string(), c.clone());
                }
            }
            s.has_components = true;
        }
        (s.has_components && s.has_data).then(|| id.to_string())
    }

    pub fn take(&mut self, id: &str) -> Option<TextSurface> {
        self.open.remove(id)
    }
}

pub fn set_pointer(root: &mut Value, path: &str, value: Value) {
    if path == "/" || path.is_empty() {
        *root = value;
        return;
    }
    let mut cur = root;
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    for (i, p) in parts.iter().enumerate() {
        if !cur.is_object() {
            *cur = json!({});
        }
        let key = p.replace("~1", "/").replace("~0", "~");
        if i == parts.len() - 1 {
            cur[key.as_str()] = value;
            return;
        }
        cur = cur.as_object_mut().unwrap().entry(key).or_insert(json!({}));
    }
}

fn get_pointer<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    if path == "/" {
        Some(root)
    } else {
        root.pointer(path)
    }
}

impl TextSurface {
    fn text_of(&self, id: &str) -> String {
        let Some(c) = self.components.get(id) else {
            return String::new();
        };
        match c["component"].as_str() {
            Some("Text") => self.literal(&c["text"]),
            _ => c
                .get("child")
                .and_then(Value::as_str)
                .map(|ch| self.text_of(ch))
                .unwrap_or_default(),
        }
    }

    fn literal(&self, v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Object(_) if bound(v).is_some() => {
                get_pointer(&self.data, bound(v).unwrap_or("/"))
                    .map(plain)
                    .unwrap_or_default()
            }
            other => plain(other),
        }
    }

    /// Walks the tree from `root`: text lines, inputs and actions in order.
    pub fn layout(&self) -> (Vec<String>, Vec<Input>, Vec<Action>) {
        let (mut lines, mut inputs, mut actions) = (Vec::new(), Vec::new(), Vec::new());
        let mut stack = vec!["root".to_string()];
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = stack.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(c) = self.components.get(&id) else {
                continue;
            };
            let path_of = |k: &str| bound(&c[k]).map(String::from);
            match c["component"].as_str().unwrap_or("") {
                "Text" => lines.push(self.literal(&c["text"])),
                "CodeSnippet" => lines.push(format!(
                    "    {}",
                    self.literal(&c["code"]).replace('\n', "\n    ")
                )),
                "CommandApproval" => {
                    lines.push(format!("  $ {}", self.literal(&c["command"])));
                    lines.push(format!(
                        "  in {}  [risk: {}]",
                        self.literal(&c["cwd"]),
                        self.literal(&c["risk"])
                    ));
                    if c["reason"].is_string() {
                        lines.push(format!("  {}", self.literal(&c["reason"])));
                    }
                }
                "ChoicePicker" | "MultipleChoice" => {
                    if let Some(path) = path_of("value") {
                        let options = c["options"]
                            .as_array()
                            .map(|os| {
                                os.iter()
                                    .map(|o| (self.literal(&o["label"]), o["value"].clone()))
                                    .collect()
                            })
                            .unwrap_or_default();
                        inputs.push(Input::Choice {
                            path,
                            options,
                            multiple: c["variant"] == "multipleSelection",
                        });
                    }
                }
                "TextField" => {
                    if let Some(path) = path_of("value") {
                        inputs.push(Input::Text {
                            path,
                            label: self.literal(&c["label"]),
                        });
                    }
                }
                "CheckBox" => {
                    if let Some(path) = path_of("value") {
                        inputs.push(Input::Check {
                            path,
                            label: self.literal(&c["label"]),
                        });
                    }
                }
                "Button" => {
                    let ev = &c["action"]["event"];
                    if let Some(name) = ev["name"].as_str() {
                        let label = c["child"]
                            .as_str()
                            .map(|ch| self.text_of(ch))
                            .unwrap_or_else(|| name.to_string());
                        actions.push(Action {
                            label,
                            name: name.to_string(),
                            context: ev.get("context").cloned().unwrap_or(json!({})),
                        });
                    }
                    continue; // the label child is part of the button
                }
                _ => {}
            }
            let mut kids: Vec<String> = Vec::new();
            if let Some(ch) = c["child"].as_str() {
                kids.push(ch.to_string());
            }
            if let Some(arr) = c["children"].as_array() {
                kids.extend(arr.iter().filter_map(|v| v.as_str().map(String::from)));
            }
            stack.extend(kids.into_iter().rev());
        }
        (lines, inputs, actions)
    }

    /// Replaces `{"@path": ...}` bindings in an action context with data values.
    pub fn resolve(&self, context: &Value) -> Value {
        match context {
            Value::Object(_) if bound(context).is_some() => {
                get_pointer(&self.data, bound(context).unwrap())
                    .cloned()
                    .unwrap_or(Value::Null)
            }
            Value::Object(o) => Value::Object(
                o.iter()
                    .map(|(k, v)| (k.clone(), self.resolve(v)))
                    .collect(),
            ),
            Value::Array(a) => Value::Array(a.iter().map(|v| self.resolve(v)).collect()),
            other => other.clone(),
        }
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The pointer of a data binding: `{"@path": ..}` (A2UI v1.0) or `{"path": ..}` (v0.9).
fn bound(v: &Value) -> Option<&str> {
    let o = v.as_object().filter(|o| o.len() == 1)?;
    o.get("@path").or_else(|| o.get("path"))?.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_a2ui_like::*;

    /// Messages shaped like core-a2ui's helpers emit, kept inline so this
    /// crate stays a thin protocol client.
    mod core_a2ui_like {
        use serde_json::{Value, json};
        pub fn approval() -> Vec<Value> {
            vec![
                json!({"version": "1.0", "createSurface": {"surfaceId": "s1", "catalogId": "app:ide-catalog/v1"}}),
                json!({"version": "1.0", "updateComponents": {"surfaceId": "s1", "components": [
                    {"id": "root", "component": "Card", "child": "body"},
                    {"id": "body", "component": "Column", "children": ["cmd", "always", "actions"]},
                    {"id": "cmd", "component": "CommandApproval", "command": "cargo test", "cwd": "/ws", "risk": "mutating"},
                    {"id": "always", "component": "CheckBox", "label": "Always allow this command", "value": {"@path": "/always"}},
                    {"id": "actions", "component": "Row", "children": ["approve", "deny"]},
                    {"id": "approve", "component": "Button", "child": "approve-label", "action": {"event": {"name": "approve", "context": {"always": {"path": "/always"}}}}},
                    {"id": "approve-label", "component": "Text", "text": "Run"},
                    {"id": "deny", "component": "Button", "child": "deny-label", "action": {"event": {"name": "deny", "context": {}}}},
                    {"id": "deny-label", "component": "Text", "text": "Deny"}
                ]}}),
                json!({"version": "1.0", "updateDataModel": {"surfaceId": "s1", "path": "/", "value": {"always": false}}}),
            ]
        }
    }

    #[test]
    fn a2u_renders_an_approval_as_text_and_resolves_context() {
        let mut s = Surfaces::default();
        let msgs = approval();
        assert_eq!(s.apply(&msgs[0]), None);
        assert_eq!(s.apply(&msgs[1]), None);
        assert_eq!(s.apply(&msgs[2]).as_deref(), Some("s1"));
        let mut surface = s.take("s1").unwrap();
        let (lines, inputs, actions) = surface.layout();
        assert_eq!(lines[0], "  $ cargo test");
        assert!(matches!(&inputs[0], Input::Check { path, .. } if path == "/always"));
        assert_eq!(
            actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(),
            ["Run", "Deny"]
        );
        set_pointer(&mut surface.data, "/always", json!(true));
        assert_eq!(
            surface.resolve(&actions[0].context),
            json!({"always": true})
        );
    }

    #[test]
    fn pointer_writes_create_objects() {
        let mut v = json!({});
        set_pointer(&mut v, "/a/b", json!(1));
        assert_eq!(v, json!({"a": {"b": 1}}));
    }
}
