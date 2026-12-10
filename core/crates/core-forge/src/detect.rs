//! Instance detection (FRG-002) and the GitHub refusal (FRG-011).

use reqwest::StatusCode;
use serde::Deserialize;

use crate::http::Credential;
use crate::types::*;

/// Hosts this crate refuses to talk to.
const REFUSED_HOSTS: &[&str] = &["github.com", "githubusercontent.com", "ghe.com"];

/// Validates and normalises an instance URL. GitHub is refused (FRG-011).
pub fn normalize_base(base_url: &str) -> Result<String, ForgeError> {
    let url = url::Url::parse(base_url.trim())
        .map_err(|e| ForgeError::Config(format!("{base_url}: {e}")))?;
    if !matches!(url.scheme(), "https" | "http") {
        return Err(ForgeError::Config(format!(
            "{base_url}: only http(s) URLs are supported"
        )));
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if REFUSED_HOSTS
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")))
    {
        return Err(ForgeError::UnsupportedHost(host));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

#[derive(Deserialize)]
struct Version {
    version: String,
}

/// Leading `major.minor` of a version such as `1.22.3`, `17.5.0-ee` or
/// `1.23.0+dev-12-gabc`.
pub fn major_minor(v: &str) -> Option<(u32, u32)> {
    let mut it = v.split(|c: char| !c.is_ascii_digit());
    let major = it.next()?.parse().ok()?;
    let minor = it.next().and_then(|m| m.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// The Gitea version a Forgejo release is compatible with (`9.0.3+gitea-1.22.0`).
pub fn gitea_compat(v: &str) -> Option<(u32, u32)> {
    major_minor(v.split_once("+gitea-")?.1)
}

pub fn capabilities(kind: ForgeKind, version: &str) -> Capabilities {
    match kind {
        ForgeKind::GitLab => Capabilities {
            ci_runs: true,
            ci_logs: true,
            ci_retry: true,
            ci_dispatch: true,
            draft_reviews: true,
            approvals: true,
            repo_scoped_tokens: false,
        },
        ForgeKind::Gitea | ForgeKind::Forgejo => {
            // The Actions run/job/log endpoints are recent; anything older keeps
            // CI hidden rather than failing (see ADR 0006).
            let gitea = if kind == ForgeKind::Gitea {
                major_minor(version)
            } else {
                gitea_compat(version)
            };
            let actions = gitea.is_some_and(|v| v >= (1, 24));
            let forgejo_major = if kind == ForgeKind::Forgejo {
                major_minor(version).map(|v| v.0)
            } else {
                None
            };
            Capabilities {
                ci_runs: actions,
                ci_logs: actions,
                ci_retry: false,
                ci_dispatch: actions,
                draft_reviews: true,
                approvals: true,
                repo_scoped_tokens: forgejo_major.is_some_and(|m| m >= 10),
            }
        }
    }
}

/// Probes `base_url` and identifies the forge.
pub async fn detect(
    client: &reqwest::Client,
    base_url: &str,
    cred: &Credential,
) -> Result<Instance, ForgeError> {
    let base = normalize_base(base_url)?;
    let instance = |kind, version: String| Instance {
        base_url: base.clone(),
        capabilities: capabilities(kind, &version),
        kind,
        version,
    };
    // Forgejo-only endpoint first: Forgejo also answers Gitea's.
    if let Some(v) = probe(
        client,
        &format!("{base}/api/forgejo/v1/version"),
        cred,
        false,
    )
    .await?
    {
        return Ok(instance(ForgeKind::Forgejo, v));
    }
    if let Some(v) = probe(client, &format!("{base}/api/v1/version"), cred, false).await? {
        let kind = if v.contains("+gitea-") {
            ForgeKind::Forgejo
        } else {
            ForgeKind::Gitea
        };
        return Ok(instance(kind, v));
    }
    if let Some(v) = probe(client, &format!("{base}/api/v4/version"), cred, true).await? {
        return Ok(instance(ForgeKind::GitLab, v));
    }
    Err(ForgeError::Unknown(base))
}

/// `Ok(Some(version))` when the endpoint answers like a forge. GitLab requires
/// a token for `/version`; a 401 carrying GitLab's error body still identifies it.
async fn probe(
    client: &reqwest::Client,
    url: &str,
    cred: &Credential,
    gitlab: bool,
) -> Result<Option<String>, ForgeError> {
    let mut rb = client.get(url);
    rb = match cred {
        Credential::None => rb,
        Credential::OAuth(t) => rb.bearer_auth(t),
        Credential::Token(t) if gitlab => rb.header("PRIVATE-TOKEN", t),
        Credential::Token(t) => rb.header("Authorization", format!("token {t}")),
    };
    let resp = match rb.send().await {
        Ok(r) => r,
        Err(e) if e.is_connect() || e.is_timeout() => return Err(e.into()),
        Err(_) => return Ok(None),
    };
    let status = resp.status();
    if status.is_success() {
        return Ok(resp.json::<Version>().await.ok().map(|v| v.version));
    }
    if gitlab && status == StatusCode::UNAUTHORIZED {
        let body = resp.text().await.unwrap_or_default();
        if body.contains("401 Unauthorized") {
            return Ok(Some("unknown".into()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frg_011_github_is_refused() {
        for u in [
            "https://github.com",
            "https://api.github.com/",
            "https://acme.ghe.com",
        ] {
            assert!(
                matches!(normalize_base(u), Err(ForgeError::UnsupportedHost(_))),
                "{u}"
            );
        }
        assert_eq!(
            normalize_base("https://codeberg.org/").unwrap(),
            "https://codeberg.org"
        );
        assert!(normalize_base("ftp://x").is_err());
    }

    #[test]
    fn frg_002_versions_and_capabilities() {
        assert_eq!(major_minor("1.22.3"), Some((1, 22)));
        assert_eq!(major_minor("17.5.0-ee"), Some((17, 5)));
        assert_eq!(gitea_compat("9.0.3+gitea-1.22.0"), Some((1, 22)));
        assert!(!capabilities(ForgeKind::Gitea, "1.22.3").ci_runs);
        assert!(capabilities(ForgeKind::Gitea, "1.24.0").ci_runs);
        let fj = capabilities(ForgeKind::Forgejo, "11.0.1+gitea-1.22.0");
        assert!(fj.repo_scoped_tokens);
        assert!(!fj.ci_retry);
        assert!(capabilities(ForgeKind::GitLab, "17.5.0").ci_retry);
    }
}
