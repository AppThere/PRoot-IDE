//! Uniform retry with exponential backoff, full jitter and `Retry-After`
//! handling, shared by every provider (`PRV-006`).
//!
//! Retries happen only before a response stream starts; a stream that fails
//! midway surfaces the error to the agent, which retries the whole turn.

use std::future::Future;
use std::time::Duration;

use rand::Rng;
use reqwest::{RequestBuilder, Response, StatusCode};
use tokio_util::sync::CancellationToken;

use crate::provider::ProviderError;

#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    pub base_delay: Duration,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    pub fn none() -> Self {
        Self {
            max_attempts: 1,
            ..Self::default()
        }
    }

    /// Delay before retry number `attempt` (1-based). A server-sent
    /// `Retry-After` wins over the computed backoff (capped at `max_delay`).
    pub fn delay(
        &self,
        attempt: u32,
        retry_after: Option<Duration>,
        rng: &mut impl Rng,
    ) -> Duration {
        if let Some(ra) = retry_after {
            return ra.min(self.max_delay);
        }
        let exp = self
            .base_delay
            .saturating_mul(1u32 << attempt.saturating_sub(1).min(16));
        let cap = exp.min(self.max_delay);
        // Full jitter: uniform in [0, cap], never zero so we do not hammer.
        let ms =
            rng.gen_range((cap.as_millis() as u64 / 10).max(1)..=cap.as_millis().max(1) as u64);
        Duration::from_millis(ms)
    }

    /// Run `op` until it succeeds, fails permanently, or attempts run out.
    pub async fn run<T, F, Fut>(
        &self,
        cancel: &CancellationToken,
        mut op: F,
    ) -> Result<T, ProviderError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, ProviderError>>,
    {
        let mut attempt = 1;
        loop {
            let result = tokio::select! {
                _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                r = op() => r,
            };
            match result {
                Err(e) if e.is_transient() && attempt < self.max_attempts => {
                    let retry_after = match &e {
                        ProviderError::RateLimited {
                            retry_after_ms: Some(ms),
                        } => Some(Duration::from_millis(*ms)),
                        _ => None,
                    };
                    let d = self.delay(attempt, retry_after, &mut rand::thread_rng());
                    tracing::warn!(attempt, delay_ms = d.as_millis() as u64, error = %e, "retrying model request");
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                        _ = tokio::time::sleep(d) => {}
                    }
                    attempt += 1;
                }
                other => return other,
            }
        }
    }
}

/// Parse `Retry-After` as delta-seconds (HTTP-date is rare from model APIs and treated as absent).
pub fn parse_retry_after(value: Option<&str>) -> Option<Duration> {
    let v = value?.trim();
    v.parse::<f64>()
        .ok()
        .filter(|s| *s >= 0.0 && s.is_finite())
        .map(Duration::from_secs_f64)
}

/// Send a request and map non-success statuses to [`ProviderError`]s.
pub async fn send(builder: RequestBuilder) -> Result<Response, ProviderError> {
    let resp = builder
        .send()
        .await
        .map_err(|e| ProviderError::Network(e.to_string()))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        let ra = parse_retry_after(
            resp.headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()),
        );
        return Err(ProviderError::RateLimited {
            retry_after_ms: ra.map(|d| d.as_millis() as u64),
        });
    }
    let body = resp.text().await.unwrap_or_default();
    Err(ProviderError::Http {
        status: status.as_u16(),
        body: body.chars().take(2000).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    #[test]
    fn prv_006_backoff_is_bounded_and_honours_retry_after() {
        let p = RetryPolicy::default();
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        for attempt in 1..10 {
            let d = p.delay(attempt, None, &mut rng);
            assert!(d <= p.max_delay);
            assert!(d > Duration::ZERO);
        }
        assert_eq!(
            p.delay(1, Some(Duration::from_secs(3)), &mut rng),
            Duration::from_secs(3)
        );
        assert_eq!(
            p.delay(1, Some(Duration::from_secs(999)), &mut rng),
            p.max_delay
        );
        assert_eq!(parse_retry_after(Some("2")), Some(Duration::from_secs(2)));
        assert_eq!(
            parse_retry_after(Some("Wed, 21 Oct 2015 07:28:00 GMT")),
            None
        );
    }

    #[tokio::test(start_paused = true)]
    async fn prv_006_retries_transient_errors_only() {
        let p = RetryPolicy {
            max_attempts: 3,
            base_delay: Duration::from_millis(10),
            max_delay: Duration::from_millis(50),
        };
        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        let r: Result<u32, _> = p
            .run(&CancellationToken::new(), || {
                let c = c.clone();
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                    if n < 3 {
                        Err(ProviderError::RateLimited {
                            retry_after_ms: Some(1),
                        })
                    } else {
                        Ok(n)
                    }
                }
            })
            .await;
        assert_eq!(r, Ok(3));

        let calls = Arc::new(AtomicU32::new(0));
        let c = calls.clone();
        let r: Result<u32, _> = p
            .run(&CancellationToken::new(), || {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Err(ProviderError::Http {
                        status: 400,
                        body: "bad".into(),
                    })
                }
            })
            .await;
        assert!(r.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1, "4xx must not be retried");
    }
}
