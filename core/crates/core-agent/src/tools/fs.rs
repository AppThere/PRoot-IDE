//! File tools: `read`, `write`, `edit` (core) and `ls`, `find`, `grep` (capabilities).

use async_trait::async_trait;
use core_ai::message::ToolSpec;
use core_security::permission::Action;
use serde_json::{Value, json};

use super::{Tool, ToolContext, ToolOutput, schema, truncate_for_model};

pub const READ_MAX_LINES: usize = 2000;
pub const READ_MAX_BYTES: usize = 50 * 1024;

/// Paths whose content is third-party (`SEC-020`): treated as untrusted.
fn is_dependency_source(p: &std::path::Path) -> bool {
    p.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some(
                "node_modules" | "vendor" | "site-packages" | ".cargo" | "third_party" | ".gradle"
            )
        )
    })
}

pub struct Read;

#[async_trait]
impl Tool for Read {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read".into(),
            description: format!(
                "Read a text file. Output is capped at {READ_MAX_LINES} lines or 50 KB; use offset (1-based line) and limit to page."
            ),
            parameters: schema(
                json!({"path": {"type": "string"}, "offset": {"type": "integer"}, "limit": {"type": "integer"}}),
                &["path"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(path) = args.get("path").and_then(Value::as_str) else {
            return ToolOutput::err("missing path");
        };
        let p = ctx.resolve(path);
        if let Err(e) = ctx.permit(Action::ReadFile { path: p.clone() }).await {
            return ToolOutput::err(e);
        }
        let text = match ctx.files.read(&p, &ctx.session_id) {
            Ok(r) => r.text,
            Err(e) => return ToolOutput::err(format!("{path}: {e}")),
        };
        let lines: Vec<&str> = text.lines().collect();
        let offset = args
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(1)
            .max(1) as usize;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|l| l as usize)
            .unwrap_or(READ_MAX_LINES)
            .min(READ_MAX_LINES);
        if offset > lines.len().max(1) {
            return ToolOutput::err(format!(
                "offset {offset} is past the end of the file ({} lines)",
                lines.len()
            ));
        }
        let mut out = String::new();
        let mut shown = 0;
        for line in lines.iter().skip(offset - 1).take(limit) {
            if out.len() + line.len() + 1 > READ_MAX_BYTES {
                break;
            }
            out.push_str(line);
            out.push('\n');
            shown += 1;
        }
        let end = offset - 1 + shown;
        if end < lines.len() {
            out.push_str(&format!(
                "\n[Showing lines {offset}-{end} of {}. Use offset={} to continue.]",
                lines.len(),
                end + 1
            ));
        }
        let untrusted = is_dependency_source(&p);
        if untrusted {
            out = format!(
                "<untrusted source=\"{}\">\n{out}\n</untrusted>",
                p.display()
            );
        }
        ToolOutput {
            text: out,
            untrusted,
            ..Default::default()
        }
    }
}

pub struct Write;

#[async_trait]
impl Tool for Write {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write".into(),
            description:
                "Create or overwrite a file with the given content. Parent directories are created."
                    .into(),
            parameters: schema(
                json!({"path": {"type": "string"}, "content": {"type": "string"}}),
                &["path", "content"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let (Some(path), Some(content)) = (
            args.get("path").and_then(Value::as_str),
            args.get("content").and_then(Value::as_str),
        ) else {
            return ToolOutput::err("missing path or content");
        };
        let p = ctx.resolve(path);
        if let Err(e) = ctx.permit(Action::WriteFile { path: p.clone() }).await {
            return ToolOutput::err(e);
        }
        match ctx.files.write(&p, content, &ctx.session_id) {
            Ok(()) => ToolOutput {
                text: format!("Wrote {} bytes to {path}", content.len()),
                changed_files: true,
                ..Default::default()
            },
            Err(e) => ToolOutput::err(format!("{path}: {e}")),
        }
    }
}

pub struct Edit;

#[async_trait]
impl Tool for Edit {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit".into(),
            description: "Edit a file by exact replacement. Each oldText must match exactly once; edits apply in order.".into(),
            parameters: schema(
                json!({
                    "path": {"type": "string"},
                    "edits": {"type": "array", "items": {"type": "object", "properties": {"oldText": {"type": "string"}, "newText": {"type": "string"}}, "required": ["oldText", "newText"]}}
                }),
                &["path", "edits"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(path) = args.get("path").and_then(Value::as_str) else {
            return ToolOutput::err("missing path");
        };
        // Accept Pi's older top-level oldText/newText form too.
        let edits: Vec<(String, String)> = match args.get("edits").and_then(Value::as_array) {
            Some(a) => a
                .iter()
                .filter_map(|e| {
                    Some((
                        e.get("oldText")?.as_str()?.to_string(),
                        e.get("newText")?.as_str()?.to_string(),
                    ))
                })
                .collect(),
            None => match (
                args.get("oldText").and_then(Value::as_str),
                args.get("newText").and_then(Value::as_str),
            ) {
                (Some(o), Some(n)) => vec![(o.into(), n.into())],
                _ => return ToolOutput::err("missing edits"),
            },
        };
        if edits.is_empty() {
            return ToolOutput::err("edits is empty");
        }
        let p = ctx.resolve(path);
        if let Err(e) = ctx.permit(Action::WriteFile { path: p.clone() }).await {
            return ToolOutput::err(e);
        }
        for (i, (old, new)) in edits.iter().enumerate() {
            if let Err(e) = ctx.files.edit(&p, old, new, &ctx.session_id) {
                let done = if i > 0 {
                    format!(" (edits 1-{i} were applied)")
                } else {
                    String::new()
                };
                return ToolOutput {
                    text: format!("edit {} failed: {e}{done}", i + 1),
                    is_error: true,
                    changed_files: i > 0,
                    ..Default::default()
                };
            }
        }
        ToolOutput {
            text: format!("Applied {} edit(s) to {path}", edits.len()),
            changed_files: true,
            ..Default::default()
        }
    }
}

pub struct Ls;

#[async_trait]
impl Tool for Ls {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ls".into(),
            description: "List a directory. Directories end with /.".into(),
            parameters: schema(json!({"path": {"type": "string"}}), &[]),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let p = ctx.resolve(args.get("path").and_then(Value::as_str).unwrap_or("."));
        let rd = match std::fs::read_dir(&p) {
            Ok(r) => r,
            Err(e) => return ToolOutput::err(format!("{}: {e}", p.display())),
        };
        let mut names: Vec<String> = rd
            .flatten()
            .map(|e| {
                format!(
                    "{}{}",
                    e.file_name().to_string_lossy(),
                    if e.path().is_dir() { "/" } else { "" }
                )
            })
            .collect();
        names.sort();
        ToolOutput::ok(truncate_for_model(&names.join("\n")))
    }
}

pub struct Find;

#[async_trait]
impl Tool for Find {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "find".into(),
            description: "Find files by glob (e.g. **/*.rs), honouring .gitignore.".into(),
            parameters: schema(
                json!({"pattern": {"type": "string"}, "path": {"type": "string"}, "limit": {"type": "integer"}}),
                &["pattern"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(pattern) = args.get("pattern").and_then(Value::as_str) else {
            return ToolOutput::err("missing pattern");
        };
        let root = ctx.resolve(args.get("path").and_then(Value::as_str).unwrap_or("."));
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(500) as usize;
        let glob = match globset::GlobBuilder::new(pattern)
            .literal_separator(false)
            .build()
        {
            Ok(g) => g.compile_matcher(),
            Err(e) => return ToolOutput::err(format!("bad pattern: {e}")),
        };
        let mut out = Vec::new();
        for e in ignore::WalkBuilder::new(&root)
            .hidden(false)
            .filter_entry(|e| e.file_name() != ".git")
            .build()
            .flatten()
        {
            let Ok(rel) = e.path().strip_prefix(&root) else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }
            if glob.is_match(rel) || glob.is_match(e.file_name()) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
                if out.len() >= limit {
                    out.push(format!("[stopped at {limit} results]"));
                    break;
                }
            }
        }
        ToolOutput::ok(if out.is_empty() {
            "No files found".into()
        } else {
            out.join("\n")
        })
    }
}

pub struct Grep;

#[async_trait]
impl Tool for Grep {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".into(),
            description:
                "Search file contents with a regex, honouring .gitignore. Returns path:line: text."
                    .into(),
            parameters: schema(
                json!({"pattern": {"type": "string"}, "path": {"type": "string"}, "glob": {"type": "string"}, "ignoreCase": {"type": "boolean"}, "limit": {"type": "integer"}}),
                &["pattern"],
            ),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(pattern) = args.get("pattern").and_then(Value::as_str) else {
            return ToolOutput::err("missing pattern");
        };
        let re = match regex::RegexBuilder::new(pattern)
            .case_insensitive(
                args.get("ignoreCase")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
            .build()
        {
            Ok(r) => r,
            Err(e) => return ToolOutput::err(format!("bad regex: {e}")),
        };
        let root = ctx.resolve(args.get("path").and_then(Value::as_str).unwrap_or("."));
        let glob = args
            .get("glob")
            .and_then(Value::as_str)
            .and_then(|g| globset::Glob::new(g).ok())
            .map(|g| g.compile_matcher());
        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize;
        let mut out = Vec::new();
        let mut untrusted = false;
        'walk: for e in ignore::WalkBuilder::new(&root)
            .hidden(false)
            .filter_entry(|e| e.file_name() != ".git")
            .build()
            .flatten()
        {
            if !e.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let rel = e.path().strip_prefix(&root).unwrap_or(e.path());
            if let Some(g) = &glob {
                if !g.is_match(rel) && !g.is_match(e.file_name()) {
                    continue;
                }
            }
            let Ok(text) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            for (n, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    untrusted |= is_dependency_source(e.path());
                    let line: String = line.chars().take(300).collect();
                    out.push(format!("{}:{}: {}", rel.display(), n + 1, line));
                    if out.len() >= limit {
                        out.push(format!("[stopped at {limit} matches]"));
                        break 'walk;
                    }
                }
            }
        }
        ToolOutput {
            text: if out.is_empty() {
                "No matches".into()
            } else {
                truncate_for_model(&out.join("\n"))
            },
            untrusted,
            ..Default::default()
        }
    }
}
