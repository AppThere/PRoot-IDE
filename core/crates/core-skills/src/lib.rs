//! Agent Skills (spec section 10).
//!
//! A skill is a folder with a `SKILL.md` whose YAML frontmatter has `name` and
//! `description`. Only those two fields enter the context until the skill is
//! loaded (progressive disclosure, `SKL-002`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SkillSource {
    Project,
    User,
    Bundled,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub dir: PathBuf,
    pub source: SkillSource,
    /// Only invocable by the user, never by the model (`SKL-003`).
    pub user_invocable_only: bool,
    /// Capabilities the skill needs (`SKL-004`), e.g. `forge`, `jobs`, `ask`.
    pub requires: Vec<String>,
}

#[derive(Debug, Error)]
pub enum SkillError {
    #[error("{path}: {msg}")]
    Invalid { path: String, msg: String },
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("skill '{0}' not found")]
    NotFound(String),
}

#[derive(Deserialize)]
struct Frontmatter {
    name: Option<String>,
    description: Option<String>,
    #[serde(rename = "disable-model-invocation", default)]
    disable_model_invocation: bool,
    #[serde(rename = "user-invocable-only", default)]
    user_invocable_only: bool,
    #[serde(default)]
    requires: Vec<String>,
}

/// Split `---\nyaml\n---\nbody`.
pub fn split_frontmatter(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("---")?;
    let rest = rest
        .strip_prefix('\n')
        .or_else(|| rest.strip_prefix("\r\n"))?;
    let end = rest.find("\n---")?;
    let yaml = &rest[..end];
    let after = &rest[end + 4..];
    let body = after.split_once('\n').map(|(_, b)| b).unwrap_or("");
    Some((yaml, body))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
}

pub fn parse_skill(dir: &Path, source: SkillSource) -> Result<Skill, SkillError> {
    let file = dir.join("SKILL.md");
    let text = std::fs::read_to_string(&file)?;
    let invalid = |msg: &str| SkillError::Invalid {
        path: file.display().to_string(),
        msg: msg.to_string(),
    };
    let (yaml, _) = split_frontmatter(&text).ok_or_else(|| invalid("missing YAML frontmatter"))?;
    let fm: Frontmatter = serde_yaml::from_str(yaml).map_err(|e| invalid(&e.to_string()))?;
    let dir_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    let name = fm.name.unwrap_or(dir_name);
    if !valid_name(&name) {
        return Err(invalid(
            "name must be lowercase letters, digits and single hyphens, at most 64 characters",
        ));
    }
    let description = fm
        .description
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty())
        .ok_or_else(|| invalid("description is required"))?;
    if description.len() > 1024 {
        return Err(invalid("description is longer than 1024 characters"));
    }
    Ok(Skill {
        name,
        description,
        dir: dir.to_path_buf(),
        source,
        user_invocable_only: fm.disable_model_invocation || fm.user_invocable_only,
        requires: fm.requires,
    })
}

/// Where skills are discovered, highest precedence first (`SKL-001`).
pub fn search_dirs(
    project_root: &Path,
    user_dir: Option<&Path>,
    bundled_dir: Option<&Path>,
) -> Vec<(PathBuf, SkillSource)> {
    let mut v = vec![
        (project_root.join(".agents/skills"), SkillSource::Project),
        (project_root.join(".pi/skills"), SkillSource::Project),
        (project_root.join(".claude/skills"), SkillSource::Project),
    ];
    if let Some(u) = user_dir {
        v.push((u.to_path_buf(), SkillSource::User));
    }
    if let Some(b) = bundled_dir {
        v.push((b.to_path_buf(), SkillSource::Bundled));
    }
    v
}

#[derive(Debug, Default)]
pub struct Discovery {
    /// Effective skills by name.
    pub skills: BTreeMap<String, Skill>,
    /// Skills hidden by a higher-precedence skill of the same name.
    pub shadowed: Vec<Skill>,
    pub errors: Vec<String>,
}

pub fn discover(dirs: &[(PathBuf, SkillSource)]) -> Discovery {
    let mut d = Discovery::default();
    for (dir, source) in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut entries: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("SKILL.md").is_file())
            .collect();
        entries.sort();
        for p in entries {
            match parse_skill(&p, *source) {
                Ok(s) => {
                    if d.skills.contains_key(&s.name) {
                        d.shadowed.push(s);
                    } else {
                        d.skills.insert(s.name.clone(), s);
                    }
                }
                Err(e) => d.errors.push(e.to_string()),
            }
        }
    }
    d
}

fn estimate_tokens(s: &str) -> usize {
    s.len().div_ceil(3)
}

/// Default cap on skill descriptions per session (`SKL-002`).
pub const DEFAULT_DESCRIPTION_BUDGET: usize = 1500;

/// The system-prompt block listing model-invocable skills, within `budget` tokens.
/// Returns the block and the names that did not fit.
pub fn catalog_prompt(skills: &BTreeMap<String, Skill>, budget: usize) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut omitted = Vec::new();
    let header = "\n# Skills\nLoad a skill with read on its SKILL.md when the task matches:\n";
    let mut used = estimate_tokens(header);
    let mut lines = Vec::new();
    // Project skills first, then user, then bundled; alphabetical within each.
    let mut ordered: Vec<&Skill> = skills.values().filter(|s| !s.user_invocable_only).collect();
    ordered.sort_by(|a, b| a.source.cmp(&b.source).then(a.name.cmp(&b.name)));
    for s in ordered {
        let line = format!(
            "- {}: {} ({})\n",
            s.name,
            s.description,
            s.dir.join("SKILL.md").display()
        );
        let cost = estimate_tokens(&line);
        if used + cost > budget {
            omitted.push(s.name.clone());
            continue;
        }
        used += cost;
        lines.push(line);
    }
    if !lines.is_empty() {
        out.push_str(header);
        for l in lines {
            out.push_str(&l);
        }
    }
    (out, omitted)
}

/// Parse `/name args` or Pi's `/skill:name args` (`SKL-003`).
pub fn parse_invocation(input: &str) -> Option<(String, String)> {
    let rest = input.trim_start().strip_prefix('/')?;
    let rest = rest.strip_prefix("skill:").unwrap_or(rest);
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    valid_name(name).then(|| (name.to_string(), args.trim().to_string()))
}

/// The message injected when a skill is invoked: its body plus where its files live.
pub fn load_body(skill: &Skill, args: &str) -> Result<String, SkillError> {
    let text = std::fs::read_to_string(skill.dir.join("SKILL.md"))?;
    let body = split_frontmatter(&text).map(|(_, b)| b).unwrap_or(&text);
    let mut msg = format!(
        "<skill name=\"{}\" location=\"{}\">\nReferences are relative to {}.\n\n{}\n</skill>",
        skill.name,
        skill.dir.join("SKILL.md").display(),
        skill.dir.display(),
        body.trim()
    );
    if !args.is_empty() {
        msg.push_str("\n\n");
        msg.push_str(args);
    }
    Ok(msg)
}

/// "Customize": copy a skill into the project as user-owned files (`SKL-005`).
pub fn customize(skill: &Skill, project_root: &Path) -> Result<PathBuf, SkillError> {
    let dest = project_root.join(".agents/skills").join(&skill.name);
    if dest.exists() {
        return Err(SkillError::Invalid {
            path: dest.display().to_string(),
            msg: "a customized copy already exists".into(),
        });
    }
    copy_dir(&skill.dir, &dest)?;
    Ok(dest)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Content hash of a skill folder, used to pin trusted project skills and
/// scripts: a changed hash asks for trust again (`SEC-031`).
pub fn content_hash(dir: &Path) -> std::io::Result<String> {
    fn walk(base: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir)? {
            let e = e?;
            if e.file_type()?.is_dir() {
                walk(base, &e.path(), files)?;
            } else {
                files.push(
                    e.path()
                        .strip_prefix(base)
                        .unwrap_or(&e.path())
                        .to_path_buf(),
                );
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files)?;
    files.sort();
    let mut h = Sha256::new();
    for f in files {
        h.update(f.to_string_lossy().replace('\\', "/").as_bytes());
        h.update([0]);
        h.update(std::fs::read(dir.join(&f))?);
        h.update([0]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, name: &str, desc: &str, extra: &str) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("SKILL.md"),
            format!(
                "---\nname: {name}\ndescription: {desc}\n{extra}---\n# {name}\nDo the thing.\n"
            ),
        )
        .unwrap();
        d
    }

    #[test]
    fn skl_001_project_overrides_bundled() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("proj");
        let bundled = tmp.path().join("bundled");
        write_skill(&bundled, "tdd", "Bundled red/green.", "");
        write_skill(&bundled, "grill-me", "Ask questions.", "");
        write_skill(&project.join(".claude/skills"), "tdd", "Project TDD.", "");
        let d = discover(&search_dirs(&project, None, Some(&bundled)));
        assert_eq!(d.skills["tdd"].description, "Project TDD.");
        assert_eq!(d.skills["tdd"].source, SkillSource::Project);
        assert_eq!(d.shadowed.len(), 1);
        assert!(d.skills.contains_key("grill-me"));
    }

    #[test]
    fn skl_002_description_budget_is_capped() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..50 {
            write_skill(
                tmp.path(),
                &format!("skill-{i:02}"),
                &"Long description words. ".repeat(10),
                "",
            );
        }
        write_skill(
            tmp.path(),
            "manual-only",
            "Hidden from the model.",
            "disable-model-invocation: true\n",
        );
        let d = discover(&[(tmp.path().to_path_buf(), SkillSource::User)]);
        let (block, omitted) = catalog_prompt(&d.skills, DEFAULT_DESCRIPTION_BUDGET);
        assert!(estimate_tokens(&block) <= DEFAULT_DESCRIPTION_BUDGET);
        assert!(!omitted.is_empty());
        assert!(!block.contains("manual-only"));
    }

    #[test]
    fn skl_003_invocation_forms() {
        assert_eq!(
            parse_invocation("/tdd add a parser"),
            Some(("tdd".into(), "add a parser".into()))
        );
        assert_eq!(
            parse_invocation("/skill:grill-me"),
            Some(("grill-me".into(), "".into()))
        );
        assert_eq!(parse_invocation("not a command"), None);
        assert_eq!(parse_invocation("/Bad_Name"), None);
    }

    #[test]
    fn skl_004_requires_and_skl_005_customize() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("b");
        write_skill(
            &bundled,
            "triage",
            "Triage issues.",
            "requires: [forge, ask]\n",
        );
        let s = parse_skill(&bundled.join("triage"), SkillSource::Bundled).unwrap();
        assert_eq!(s.requires, vec!["forge", "ask"]);
        let proj = tmp.path().join("p");
        let dest = customize(&s, &proj).unwrap();
        assert!(dest.join("SKILL.md").is_file());
        let d = discover(&search_dirs(&proj, None, Some(&bundled)));
        assert_eq!(d.skills["triage"].source, SkillSource::Project);
        assert!(
            customize(&s, &proj).is_err(),
            "never overwrite a customized copy"
        );
    }

    #[test]
    fn sec_031_hash_changes_with_content() {
        let tmp = tempfile::tempdir().unwrap();
        let d = write_skill(tmp.path(), "x", "X.", "");
        let h1 = content_hash(&d).unwrap();
        assert_eq!(h1, content_hash(&d).unwrap());
        std::fs::write(d.join("script.sh"), "echo hi").unwrap();
        assert_ne!(h1, content_hash(&d).unwrap());
    }

    #[test]
    fn rejects_invalid_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("nodesc");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("SKILL.md"), "---\nname: nodesc\n---\nbody").unwrap();
        assert!(parse_skill(&d, SkillSource::User).is_err());
        let body = load_body(
            &Skill {
                name: "x".into(),
                description: "d".into(),
                dir: write_skill(tmp.path(), "x", "d", ""),
                source: SkillSource::User,
                user_invocable_only: false,
                requires: vec![],
            },
            "now",
        )
        .unwrap();
        assert!(body.contains("Do the thing.") && body.ends_with("now"));
    }
}
