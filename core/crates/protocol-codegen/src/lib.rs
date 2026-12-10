//! Shell-protocol code generator (`ARC-011`).
//!
//! Reads `protocol/shell-protocol.schema.json` and writes:
//! * `core/crates/core-protocol/src/generated.rs` (serde), and
//! * `shell/shell-protocol/src/commonMain/kotlin/app/shell/protocol/Generated.kt` (kotlinx.serialization).
//!
//! It supports the JSON Schema subset the protocol uses: objects with
//! `properties`/`required`, string enums, `oneOf` unions tagged by a `const`
//! property named in `x-discriminator`, arrays, `$ref`, primitives, maps
//! (`additionalProperties`) and `x-any` for free-form JSON. Anything else is an
//! error, so the schema cannot silently drift into something one side cannot
//! express.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};

pub struct Paths {
    pub schema: PathBuf,
    pub rust_out: PathBuf,
    pub kotlin_out: PathBuf,
}

impl Paths {
    pub fn from_repo_root(root: PathBuf) -> Self {
        Self {
            schema: root.join("protocol/shell-protocol.schema.json"),
            rust_out: root.join("core/crates/core-protocol/src/generated.rs"),
            kotlin_out: root
                .join("shell/shell-protocol/src/commonMain/kotlin/app/shell/protocol/Generated.kt"),
        }
    }
}

/// The repository root, derived from this crate's location.
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("repo root")
}

/// Generate both outputs. With `check`, nothing is written and the stale paths are returned.
pub fn run(paths: &Paths, check: bool) -> Result<Vec<PathBuf>> {
    let text = std::fs::read_to_string(&paths.schema)
        .with_context(|| format!("reading {}", paths.schema.display()))?;
    let schema = Schema::parse(&text)?;
    let mut stale = Vec::new();
    for (path, content) in [
        (&paths.rust_out, schema.rust()?),
        (&paths.kotlin_out, schema.kotlin()?),
    ] {
        let current = std::fs::read_to_string(path).unwrap_or_default();
        if current != content {
            if check {
                stale.push(path.clone());
            } else {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(path, content)?;
            }
        }
    }
    Ok(stale)
}

#[derive(Debug, Clone, PartialEq)]
enum Ty {
    String,
    Bool,
    I64,
    U64,
    F64,
    Any,
    Ref(String),
    Array(Box<Ty>),
    Map(Box<Ty>),
}

#[derive(Debug)]
struct Field {
    json_name: String,
    ty: Ty,
    required: bool,
    doc: Option<String>,
}

#[derive(Debug)]
enum Def {
    Object {
        fields: Vec<Field>,
    },
    Enum {
        values: Vec<String>,
    },
    Union {
        discriminator: String,
        variants: Vec<(String, String)>,
    }, // (tag, def name)
}

#[derive(Debug)]
struct Method {
    name: String,
    params: String,
    result: Option<String>,
    doc: Option<String>,
}

pub struct Schema {
    version: String,
    defs: BTreeMap<String, (Def, Option<String>)>,
    methods: Vec<Method>,
    notifications: Vec<Method>,
    /// Variant def name -> (union name, discriminator, tag).
    variant_of: BTreeMap<String, (String, String, String)>,
}

fn doc_of(v: &Value) -> Option<String> {
    v.get("description")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn parse_ty(v: &Value, ctx: &str) -> Result<Ty> {
    if v.get("x-any").and_then(Value::as_bool) == Some(true) {
        return Ok(Ty::Any);
    }
    if let Some(r) = v.get("$ref").and_then(Value::as_str) {
        let name = r
            .strip_prefix("#/$defs/")
            .ok_or_else(|| anyhow!("{ctx}: unsupported $ref {r}"))?;
        return Ok(Ty::Ref(name.to_string()));
    }
    match v.get("type").and_then(Value::as_str) {
        Some("string") if v.get("enum").is_none() => Ok(Ty::String),
        Some("boolean") => Ok(Ty::Bool),
        Some("number") => Ok(Ty::F64),
        Some("integer") => match v.get("format").and_then(Value::as_str) {
            Some("uint64") => Ok(Ty::U64),
            Some("int64") | None => Ok(Ty::I64),
            Some(f) => bail!("{ctx}: unsupported integer format {f}"),
        },
        Some("array") => Ok(Ty::Array(Box::new(parse_ty(
            v.get("items")
                .ok_or_else(|| anyhow!("{ctx}: array without items"))?,
            ctx,
        )?))),
        Some("object") => match v.get("additionalProperties") {
            Some(ap) if ap.is_object() => Ok(Ty::Map(Box::new(parse_ty(ap, ctx)?))),
            _ => bail!("{ctx}: inline objects are not supported; add a $defs entry"),
        },
        _ => bail!("{ctx}: unsupported property schema {v}"),
    }
}

impl Schema {
    pub fn parse(text: &str) -> Result<Self> {
        let root: Value = serde_json::from_str(text)?;
        let version = root
            .get("x-protocol-version")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing x-protocol-version"))?
            .to_string();
        let raw_defs = root
            .get("$defs")
            .and_then(Value::as_object)
            .ok_or_else(|| anyhow!("missing $defs"))?;
        let mut defs = BTreeMap::new();
        let mut variant_of = BTreeMap::new();
        for (name, v) in raw_defs {
            let doc = doc_of(v);
            let def = if let Some(one_of) = v.get("oneOf").and_then(Value::as_array) {
                let discriminator = v
                    .get("x-discriminator")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("{name}: oneOf needs x-discriminator"))?
                    .to_string();
                let mut variants = Vec::new();
                for item in one_of {
                    let Ty::Ref(vname) = parse_ty(item, name)? else {
                        bail!("{name}: oneOf members must be $refs")
                    };
                    let vdef = raw_defs
                        .get(&vname)
                        .ok_or_else(|| anyhow!("{name}: unknown variant {vname}"))?;
                    let tag = vdef
                        .pointer(&format!("/properties/{discriminator}/const"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            anyhow!("{vname}: missing const discriminator '{discriminator}'")
                        })?
                        .to_string();
                    if variant_of
                        .insert(
                            vname.clone(),
                            (name.clone(), discriminator.clone(), tag.clone()),
                        )
                        .is_some()
                    {
                        bail!("{vname} is a variant of more than one union");
                    }
                    variants.push((tag, vname));
                }
                Def::Union {
                    discriminator,
                    variants,
                }
            } else if let Some(values) = v.get("enum").and_then(Value::as_array) {
                Def::Enum {
                    values: values
                        .iter()
                        .map(|x| {
                            x.as_str()
                                .map(str::to_string)
                                .ok_or_else(|| anyhow!("{name}: enum values must be strings"))
                        })
                        .collect::<Result<_>>()?,
                }
            } else if v.get("type").and_then(Value::as_str) == Some("object") {
                let props = v
                    .get("properties")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let required: Vec<&str> = v
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let mut fields = Vec::new();
                for (pname, pv) in &props {
                    if pv.get("const").is_some() {
                        continue; // discriminator, handled by the union
                    }
                    fields.push(Field {
                        json_name: pname.clone(),
                        ty: parse_ty(pv, &format!("{name}.{pname}"))?,
                        required: required.contains(&pname.as_str()),
                        doc: doc_of(pv),
                    });
                }
                for r in &required {
                    if !props.contains_key(*r) {
                        bail!("{name}: required property {r} is not defined");
                    }
                }
                Def::Object { fields }
            } else {
                bail!("{name}: unsupported definition");
            };
            defs.insert(name.clone(), (def, doc));
        }
        let parse_methods = |key: &str, with_result: bool| -> Result<Vec<Method>> {
            let mut out = Vec::new();
            if let Some(m) = root.get(key).and_then(Value::as_object) {
                for (mname, mv) in m {
                    let params = mv
                        .get("params")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("{mname}: missing params"))?
                        .to_string();
                    let result = mv.get("result").and_then(Value::as_str).map(str::to_string);
                    if with_result && result.is_none() {
                        bail!("{mname}: missing result");
                    }
                    out.push(Method {
                        name: mname.clone(),
                        params,
                        result,
                        doc: doc_of_map(mv.as_object()),
                    });
                }
            }
            Ok(out)
        };
        let methods = parse_methods("x-methods", true)?;
        let notifications = parse_methods("x-notifications", false)?;
        let schema = Schema {
            version,
            defs,
            methods,
            notifications,
            variant_of,
        };
        schema.check_refs()?;
        Ok(schema)
    }

    fn check_refs(&self) -> Result<()> {
        fn walk(ty: &Ty, defs: &BTreeMap<String, (Def, Option<String>)>, ctx: &str) -> Result<()> {
            match ty {
                Ty::Ref(n) if !defs.contains_key(n) => bail!("{ctx}: unknown $ref {n}"),
                Ty::Array(t) | Ty::Map(t) => walk(t, defs, ctx),
                _ => Ok(()),
            }
        }
        for (name, (def, _)) in &self.defs {
            if let Def::Object { fields } = def {
                for f in fields {
                    walk(&f.ty, &self.defs, name)?;
                }
            }
        }
        for m in self.methods.iter().chain(&self.notifications) {
            for t in std::iter::once(&m.params).chain(m.result.as_ref()) {
                if !self.defs.contains_key(t) {
                    bail!("{}: unknown type {t}", m.name);
                }
            }
        }
        Ok(())
    }

    /// Whether a Rust struct can derive `Default` (unions cannot).
    fn defaultable(&self, name: &str, depth: usize) -> bool {
        fn ty_ok(s: &Schema, t: &Ty, depth: usize) -> bool {
            match t {
                Ty::Ref(n) => s.defaultable(n, depth + 1),
                _ => true,
            }
        }
        if depth > 32 {
            return false;
        }
        match self.defs.get(name) {
            Some((Def::Object { fields }, _)) => fields
                .iter()
                .all(|f| !f.required || ty_ok(self, &f.ty, depth)),
            Some((Def::Enum { .. }, _)) => true,
            _ => false,
        }
    }

    // ------------------------------------------------------------------ Rust

    pub fn rust(&self) -> Result<String> {
        let mut o = String::new();
        writeln!(
            o,
            "// @generated by protocol-codegen from protocol/shell-protocol.schema.json. Do not edit (ARC-011)."
        )?;
        writeln!(o, "#![allow(clippy::all)]\n")?;
        writeln!(o, "use serde::{{Deserialize, Serialize}};\n")?;
        writeln!(o, "/// Semantic version of the Shell protocol (ARC-012).")?;
        writeln!(
            o,
            "pub const PROTOCOL_VERSION: &str = \"{}\";\n",
            self.version
        )?;
        writeln!(o, "/// JSON-RPC method names, Shell to Core.")?;
        writeln!(o, "pub mod methods {{")?;
        for m in &self.methods {
            write_rust_doc(&mut o, m.doc.as_deref(), "    ")?;
            writeln!(
                o,
                "    /// Params: [`super::{}`]. Result: [`super::{}`].",
                m.params,
                m.result.as_deref().unwrap_or("Empty")
            )?;
            writeln!(
                o,
                "    pub const {}: &str = \"{}\";",
                const_name(&m.name),
                m.name
            )?;
        }
        writeln!(o, "}}\n")?;
        writeln!(o, "/// JSON-RPC notification names, Core to Shell.")?;
        writeln!(o, "pub mod notifications {{")?;
        for m in &self.notifications {
            write_rust_doc(&mut o, m.doc.as_deref(), "    ")?;
            writeln!(o, "    /// Params: [`super::{}`].", m.params)?;
            writeln!(
                o,
                "    pub const {}: &str = \"{}\";",
                const_name(&m.name),
                m.name
            )?;
        }
        writeln!(o, "}}")?;
        for (name, (def, doc)) in &self.defs {
            writeln!(o)?;
            write_rust_doc(&mut o, doc.as_deref(), "")?;
            match def {
                Def::Object { fields } => {
                    let default = if self.defaultable(name, 0) {
                        "Default, "
                    } else {
                        ""
                    };
                    writeln!(
                        o,
                        "#[derive(Debug, Clone, PartialEq, {default}Serialize, Deserialize)]"
                    )?;
                    writeln!(o, "pub struct {name} {{")?;
                    for f in fields {
                        write_rust_doc(&mut o, f.doc.as_deref(), "    ")?;
                        let rust_name = rust_ident(&snake(&f.json_name));
                        let base = rust_ty(&f.ty);
                        if f.required {
                            if f.ty == Ty::Any {
                                writeln!(o, "    #[serde(rename = \"{}\", default)]", f.json_name)?;
                            } else {
                                writeln!(o, "    #[serde(rename = \"{}\")]", f.json_name)?;
                            }
                            writeln!(o, "    pub {rust_name}: {base},")?;
                        } else {
                            writeln!(
                                o,
                                "    #[serde(rename = \"{}\", default, skip_serializing_if = \"Option::is_none\")]",
                                f.json_name
                            )?;
                            writeln!(o, "    pub {rust_name}: Option<{base}>,")?;
                        }
                    }
                    writeln!(o, "}}")?;
                }
                Def::Enum { values } => {
                    writeln!(
                        o,
                        "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]"
                    )?;
                    writeln!(o, "pub enum {name} {{")?;
                    for (i, v) in values.iter().enumerate() {
                        if i == 0 {
                            writeln!(o, "    #[default]")?;
                        }
                        writeln!(o, "    #[serde(rename = \"{v}\")]")?;
                        writeln!(o, "    {},", pascal(v))?;
                    }
                    writeln!(o, "}}")?;
                    writeln!(
                        o,
                        "\nimpl {name} {{\n    pub fn as_str(&self) -> &'static str {{\n        match self {{"
                    )?;
                    for v in values {
                        writeln!(o, "            Self::{} => \"{v}\",", pascal(v))?;
                    }
                    writeln!(o, "        }}\n    }}\n}}")?;
                }
                Def::Union {
                    discriminator,
                    variants,
                } => {
                    writeln!(
                        o,
                        "#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]"
                    )?;
                    writeln!(o, "#[serde(tag = \"{discriminator}\")]")?;
                    writeln!(o, "pub enum {name} {{")?;
                    for (tag, vname) in variants {
                        writeln!(o, "    #[serde(rename = \"{tag}\")]")?;
                        writeln!(o, "    {}({vname}),", pascal(tag))?;
                    }
                    writeln!(o, "}}")?;
                    for (tag, vname) in variants {
                        writeln!(
                            o,
                            "\nimpl From<{vname}> for {name} {{\n    fn from(v: {vname}) -> Self {{\n        Self::{}(v)\n    }}\n}}",
                            pascal(tag)
                        )?;
                    }
                }
            }
        }
        Ok(o)
    }

    // ---------------------------------------------------------------- Kotlin

    pub fn kotlin(&self) -> Result<String> {
        let mut o = String::new();
        writeln!(
            o,
            "// @generated by protocol-codegen from protocol/shell-protocol.schema.json. Do not edit (ARC-011)."
        )?;
        writeln!(o, "@file:OptIn(ExperimentalSerializationApi::class)")?;
        writeln!(o, "@file:Suppress(\"unused\")\n")?;
        writeln!(o, "package app.shell.protocol\n")?;
        writeln!(
            o,
            "import kotlinx.serialization.ExperimentalSerializationApi"
        )?;
        writeln!(o, "import kotlinx.serialization.SerialName")?;
        writeln!(o, "import kotlinx.serialization.Serializable")?;
        writeln!(
            o,
            "import kotlinx.serialization.json.JsonClassDiscriminator"
        )?;
        writeln!(o, "import kotlinx.serialization.json.JsonElement\n")?;
        writeln!(
            o,
            "/** Semantic version of the Shell protocol (ARC-012). */"
        )?;
        writeln!(
            o,
            "public const val PROTOCOL_VERSION: String = \"{}\"\n",
            self.version
        )?;
        writeln!(o, "/** JSON-RPC method names, Shell to Core. */")?;
        writeln!(o, "public object Methods {{")?;
        for m in &self.methods {
            write_kdoc(&mut o, m.doc.as_deref(), "    ")?;
            writeln!(
                o,
                "    public const val {}: String = \"{}\"",
                const_name(&m.name),
                m.name
            )?;
        }
        writeln!(o, "}}\n")?;
        writeln!(o, "/** JSON-RPC notification names, Core to Shell. */")?;
        writeln!(o, "public object Notifications {{")?;
        for m in &self.notifications {
            write_kdoc(&mut o, m.doc.as_deref(), "    ")?;
            writeln!(
                o,
                "    public const val {}: String = \"{}\"",
                const_name(&m.name),
                m.name
            )?;
        }
        writeln!(o, "}}")?;
        for (name, (def, doc)) in &self.defs {
            writeln!(o)?;
            write_kdoc(&mut o, doc.as_deref(), "")?;
            match def {
                Def::Object { fields } => {
                    writeln!(o, "@Serializable")?;
                    let mut supertype = String::new();
                    if let Some((union, _, tag)) = self.variant_of.get(name) {
                        writeln!(o, "@SerialName(\"{tag}\")")?;
                        supertype = format!(" : {union}");
                    }
                    if fields.is_empty() {
                        // A data class needs at least one property.
                        writeln!(
                            o,
                            "public class {name}{supertype} {{\n    override fun equals(other: Any?): Boolean = other is {name}\n    override fun hashCode(): Int = 0\n    override fun toString(): String = \"{name}()\"\n}}"
                        )?;
                        continue;
                    }
                    writeln!(o, "public data class {name}(")?;
                    for f in fields {
                        write_kdoc(&mut o, f.doc.as_deref(), "    ")?;
                        let ident = kotlin_ident(&f.json_name);
                        let base = kotlin_ty(&f.ty);
                        if f.required {
                            if f.ty == Ty::Any {
                                writeln!(
                                    o,
                                    "    public val {ident}: {base} = kotlinx.serialization.json.JsonNull,"
                                )?;
                            } else {
                                writeln!(o, "    public val {ident}: {base},")?;
                            }
                        } else {
                            writeln!(o, "    public val {ident}: {base}? = null,")?;
                        }
                    }
                    writeln!(o, "){supertype}")?;
                }
                Def::Enum { values } => {
                    writeln!(o, "@Serializable")?;
                    writeln!(o, "public enum class {name}(public val wire: String) {{")?;
                    for v in values {
                        writeln!(o, "    @SerialName(\"{v}\") {}(\"{v}\"),", const_name(v))?;
                    }
                    writeln!(o, "}}")?;
                }
                Def::Union { discriminator, .. } => {
                    writeln!(o, "@Serializable")?;
                    writeln!(o, "@JsonClassDiscriminator(\"{discriminator}\")")?;
                    writeln!(o, "public sealed interface {name}")?;
                }
            }
        }
        Ok(o)
    }
}

fn doc_of_map(m: Option<&Map<String, Value>>) -> Option<String> {
    m.and_then(|m| m.get("doc"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn write_rust_doc(o: &mut String, doc: Option<&str>, indent: &str) -> std::fmt::Result {
    if let Some(d) = doc {
        for line in d.lines() {
            writeln!(o, "{indent}/// {line}")?;
        }
    }
    Ok(())
}

fn write_kdoc(o: &mut String, doc: Option<&str>, indent: &str) -> std::fmt::Result {
    if let Some(d) = doc {
        writeln!(o, "{indent}/** {} */", d.replace("*/", "* /"))?;
    }
    Ok(())
}

fn rust_ty(t: &Ty) -> String {
    match t {
        Ty::String => "String".into(),
        Ty::Bool => "bool".into(),
        Ty::I64 => "i64".into(),
        Ty::U64 => "u64".into(),
        Ty::F64 => "f64".into(),
        Ty::Any => "serde_json::Value".into(),
        Ty::Ref(n) => n.clone(),
        Ty::Array(t) => format!("Vec<{}>", rust_ty(t)),
        Ty::Map(t) => format!("std::collections::BTreeMap<String, {}>", rust_ty(t)),
    }
}

fn kotlin_ty(t: &Ty) -> String {
    match t {
        Ty::String => "String".into(),
        Ty::Bool => "Boolean".into(),
        Ty::I64 | Ty::U64 => "Long".into(),
        Ty::F64 => "Double".into(),
        Ty::Any => "JsonElement".into(),
        Ty::Ref(n) => n.clone(),
        Ty::Array(t) => format!("List<{}>", kotlin_ty(t)),
        Ty::Map(t) => format!("Map<String, {}>", kotlin_ty(t)),
    }
}

fn split_words(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                words.push(std::mem::take(&mut cur));
            }
            continue;
        }
        let boundary = c.is_ascii_uppercase()
            && i > 0
            && (chars[i - 1].is_ascii_lowercase()
                || chars[i - 1].is_ascii_digit()
                || chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase())
                    && chars[i - 1].is_ascii_uppercase());
        if boundary && !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn snake(s: &str) -> String {
    split_words(s)
        .iter()
        .map(|w| w.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("_")
}

fn const_name(s: &str) -> String {
    split_words(s)
        .iter()
        .map(|w| w.to_ascii_uppercase())
        .collect::<Vec<_>>()
        .join("_")
}

fn pascal(s: &str) -> String {
    split_words(s)
        .iter()
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + &c.as_str().to_ascii_lowercase(),
                None => String::new(),
            }
        })
        .collect()
}

fn rust_ident(s: &str) -> String {
    const KW: &[&str] = &[
        "type", "match", "ref", "mod", "move", "fn", "impl", "self", "struct", "enum", "use",
        "where", "loop", "box", "async", "await", "dyn", "final",
    ];
    if KW.contains(&s) {
        format!("r#{s}")
    } else {
        s.to_string()
    }
}

fn kotlin_ident(s: &str) -> String {
    const KW: &[&str] = &[
        "as",
        "break",
        "class",
        "continue",
        "do",
        "else",
        "false",
        "for",
        "fun",
        "if",
        "in",
        "interface",
        "is",
        "null",
        "object",
        "package",
        "return",
        "super",
        "this",
        "throw",
        "true",
        "try",
        "typealias",
        "val",
        "var",
        "when",
        "while",
    ];
    if KW.contains(&s) {
        format!("`{s}`")
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn naming() {
        assert_eq!(snake("sessionId"), "session_id");
        assert_eq!(snake("a2uiCatalogs"), "a2ui_catalogs");
        assert_eq!(const_name("session.followUp"), "SESSION_FOLLOW_UP");
        assert_eq!(pascal("waiting_on_user"), "WaitingOnUser");
        assert_eq!(rust_ident("type"), "r#type");
    }

    #[test]
    fn arc_011_rejects_unsupported_schema() {
        let bad = r##"{"x-protocol-version":"1.0.0","$defs":{"A":{"type":"object","properties":{"x":{"type":"object"}}}}}"##;
        assert!(Schema::parse(bad).is_err());
        let dangling = r##"{"x-protocol-version":"1.0.0","$defs":{"A":{"type":"object","properties":{"x":{"$ref":"#/$defs/Nope"}}}}}"##;
        assert!(Schema::parse(dangling).is_err());
    }

    /// The checked-in generated files must match the schema (ARC-011).
    #[test]
    fn arc_011_generated_files_are_up_to_date() {
        let paths = Paths::from_repo_root(repo_root());
        let stale = run(&paths, true).expect("codegen runs");
        assert!(
            stale.is_empty(),
            "stale generated files {stale:?}; run `cargo run -p protocol-codegen`"
        );
    }
}
