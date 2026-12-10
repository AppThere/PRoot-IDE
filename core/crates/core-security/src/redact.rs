//! Secret redaction (`SEC-021`).
//!
//! Applied to prompts and tool output before any request to a cloud provider.
//! The returned [`Redaction`] lists what was removed (by kind, never by value)
//! so the Core can log it.

use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub kind: &'static str,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redaction {
    pub text: String,
    pub findings: Vec<Finding>,
}

impl Redaction {
    pub fn changed(&self) -> bool {
        !self.findings.is_empty()
    }
}

struct Rule {
    kind: &'static str,
    re: Regex,
    /// Capture group holding the secret; 0 for the whole match.
    group: usize,
}

fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        let r = |kind, pat: &str, group| Rule { kind, re: Regex::new(pat).expect("valid redaction regex"), group };
        vec![
            r("private_key", r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----", 0),
            r("anthropic_key", r"\bsk-ant-[A-Za-z0-9_\-]{20,}", 0),
            r("openai_key", r"\bsk-(?:proj-)?[A-Za-z0-9_\-]{20,}", 0),
            r("aws_access_key", r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b", 0),
            r("github_token", r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,})", 0),
            r("gitlab_token", r"\bglpat-[A-Za-z0-9_\-]{20,}", 0),
            r("slack_token", r"\bxox[abposr]-[A-Za-z0-9\-]{10,}", 0),
            r("google_api_key", r"\bAIza[0-9A-Za-z_\-]{35}", 0),
            r("jwt", r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}", 0),
            r("bearer_token", r"(?i)\bauthorization:\s*(?:bearer|token|basic)\s+([A-Za-z0-9._~+/=\-]{12,})", 1),
            r("url_credentials", r"\b[a-z][a-z0-9+.\-]*://[^\s:/@]+:([^\s@/]{3,})@", 1),
            // KEY=value / key: "value" where the key name says it is a secret (.env files, configs).
            r(
                "assigned_secret",
                r#"(?m)\b[A-Z0-9_\-]*(?:SECRET|TOKEN|PASSWORD|PASSWD|API_?KEY|ACCESS_?KEY|PRIVATE_?KEY)[A-Z0-9_\-]*["']?\s*[:=]\s*["']?([^\s"'#,;]{6,})"#,
                1,
            ),
            r(
                "assigned_secret",
                r#"(?i)\b[a-z0-9_\-]*(?:secret|token|password|passwd|api_?key|access_?key)[a-z0-9_\-]*["']?\s*[:=]\s*["']([^"'\s]{6,})["']"#,
                1,
            ),
        ]
    })
}

pub const PLACEHOLDER: &str = "[REDACTED]";

pub fn redact_secrets(input: &str) -> Redaction {
    let mut text = input.to_string();
    let mut findings = Vec::new();
    for rule in rules() {
        let mut count = 0;
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for caps in rule.re.captures_iter(&text) {
            let Some(m) = caps.get(rule.group) else {
                continue;
            };
            if &text[m.start()..m.end()] == PLACEHOLDER {
                continue;
            }
            out.push_str(&text[last..m.start()]);
            out.push_str(PLACEHOLDER);
            last = m.end();
            count += 1;
        }
        if count > 0 {
            out.push_str(&text[last..]);
            text = out;
            findings.push(Finding {
                kind: rule.kind,
                count,
            });
        }
    }
    Redaction { text, findings }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec_021_redacts_common_secrets() {
        let input = "\
OPENAI_API_KEY=sk-abcdefghijklmnopqrstuvwxyz123456
aws AKIAABCDEFGHIJKLMNOP
token glpat-abcdefghijklmnopqrstu
Authorization: Bearer abcdef0123456789abcdef
git clone https://user:hunter22@forge.example/x.git
-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAA
-----END OPENSSH PRIVATE KEY-----
DATABASE_PASSWORD: \"correct-horse\"
";
        let r = redact_secrets(input);
        for secret in [
            "sk-abcdefghijkl",
            "AKIAABCDEFGHIJKLMNOP",
            "glpat-abc",
            "abcdef0123456789abcdef",
            "hunter22",
            "b3BlbnNzaC1",
            "correct-horse",
        ] {
            assert!(!r.text.contains(secret), "{secret} leaked:\n{}", r.text);
        }
        assert!(r.changed());
        assert!(r.findings.iter().any(|f| f.kind == "private_key"));
    }

    #[test]
    fn sec_021_leaves_ordinary_code_alone() {
        let code = "fn main() {\n    let token_count = tokens.len();\n    println!(\"{}\", token_count);\n}\n";
        let r = redact_secrets(code);
        assert_eq!(r.text, code);
        assert!(!r.changed());
    }

    proptest::proptest! {
        #[test]
        fn sec_021_redaction_is_idempotent(s in ".{0,300}") {
            let once = redact_secrets(&s).text;
            let twice = redact_secrets(&once).text;
            proptest::prop_assert_eq!(once, twice);
        }
    }
}
