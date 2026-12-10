//! Helper tools compiled into A2UI (`A2U-001`).
//!
//! Small local models rarely emit long, valid A2UI JSON, so by default the
//! agent calls `ask.choice`, `ask.confirm`, `ask.form` or `ask.approve` with a
//! few typed arguments and the Core builds the surface. Every surface fires
//! `submit` (with the data model as context) or `cancel`.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::EMIT_VERSION;
use crate::catalog::IDE_CATALOG_ID;

fn create(id: &str) -> Value {
    json!({"version": EMIT_VERSION, "createSurface": {"surfaceId": id, "catalogId": IDE_CATALOG_ID}})
}

fn components(id: &str, comps: Vec<Value>) -> Value {
    json!({"version": EMIT_VERSION, "updateComponents": {"surfaceId": id, "components": comps}})
}

fn data(id: &str, value: Value) -> Value {
    json!({"version": EMIT_VERSION, "updateDataModel": {"surfaceId": id, "path": "/", "value": value}})
}

fn text(id: &str, t: &str, variant: Option<&str>) -> Value {
    let mut v = json!({"id": id, "component": "Text", "text": t});
    if let Some(var) = variant {
        v["variant"] = json!(var);
    }
    v
}

fn button(id: &str, label: &str, action: &str, primary: bool, context: Value) -> [Value; 2] {
    let label_id = format!("{id}-label");
    [
        json!({"id": id, "component": "Button", "child": label_id, "variant": if primary { "primary" } else { "borderless" }, "action": {"event": {"name": action, "context": context}}}),
        text(&label_id, label, None),
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceOption {
    pub label: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// `ask.choice` arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChoiceArgs {
    pub question: String,
    pub options: Vec<ChoiceOption>,
    /// Value of the recommended option, preselected and marked.
    #[serde(default)]
    pub recommended: Option<String>,
    #[serde(default)]
    pub multiple: bool,
    /// Offer a free-text answer as well (grilling questions, section 10.2).
    #[serde(default, rename = "allowFreeText")]
    pub allow_free_text: bool,
}

pub fn choice(id: &str, args: &ChoiceArgs) -> Vec<Value> {
    let options: Vec<Value> = args
        .options
        .iter()
        .map(|o| {
            let mut label = o.label.clone();
            if args.recommended.as_deref() == Some(o.value.as_str()) {
                label.push_str(" (recommended)");
            }
            if let Some(d) = &o.description {
                label = format!("{label}: {d}");
            }
            json!({"label": label, "value": o.value})
        })
        .collect();
    let mut children = vec!["q".to_string(), "picker".to_string()];
    let mut comps = vec![
        text("q", &args.question, Some("h4")),
        json!({"id": "picker", "component": "ChoicePicker", "options": options, "value": {"@path": "/choice"}, "variant": if args.multiple { "multipleSelection" } else { "mutuallyExclusive" }}),
    ];
    if args.allow_free_text {
        children.push("other".into());
        comps.push(json!({"id": "other", "component": "TextField", "label": "Other answer", "value": {"@path": "/other"}}));
    }
    children.push("actions".into());
    comps.push(json!({"id": "actions", "component": "Row", "children": ["submit", "cancel"], "justify": "end"}));
    comps.extend(button(
        "submit",
        "Answer",
        "submit",
        true,
        json!({"choice": {"@path": "/choice"}, "other": {"@path": "/other"}}),
    ));
    comps.extend(button("cancel", "Skip", "cancel", false, json!({})));
    comps.insert(
        0,
        json!({"id": "root", "component": "Card", "child": "body"}),
    );
    comps.insert(
        1,
        json!({"id": "body", "component": "Column", "children": children}),
    );
    let initial = match &args.recommended {
        Some(r) => json!([r]),
        None => json!([]),
    };
    vec![
        create(id),
        components(id, comps),
        data(id, json!({"choice": initial, "other": ""})),
    ]
}

pub fn confirm(
    id: &str,
    question: &str,
    confirm_label: Option<&str>,
    deny_label: Option<&str>,
) -> Vec<Value> {
    let mut comps = vec![
        json!({"id": "root", "component": "Card", "child": "body"}),
        json!({"id": "body", "component": "Column", "children": ["q", "actions"]}),
        text("q", question, None),
        json!({"id": "actions", "component": "Row", "children": ["confirm", "deny"], "justify": "end"}),
    ];
    comps.extend(button(
        "confirm",
        confirm_label.unwrap_or("Yes"),
        "confirm",
        true,
        json!({}),
    ));
    comps.extend(button(
        "deny",
        deny_label.unwrap_or("No"),
        "deny",
        false,
        json!({}),
    ));
    vec![create(id), components(id, comps), data(id, json!({}))]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormField {
    pub id: String,
    pub label: String,
    /// text, number, checkbox or date.
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<Value>,
}

fn default_kind() -> String {
    "text".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FormArgs {
    pub title: String,
    pub fields: Vec<FormField>,
}

pub fn form(id: &str, args: &FormArgs) -> Vec<Value> {
    let mut comps = vec![
        json!({"id": "root", "component": "Card", "child": "body"}),
        text("title", &args.title, Some("h4")),
    ];
    let mut children = vec!["title".to_string()];
    let mut model = serde_json::Map::new();
    let mut context = serde_json::Map::new();
    for f in &args.fields {
        let cid = format!("field-{}", f.id);
        let path = format!("/{}", f.id);
        let label = if f.required {
            format!("{} *", f.label)
        } else {
            f.label.clone()
        };
        let comp = match f.kind.as_str() {
            "checkbox" => {
                json!({"id": cid, "component": "CheckBox", "label": label, "value": {"@path": path}})
            }
            "date" => {
                json!({"id": cid, "component": "DateTimeInput", "value": {"@path": path}, "enableDate": true, "enableTime": false})
            }
            "number" => {
                json!({"id": cid, "component": "TextField", "label": label, "value": {"@path": path}, "variant": "number"})
            }
            _ => {
                json!({"id": cid, "component": "TextField", "label": label, "value": {"@path": path}})
            }
        };
        let mut comp = comp;
        if f.required {
            comp["@checks"] = json!([{"condition": {"@call": "required", "args": {"value": {"@path": path}}}, "message": format!("{} is required", f.label)}]);
        }
        comps.push(comp);
        children.push(cid);
        model.insert(
            f.id.clone(),
            f.default.clone().unwrap_or(if f.kind == "checkbox" {
                json!(false)
            } else {
                json!("")
            }),
        );
        context.insert(f.id.clone(), json!({"@path": path}));
    }
    children.push("actions".into());
    comps.insert(
        1,
        json!({"id": "body", "component": "Column", "children": children}),
    );
    comps.push(json!({"id": "actions", "component": "Row", "children": ["submit", "cancel"], "justify": "end"}));
    comps.extend(button(
        "submit",
        "Submit",
        "submit",
        true,
        Value::Object(context),
    ));
    comps.extend(button("cancel", "Cancel", "cancel", false, json!({})));
    vec![
        create(id),
        components(id, comps),
        data(id, Value::Object(model)),
    ]
}

/// `ask.approve`: the command approval surface (`AGT-020`, `A2U-011`).
pub fn approve_command(
    id: &str,
    command: &str,
    cwd: &str,
    risk: &str,
    reason: Option<&str>,
) -> Vec<Value> {
    let mut comps = vec![
        json!({"id": "root", "component": "Card", "child": "body"}),
        json!({"id": "body", "component": "Column", "children": ["cmd", "always", "actions"]}),
        json!({"id": "cmd", "component": "CommandApproval", "command": command, "cwd": cwd, "risk": risk, "reason": reason}),
        json!({"id": "always", "component": "CheckBox", "label": "Always allow this command", "value": {"@path": "/always"}}),
        json!({"id": "actions", "component": "Row", "children": ["approve", "deny"], "justify": "end"}),
    ];
    if risk == "destructive" {
        // Destructive commands always ask (AGT-021): no "always allow".
        comps[1]["children"] = json!(["cmd", "actions"]);
        comps.remove(3);
    }
    comps.extend(button(
        "approve",
        "Run",
        "approve",
        true,
        json!({"always": {"@path": "/always"}}),
    ));
    comps.extend(button("deny", "Deny", "deny", false, json!({})));
    vec![
        create(id),
        components(id, comps),
        data(id, json!({"always": false})),
    ]
}

/// Approval for a non-command action (file write outside the workspace, network, budget).
pub fn approve_action(id: &str, title: &str, detail: &str) -> Vec<Value> {
    let mut comps = vec![
        json!({"id": "root", "component": "Card", "child": "body"}),
        json!({"id": "body", "component": "Column", "children": ["title", "detail", "actions"]}),
        text("title", title, Some("h4")),
        json!({"id": "detail", "component": "CodeSnippet", "code": detail}),
        json!({"id": "actions", "component": "Row", "children": ["approve", "deny"], "justify": "end"}),
    ];
    comps.extend(button("approve", "Allow", "approve", true, json!({})));
    comps.extend(button("deny", "Deny", "deny", false, json!({})));
    vec![create(id), components(id, comps), data(id, json!({}))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SurfaceStore;

    fn valid(msgs: &[Value]) {
        let mut s = SurfaceStore::default();
        for m in msgs {
            s.apply(m).unwrap_or_else(|e| panic!("{e}: {m}"));
        }
    }

    #[test]
    fn a2u_001_helpers_compile_to_valid_a2ui() {
        valid(&choice(
            "c",
            &ChoiceArgs {
                question: "Which storage?".into(),
                options: vec![
                    ChoiceOption {
                        label: "SQLite".into(),
                        value: "sqlite".into(),
                        description: Some("embedded".into()),
                    },
                    ChoiceOption {
                        label: "Files".into(),
                        value: "files".into(),
                        description: None,
                    },
                ],
                recommended: Some("sqlite".into()),
                multiple: false,
                allow_free_text: true,
            },
        ));
        valid(&confirm("k", "Continue?", None, None));
        valid(&form(
            "f",
            &FormArgs {
                title: "Release".into(),
                fields: vec![
                    FormField {
                        id: "version".into(),
                        label: "Version".into(),
                        kind: "text".into(),
                        required: true,
                        default: None,
                    },
                    FormField {
                        id: "draft".into(),
                        label: "Draft".into(),
                        kind: "checkbox".into(),
                        required: false,
                        default: None,
                    },
                ],
            },
        ));
        valid(&approve_command("a", "cargo test", "/p", "mutating", None));
        valid(&approve_command(
            "d",
            "rm -rf build",
            "/p",
            "destructive",
            Some("clean"),
        ));
        valid(&approve_action(
            "b",
            "Token budget reached",
            "200000 tokens used",
        ));
    }

    #[test]
    fn agt_021_destructive_approval_has_no_always_allow() {
        let msgs = approve_command("d", "git reset --hard", "/p", "destructive", None);
        assert!(!msgs[1].to_string().contains("Always allow"));
        let msgs = approve_command("m", "cargo build", "/p", "mutating", None);
        assert!(msgs[1].to_string().contains("Always allow"));
    }
}
