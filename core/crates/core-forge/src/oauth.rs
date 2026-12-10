//! FRG-003: OAuth2 authorization code with PKCE (RFC 7636) as a public client,
//! redirecting to a loopback IP on desktop or an app link on Android.

use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::types::{ForgeError, ForgeKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut bytes);
        Self::from_verifier(base64url(&bytes))
    }

    pub fn from_verifier(verifier: String) -> Self {
        let challenge = base64url(&Sha256::digest(verifier.as_bytes()));
        Self {
            verifier,
            challenge,
        }
    }
}

/// A random `state` value for CSRF protection.
pub fn new_state() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64url(&bytes)
}

pub fn base64url(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, b)| acc | (*b as u32) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// `http://127.0.0.1:<port>/callback`: an IP literal, not `localhost` (RFC 8252 §7.3).
pub fn loopback_redirect(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

fn endpoints(kind: ForgeKind) -> (&'static str, &'static str) {
    match kind {
        ForgeKind::GitLab => ("/oauth/authorize", "/oauth/token"),
        ForgeKind::Gitea | ForgeKind::Forgejo => {
            ("/login/oauth/authorize", "/login/oauth/access_token")
        }
    }
}

pub fn authorize_url(
    kind: ForgeKind,
    base: &str,
    client_id: &str,
    redirect_uri: &str,
    scopes: &[&str],
    state: &str,
    pkce: &Pkce,
) -> String {
    let mut url = url::Url::parse(&format!(
        "{}{}",
        base.trim_end_matches('/'),
        endpoints(kind).0
    ))
    .expect("base URL was validated");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("state", state)
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("scope", &scopes.join(" "));
    url.into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub expires_in: Option<u64>,
}

pub async fn exchange_code(
    client: &reqwest::Client,
    kind: ForgeKind,
    base: &str,
    client_id: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<TokenSet, ForgeError> {
    let url = format!("{}{}", base.trim_end_matches('/'), endpoints(kind).1);
    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", client_id),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    let resp = client
        .post(url)
        .header("Accept", "application/json")
        .form(&form)
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(ForgeError::Unauthorized);
    }
    Ok(resp.json().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frg_003_pkce_matches_rfc7636_example() {
        let p = Pkce::from_verifier("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk".into());
        assert_eq!(p.challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let g = Pkce::generate();
        assert_eq!(g.verifier.len(), 43);
        assert_ne!(g.verifier, Pkce::generate().verifier);
    }

    #[test]
    fn frg_003_authorize_url_uses_s256_and_loopback_ip() {
        let p = Pkce::from_verifier("v".repeat(43));
        let u = authorize_url(
            ForgeKind::Forgejo,
            "https://codeberg.org",
            "cid",
            &loopback_redirect(48123),
            &["read:repository"],
            "st",
            &p,
        );
        assert!(u.starts_with("https://codeberg.org/login/oauth/authorize?"));
        assert!(u.contains("code_challenge_method=S256"));
        assert!(u.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A48123%2Fcallback"));
        let g = authorize_url(
            ForgeKind::GitLab,
            "https://gitlab.com",
            "cid",
            "app://cb",
            &["api"],
            "st",
            &p,
        );
        assert!(g.starts_with("https://gitlab.com/oauth/authorize?"));
    }

    #[test]
    fn base64url_has_no_padding() {
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }
}
