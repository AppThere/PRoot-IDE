//! Forge integrations (section 9): GitLab over REST v4, and Gitea and Forgejo
//! over `/api/v1` with one shared client. There is deliberately no GitHub
//! client (FRG-011); [`connect`] refuses GitHub hosts.

pub mod cilog;
pub mod detect;
pub mod forge;
pub mod gitea;
pub mod gitlab;
pub mod http;
pub mod oauth;
pub mod queue;
pub mod types;

pub use forge::{Forge, ReviewFilter};
pub use http::{ClientOptions, Credential};
pub use types::*;

use http::{AuthStyle, Http};

/// Detects the forge at `base_url` and returns a client for it.
pub async fn connect(
    base_url: &str,
    cred: Credential,
    opts: &ClientOptions,
) -> Result<Box<dyn Forge>, ForgeError> {
    let client = http::build_client(opts)?;
    let instance = detect::detect(&client, base_url, &cred).await?;
    Ok(client_for(client, instance, cred))
}

/// A client for an instance detected earlier (its capabilities are stored).
pub fn client_for(client: reqwest::Client, instance: Instance, cred: Credential) -> Box<dyn Forge> {
    match instance.kind {
        ForgeKind::GitLab => {
            let api = format!("{}/api/v4", instance.base_url);
            Box::new(gitlab::GitLab::new(
                Http::new(client, api, cred, AuthStyle::GitLab),
                instance,
            ))
        }
        ForgeKind::Gitea | ForgeKind::Forgejo => {
            let api = format!("{}/api/v1", instance.base_url);
            Box::new(gitea::Gitea::new(
                Http::new(client, api, cred, AuthStyle::Gitea),
                instance,
            ))
        }
    }
}
