//! The single host policy (`SEC-010`, `SEC-011`).
//!
//! It governs agent web fetches, A2UI `openUrl`, skill and extension installs
//! and language-server downloads. A blocked entry matches the host itself and
//! every subdomain of it.

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostPreset {
    /// Blocks GitHub's API, content and container hosts. On by default.
    NoGitHub,
    /// Also blocks the npm registry, NuGet and the VS Code Marketplace.
    NoMicrosoft,
}

pub const NO_GITHUB_HOSTS: &[&str] = &[
    "github.com",
    "api.github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "codeload.github.com",
    "ghcr.io",
];

pub const NO_MICROSOFT_EXTRA_HOSTS: &[&str] = &[
    "registry.npmjs.org",
    "npmjs.com",
    "npmjs.org",
    "api.nuget.org",
    "nuget.org",
    "marketplace.visualstudio.com",
    "gallery.vsassets.io",
    "vscode.blob.core.windows.net",
    "open-vsx.org",
];

impl HostPreset {
    pub fn hosts(self) -> Vec<&'static str> {
        match self {
            HostPreset::NoGitHub => NO_GITHUB_HOSTS.to_vec(),
            HostPreset::NoMicrosoft => NO_GITHUB_HOSTS
                .iter()
                .chain(NO_MICROSOFT_EXTRA_HOSTS)
                .copied()
                .collect(),
        }
    }

    /// What stops working when the preset is enabled; shown before enabling it (`SEC-011`).
    pub fn consequences(self) -> &'static [&'static str] {
        match self {
            HostPreset::NoGitHub => &[
                "Skills, extensions and language servers published only as GitHub release downloads cannot be installed",
                "Agent web fetches of github.com pages fail",
            ],
            HostPreset::NoMicrosoft => &[
                "Everything the No GitHub preset blocks",
                "npm-distributed language servers (typescript-language-server, pyright, vscode-langservers-extracted, bash-language-server) cannot be installed",
                "npx-based skill and tool installers stop working",
                "npm install inside sandboxed lanes fails",
                "NuGet restores and VS Code Marketplace downloads fail",
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPolicy {
    /// User-editable list of blocked hosts.
    pub blocked: Vec<String>,
}

impl Default for HostPolicy {
    fn default() -> Self {
        Self::from_preset(HostPreset::NoGitHub)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HostPolicyError {
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("URL scheme '{0}' is not allowed")]
    Scheme(String),
    #[error("host '{host}' is blocked by the host policy (rule '{rule}')")]
    Blocked { host: String, rule: String },
}

impl HostPolicy {
    pub fn from_preset(preset: HostPreset) -> Self {
        Self {
            blocked: preset.hosts().into_iter().map(String::from).collect(),
        }
    }

    pub fn allow_all() -> Self {
        Self {
            blocked: Vec::new(),
        }
    }

    fn matching_rule(&self, host: &str) -> Option<&str> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.blocked.iter().map(String::as_str).find(|rule| {
            let rule = rule.trim().trim_start_matches("*.").to_ascii_lowercase();
            host == rule || host.ends_with(&format!(".{rule}"))
        })
    }

    pub fn is_blocked_host(&self, host: &str) -> bool {
        self.matching_rule(host).is_some()
    }

    /// Check a URL before fetching or opening it. Only http(s) URLs pass.
    pub fn check_url(&self, url: &str) -> Result<Url, HostPolicyError> {
        let parsed = Url::parse(url).map_err(|e| HostPolicyError::InvalidUrl(e.to_string()))?;
        if parsed.scheme() != "https" && parsed.scheme() != "http" {
            return Err(HostPolicyError::Scheme(parsed.scheme().to_string()));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| HostPolicyError::InvalidUrl("missing host".into()))?;
        if let Some(rule) = self.matching_rule(host) {
            return Err(HostPolicyError::Blocked {
                host: host.to_string(),
                rule: rule.to_string(),
            });
        }
        Ok(parsed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sec_010_no_github_preset_is_default() {
        let p = HostPolicy::default();
        for url in [
            "https://github.com/a/b",
            "https://api.github.com/repos",
            "https://raw.githubusercontent.com/x",
            "https://objects.githubusercontent.com/x",
            "https://codeload.github.com/x",
            "https://ghcr.io/v2/",
            "https://gist.github.com/x",
            "https://GITHUB.COM./x",
        ] {
            assert!(
                matches!(p.check_url(url), Err(HostPolicyError::Blocked { .. })),
                "{url} should be blocked"
            );
        }
        assert!(p.check_url("https://codeberg.org/forgejo/forgejo").is_ok());
        assert!(p.check_url("https://notgithub.com/").is_ok());
        assert!(matches!(
            p.check_url("file:///etc/passwd"),
            Err(HostPolicyError::Scheme(_))
        ));
        assert!(matches!(
            p.check_url("javascript:alert(1)"),
            Err(HostPolicyError::Scheme(_))
        ));
    }

    #[test]
    fn sec_011_no_microsoft_preset_lists_consequences() {
        let p = HostPolicy::from_preset(HostPreset::NoMicrosoft);
        assert!(p.is_blocked_host("registry.npmjs.org"));
        assert!(p.is_blocked_host("github.com"));
        assert!(
            HostPreset::NoMicrosoft
                .consequences()
                .iter()
                .any(|c| c.contains("npm"))
        );
    }
}
