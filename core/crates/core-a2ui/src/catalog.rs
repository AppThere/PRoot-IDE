//! Component catalogs (`A2U-010`, `A2U-011`, `A2U-012`).

/// Catalog identifier of the A2UI Basic Catalog.
pub const BASIC_CATALOG_ID: &str =
    "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
/// The app's IDE catalog: the Basic Catalog plus IDE components.
pub const IDE_CATALOG_ID: &str = "app:ide-catalog/v1";

/// How a property refers to other components.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefKind {
    One,
    Many,
}

#[derive(Debug, Clone, Copy)]
pub struct ComponentSpec {
    pub name: &'static str,
    pub required: &'static [&'static str],
    pub refs: &'static [(&'static str, RefKind)],
}

const fn c(
    name: &'static str,
    required: &'static [&'static str],
    refs: &'static [(&'static str, RefKind)],
) -> ComponentSpec {
    ComponentSpec {
        name,
        required,
        refs,
    }
}

use RefKind::{Many, One};

pub const BASIC: &[ComponentSpec] = &[
    c("Text", &["text"], &[]),
    c("Image", &["url"], &[]),
    c("Icon", &["name"], &[]),
    c("Video", &["url"], &[]),
    c("AudioPlayer", &["url"], &[]),
    c("Row", &["children"], &[("children", Many)]),
    c("Column", &["children"], &[("children", Many)]),
    c("List", &["children"], &[("children", Many)]),
    c("Card", &["child"], &[("child", One)]),
    c("Tabs", &["tabs"], &[]),
    c("Divider", &[], &[]),
    c(
        "Modal",
        &["trigger", "content"],
        &[("trigger", One), ("content", One)],
    ),
    c("Button", &["child", "action"], &[("child", One)]),
    c("CheckBox", &["label", "value"], &[]),
    c("TextField", &["label"], &[]),
    c("DateTimeInput", &["value"], &[]),
    c("ChoicePicker", &["options", "value"], &[]),
    c("Slider", &["value"], &[]),
];

pub const IDE: &[ComponentSpec] = &[
    c("CodeSnippet", &["code"], &[]),
    c("DiffHunk", &["path", "hunk"], &[]),
    c("FileRef", &["path"], &[]),
    c("SymbolPicker", &["value"], &[]),
    c("FilePicker", &["value"], &[]),
    c("CommandApproval", &["command", "cwd", "risk"], &[]),
    c("TestResult", &["name", "status"], &[]),
];

/// Functions callable from actions and bound values.
pub const FUNCTIONS: &[&str] = &[
    "openUrl",
    "required",
    "regex",
    "length",
    "numeric",
    "email",
    "formatString",
    "formatNumber",
    "formatDate",
    "and",
    "or",
    "not",
];

/// Catalogs this Core can emit and the Shell renderers implement.
pub fn supported_catalogs() -> Vec<String> {
    vec![BASIC_CATALOG_ID.to_string(), IDE_CATALOG_ID.to_string()]
}

pub fn lookup(catalog: &str, component: &str) -> Option<&'static ComponentSpec> {
    let in_basic = BASIC.iter().find(|s| s.name == component);
    match catalog {
        BASIC_CATALOG_ID => in_basic,
        IDE_CATALOG_ID => in_basic.or_else(|| IDE.iter().find(|s| s.name == component)),
        _ => None,
    }
}
