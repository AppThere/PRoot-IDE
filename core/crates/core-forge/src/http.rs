//! The HTTP layer shared by both clients: auth headers, per-instance CA
//! bundles (FRG-004), rate-limit retries and pagination (FRG-009). None of this
//! reaches the agent, which sees only typed operations (FRG-010).

use std::time::Duration;

use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::types::ForgeError;

/// Most pages fetched for one listing.
pub const MAX_PAGES: usize = 50;
/// Longest server-requested wait honoured before giving up.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
const RETRIES: usize = 3;

/// A forge credential. The secret stays in this process; tools get results.
#[derive(Clone)]
pub enum Credential {
    None,
    /// Personal, project or group access token.
    Token(String),
    /// OAuth2 access token.
    OAuth(String),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Credential::None => "Credential::None",
            Credential::Token(_) => "Credential::Token(..)",
            Credential::OAuth(_) => "Credential::OAuth(..)",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthStyle {
    /// `PRIVATE-TOKEN: <t>` for tokens.
    GitLab,
    /// `Authorization: token <t>` for tokens.
    Gitea,
}

#[derive(Debug, Clone, Default)]
pub struct ClientOptions {
    /// PEM bundle for a private CA, per instance (FRG-004).
    pub ca_pem: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
}

pub fn build_client(opts: &ClientOptions) -> Result<reqwest::Client, ForgeError> {
    let mut b = reqwest::Client::builder()
        .timeout(opts.timeout.unwrap_or(Duration::from_secs(30)))
        .user_agent(concat!("app-core-forge/", env!("CARGO_PKG_VERSION")));
    if let Some(pem) = &opts.ca_pem {
        for cert in reqwest::Certificate::from_pem_bundle(pem)
            .map_err(|e| ForgeError::Config(format!("CA bundle: {e}")))?
        {
            b = b.add_root_certificate(cert);
        }
    }
    Ok(b.build()?)
}

#[derive(Debug, Clone)]
pub struct Http {
    client: reqwest::Client,
    /// API root, such as `https://gitlab.example/api/v4`.
    api: String,
    cred: Credential,
    style: AuthStyle,
}

impl Http {
    pub fn new(client: reqwest::Client, api: String, cred: Credential, style: AuthStyle) -> Self {
        Self {
            client,
            api: api.trim_end_matches('/').to_string(),
            cred,
            style,
        }
    }

    pub fn api(&self) -> &str {
        &self.api
    }

    fn request(&self, method: Method, url: &str) -> RequestBuilder {
        let rb = self.client.request(method, url);
        match (&self.cred, self.style) {
            (Credential::None, _) => rb,
            (Credential::OAuth(t), _) => rb.bearer_auth(t),
            (Credential::Token(t), AuthStyle::GitLab) => rb.header("PRIVATE-TOKEN", t),
            (Credential::Token(t), AuthStyle::Gitea) => {
                rb.header("Authorization", format!("token {t}"))
            }
        }
    }

    fn url(&self, path: &str) -> String {
        if path.starts_with("http://") || path.starts_with("https://") {
            path.to_string()
        } else {
            format!("{}{path}", self.api)
        }
    }

    /// Sends with retries on 429/503, honouring `Retry-After`.
    pub async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&serde_json::Value>,
    ) -> Result<Response, ForgeError> {
        let url = self.url(path);
        let mut attempt = 0;
        loop {
            let mut rb = self.request(method.clone(), &url);
            if let Some(b) = body {
                rb = rb.json(b);
            }
            let resp = rb.send().await?;
            let status = resp.status();
            if (status == StatusCode::TOO_MANY_REQUESTS
                || status == StatusCode::SERVICE_UNAVAILABLE)
                && attempt < RETRIES
            {
                let wait = retry_after(&resp).unwrap_or(Duration::from_millis(500 << attempt));
                if wait > MAX_RETRY_AFTER {
                    return Err(ForgeError::RateLimited);
                }
                tracing::debug!(%url, ?wait, "forge rate limited; retrying");
                tokio::time::sleep(wait).await;
                attempt += 1;
                continue;
            }
            return check(resp).await;
        }
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ForgeError> {
        Ok(self.send(Method::GET, path, None).await?.json().await?)
    }

    pub async fn get_text(&self, path: &str) -> Result<String, ForgeError> {
        Ok(self.send(Method::GET, path, None).await?.text().await?)
    }

    pub async fn send_json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ForgeError> {
        let body = serde_json::to_value(body)?;
        let resp = self.send(method, path, Some(&body)).await?;
        let text = resp.text().await?;
        Ok(serde_json::from_str(if text.trim().is_empty() {
            "null"
        } else {
            &text
        })?)
    }

    /// GitLab: follows `Link: <..>; rel="next"`, which covers both keyset and
    /// offset pagination.
    pub async fn get_all_linked<T: DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<Vec<T>, ForgeError> {
        let mut out = Vec::new();
        let mut next = Some(with_query(path, "per_page=100"));
        let mut pages = 0;
        while let Some(url) = next.take() {
            let resp = self.send(Method::GET, &url, None).await?;
            next = next_link(&resp);
            out.extend(resp.json::<Vec<T>>().await?);
            pages += 1;
            if pages >= MAX_PAGES {
                break;
            }
        }
        Ok(out)
    }

    /// Gitea/Forgejo: `page`/`limit` until a short page.
    pub async fn get_all_paged<T: DeserializeOwned>(
        &self,
        path: &str,
        limit: usize,
    ) -> Result<Vec<T>, ForgeError> {
        self.get_all_paged_with(path, limit, |v: serde_json::Value| {
            serde_json::from_value::<Vec<T>>(v).map_err(Into::into)
        })
        .await
    }

    /// Like [`Self::get_all_paged`] for responses that wrap the list.
    pub async fn get_all_paged_with<T>(
        &self,
        path: &str,
        limit: usize,
        unwrap: impl Fn(serde_json::Value) -> Result<Vec<T>, ForgeError>,
    ) -> Result<Vec<T>, ForgeError> {
        let mut out = Vec::new();
        for page in 1..=MAX_PAGES {
            let items = unwrap(
                self.get(&with_query(path, &format!("page={page}&limit={limit}")))
                    .await?,
            )?;
            let short = items.len() < limit;
            out.extend(items);
            if short {
                break;
            }
        }
        Ok(out)
    }
}

pub fn with_query(path: &str, q: &str) -> String {
    if path.contains('?') {
        format!("{path}&{q}")
    } else {
        format!("{path}?{q}")
    }
}

fn retry_after(resp: &Response) -> Option<Duration> {
    let v = resp.headers().get("retry-after")?.to_str().ok()?;
    v.trim().parse::<u64>().ok().map(Duration::from_secs)
}

fn next_link(resp: &Response) -> Option<String> {
    let link = resp.headers().get("link")?.to_str().ok()?;
    parse_next_link(link)
}

pub fn parse_next_link(header: &str) -> Option<String> {
    header.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params
            .split(';')
            .any(|p| p.trim() == "rel=\"next\"")
            .then(|| {
                url.trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_string()
            })
    })
}

async fn check(resp: Response) -> Result<Response, ForgeError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let url = resp.url().path().to_string();
    let body: String = resp
        .text()
        .await
        .unwrap_or_default()
        .chars()
        .take(500)
        .collect();
    Err(match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => ForgeError::Unauthorized,
        StatusCode::NOT_FOUND => ForgeError::NotFound(url),
        StatusCode::TOO_MANY_REQUESTS => ForgeError::RateLimited,
        s => ForgeError::Http {
            status: s.as_u16(),
            body,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frg_009_parses_link_headers() {
        let h = r#"<https://g.example/api/v4/projects?id_after=42&per_page=100>; rel="next", <https://g.example/api/v4/projects?per_page=100>; rel="first""#;
        assert_eq!(
            parse_next_link(h).as_deref(),
            Some("https://g.example/api/v4/projects?id_after=42&per_page=100")
        );
        assert_eq!(parse_next_link(r#"<https://x>; rel="prev""#), None);
    }

    #[test]
    fn credentials_never_print() {
        let c = Credential::Token("glpat-secret".into());
        assert!(!format!("{c:?}").contains("secret"));
    }
}
