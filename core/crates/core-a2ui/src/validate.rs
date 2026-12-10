//! A2UI message validation (`A2U-002`, `A2U-012`, `A2U-023`).

use std::collections::{BTreeMap, HashSet};

use core_security::HostPolicy;
use serde_json::Value;
use thiserror::Error;

use crate::ACCEPTED_VERSIONS;
use crate::catalog::{FUNCTIONS, RefKind, lookup, supported_catalogs};

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error("message must be a JSON object")]
    NotObject,
    #[error("unsupported version {0:?}; use \"1.0\"")]
    Version(String),
    #[error(
        "message must contain exactly one of createSurface, updateComponents, updateDataModel, deleteSurface"
    )]
    Kind,
    #[error("{0}: missing or invalid field '{1}'")]
    Field(String, String),
    #[error("catalog '{0}' is not supported by this renderer")]
    Catalog(String),
    #[error("surface '{0}' does not exist")]
    UnknownSurface(String),
    #[error("surface '{0}' already exists")]
    DuplicateSurface(String),
    #[error("component '{id}': '{component}' is not in catalog '{catalog}'")]
    UnknownComponent {
        id: String,
        component: String,
        catalog: String,
    },
    #[error("component '{0}' appears twice in one update")]
    DuplicateId(String),
    #[error("component '{id}' references missing component '{target}'")]
    DanglingRef { id: String, target: String },
    #[error("unknown function '{0}'")]
    UnknownFunction(String),
    #[error("openUrl target blocked: {0}")]
    BlockedUrl(String),
    #[error("path '{0}' must be a JSON pointer starting with '/'")]
    Path(String),
}

/// What validation needs to know about existing surfaces.
pub trait SurfaceLookup {
    /// Catalog of an existing surface.
    fn catalog_of(&self, surface_id: &str) -> Option<String>;
    /// Whether a component id already exists on a surface.
    fn has_component(&self, surface_id: &str, id: &str) -> bool;
}

/// Validate one agent-to-renderer message against the current surfaces.
pub fn validate_message(
    msg: &Value,
    surfaces: &dyn SurfaceLookup,
    hosts: &HostPolicy,
) -> Result<(), ValidationError> {
    let obj = msg.as_object().ok_or(ValidationError::NotObject)?;
    let version = obj.get("version").and_then(Value::as_str).unwrap_or("");
    if !ACCEPTED_VERSIONS
        .iter()
        .any(|v| version == *v || version.starts_with(&format!("{v}.")))
    {
        return Err(ValidationError::Version(version.to_string()));
    }
    let kinds: Vec<&str> = [
        "createSurface",
        "updateComponents",
        "updateDataModel",
        "deleteSurface",
    ]
    .into_iter()
    .filter(|k| obj.contains_key(*k))
    .collect();
    if kinds.len() != 1 {
        return Err(ValidationError::Kind);
    }
    let kind = kinds[0];
    let body = obj[kind]
        .as_object()
        .ok_or_else(|| ValidationError::Field(kind.into(), "body".into()))?;
    let surface_id = body
        .get("surfaceId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ValidationError::Field(kind.into(), "surfaceId".into()))?;
    match kind {
        "createSurface" => {
            let catalog = body
                .get("catalogId")
                .and_then(Value::as_str)
                .ok_or_else(|| ValidationError::Field(kind.into(), "catalogId".into()))?;
            if !supported_catalogs().iter().any(|c| c == catalog) {
                return Err(ValidationError::Catalog(catalog.into()));
            }
            if surfaces.catalog_of(surface_id).is_some() {
                return Err(ValidationError::DuplicateSurface(surface_id.into()));
            }
        }
        "updateComponents" => {
            let catalog = surfaces
                .catalog_of(surface_id)
                .ok_or_else(|| ValidationError::UnknownSurface(surface_id.into()))?;
            let comps = body
                .get("components")
                .and_then(Value::as_array)
                .ok_or_else(|| ValidationError::Field(kind.into(), "components".into()))?;
            let mut ids = HashSet::new();
            let mut refs: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for comp in comps {
                let id = comp
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ValidationError::Field("component".into(), "id".into()))?;
                if !ids.insert(id.to_string()) {
                    return Err(ValidationError::DuplicateId(id.into()));
                }
                let name = comp
                    .get("component")
                    .and_then(Value::as_str)
                    .ok_or_else(|| ValidationError::Field(id.into(), "component".into()))?;
                let spec =
                    lookup(&catalog, name).ok_or_else(|| ValidationError::UnknownComponent {
                        id: id.into(),
                        component: name.into(),
                        catalog: catalog.clone(),
                    })?;
                for r in spec.required {
                    if comp.get(*r).is_none_or(Value::is_null) {
                        return Err(ValidationError::Field(id.into(), (*r).into()));
                    }
                }
                for (prop, kind) in spec.refs {
                    match (comp.get(*prop), kind) {
                        (Some(Value::String(t)), RefKind::One) => {
                            refs.entry(id.into()).or_default().push(t.clone())
                        }
                        (Some(Value::Array(a)), RefKind::Many) => {
                            for t in a {
                                let t = t.as_str().ok_or_else(|| {
                                    ValidationError::Field(id.into(), (*prop).into())
                                })?;
                                refs.entry(id.into()).or_default().push(t.into());
                            }
                        }
                        // Template children: {"componentId": ..., "path": ...}
                        (Some(Value::Object(o)), RefKind::Many)
                            if o.get("componentId").is_some_and(Value::is_string) =>
                        {
                            refs.entry(id.into())
                                .or_default()
                                .push(o["componentId"].as_str().unwrap().into());
                        }
                        (None, _) => {}
                        _ => return Err(ValidationError::Field(id.into(), (*prop).into())),
                    }
                }
                check_functions(comp, hosts)?;
            }
            for (id, targets) in refs {
                for t in targets {
                    if !ids.contains(&t) && !surfaces.has_component(surface_id, &t) {
                        return Err(ValidationError::DanglingRef { id, target: t });
                    }
                }
            }
        }
        "updateDataModel" => {
            surfaces
                .catalog_of(surface_id)
                .ok_or_else(|| ValidationError::UnknownSurface(surface_id.into()))?;
            if let Some(p) = body.get("path") {
                let p = p.as_str().unwrap_or("");
                if !(p.is_empty() || p.starts_with('/')) {
                    return Err(ValidationError::Path(p.into()));
                }
            }
        }
        "deleteSurface" => {
            surfaces
                .catalog_of(surface_id)
                .ok_or_else(|| ValidationError::UnknownSurface(surface_id.into()))?;
        }
        _ => unreachable!(),
    }
    Ok(())
}

/// Every function call (`{"@call": name, "args": ...}`, or v0.9 `"call"`) must be a catalog
/// function; `openUrl` targets must pass the host policy (`A2U-023`).
fn check_functions(v: &Value, hosts: &HostPolicy) -> Result<(), ValidationError> {
    match v {
        Value::Object(o) => {
            if let Some(name) = o
                .get("@call")
                .or_else(|| o.get("call"))
                .and_then(Value::as_str)
            {
                if !FUNCTIONS.contains(&name) {
                    return Err(ValidationError::UnknownFunction(name.into()));
                }
                if name == "openUrl" {
                    if let Some(url) = o
                        .get("args")
                        .and_then(|a| a.get("url"))
                        .and_then(Value::as_str)
                    {
                        hosts
                            .check_url(url)
                            .map_err(|e| ValidationError::BlockedUrl(e.to_string()))?;
                    }
                }
            }
            o.values().try_for_each(|x| check_functions(x, hosts))
        }
        Value::Array(a) => a.iter().try_for_each(|x| check_functions(x, hosts)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::IDE_CATALOG_ID;
    use serde_json::json;

    struct One(Option<&'static str>);
    impl SurfaceLookup for One {
        fn catalog_of(&self, id: &str) -> Option<String> {
            (id == "s").then(|| self.0.unwrap_or(IDE_CATALOG_ID).to_string())
        }
        fn has_component(&self, _: &str, id: &str) -> bool {
            id == "existing"
        }
    }

    fn check(v: Value) -> Result<(), ValidationError> {
        validate_message(&v, &One(None), &HostPolicy::default())
    }

    #[test]
    fn a2u_002_valid_messages_pass() {
        check(
            json!({"version":"v1.0","createSurface":{"surfaceId":"t","catalogId":IDE_CATALOG_ID}}),
        )
        .unwrap();
        check(json!({"version":"v0.9","updateComponents":{"surfaceId":"s","components":[
            {"id":"root","component":"Column","children":["q","ok","existing"]},
            {"id":"q","component":"Text","text":"Proceed?"},
            {"id":"ok","component":"Button","child":"okl","action":{"event":{"name":"submit","context":{}}}},
            {"id":"okl","component":"Text","text":"OK"}
        ]}})).unwrap();
        check(json!({"version":"v1.0","updateDataModel":{"surfaceId":"s","path":"/answer","value":"x"}})).unwrap();
        check(json!({"version":"v1.0","deleteSurface":{"surfaceId":"s"}})).unwrap();
    }

    #[test]
    fn a2u_002_errors_are_specific() {
        assert_eq!(
            check(json!({"version":"v0.8","deleteSurface":{"surfaceId":"s"}})),
            Err(ValidationError::Version("v0.8".into()))
        );
        assert_eq!(check(json!({"version":"v1.0"})), Err(ValidationError::Kind));
        assert!(matches!(
            check(
                json!({"version":"v1.0","updateComponents":{"surfaceId":"nope","components":[]}})
            ),
            Err(ValidationError::UnknownSurface(_))
        ));
        assert!(matches!(
            check(
                json!({"version":"v1.0","updateComponents":{"surfaceId":"s","components":[{"id":"a","component":"Card","child":"ghost"}]}})
            ),
            Err(ValidationError::DanglingRef { .. })
        ));
        assert!(matches!(
            check(
                json!({"version":"v1.0","updateComponents":{"surfaceId":"s","components":[{"id":"a","component":"Text"}]}})
            ),
            Err(ValidationError::Field(..))
        ));
    }

    #[test]
    fn a2u_012_unadvertised_catalogs_and_components_rejected() {
        assert!(matches!(
            check(
                json!({"version":"v1.0","createSurface":{"surfaceId":"t","catalogId":"https://evil/catalog"}})
            ),
            Err(ValidationError::Catalog(_))
        ));
        let basic_only = One(Some(crate::catalog::BASIC_CATALOG_ID));
        let r = validate_message(
            &json!({"version":"v1.0","updateComponents":{"surfaceId":"s","components":[{"id":"a","component":"CodeSnippet","code":"x"}]}}),
            &basic_only,
            &HostPolicy::default(),
        );
        assert!(matches!(r, Err(ValidationError::UnknownComponent { .. })));
        assert!(matches!(
            check(
                json!({"version":"v1.0","updateComponents":{"surfaceId":"s","components":[{"id":"a","component":"HtmlFrame","src":"x"}]}})
            ),
            Err(ValidationError::UnknownComponent { .. })
        ));
    }

    #[test]
    fn a2u_023_open_url_obeys_host_policy() {
        let msg = |url: &str| {
            json!({"version":"v1.0","updateComponents":{"surfaceId":"s","components":[
            {"id":"b","component":"Button","child":"existing","action":{"call":"openUrl","args":{"url":url}}}]}})
        };
        check(msg("https://codeberg.org/x")).unwrap();
        assert!(matches!(
            check(msg("https://github.com/x")),
            Err(ValidationError::BlockedUrl(_))
        ));
        assert!(matches!(
            check(msg("javascript:alert(1)")),
            Err(ValidationError::BlockedUrl(_))
        ));
        let eval = json!({"version":"v1.0","updateComponents":{"surfaceId":"s","components":[{"id":"b","component":"Button","child":"existing","action":{"call":"eval","args":{}}}]}});
        assert!(matches!(
            check(eval),
            Err(ValidationError::UnknownFunction(_))
        ));
        let eval_v1 = json!({"version":"1.0","updateComponents":{"surfaceId":"s","components":[{"id":"b","component":"Button","child":"existing","action":{"functionCall":{"@call":"eval","args":{}}}}]}});
        assert!(matches!(
            check(eval_v1),
            Err(ValidationError::UnknownFunction(_))
        ));
    }

    #[test]
    fn a2u_002_v1_0_wire_format_is_accepted() {
        // Shapes from the published v1.0 specification: "1.0" version,
        // @path bindings, @checks with @call conditions.
        check(json!({"version":"1.0","updateComponents":{"surfaceId":"s","components":[
            {"id":"f","component":"TextField","label":"Email","value":{"@path":"/contact/email"},
             "@checks":[{"condition":{"@call":"required","args":{"value":{"@path":"/contact/email"}}},"message":"Email is required."}]}
        ]}}))
        .unwrap();
        assert_eq!(crate::binding_path(&json!({"@path": "/a"})), Some("/a"));
        assert_eq!(crate::binding_path(&json!({"path": "/a"})), Some("/a"));
        assert_eq!(crate::binding_path(&json!({"path": "/a", "x": 1})), None);
        assert!(matches!(
            check(json!({"version":"0.8","deleteSurface":{"surfaceId":"s"}})),
            Err(ValidationError::Version(_))
        ));
    }
}
