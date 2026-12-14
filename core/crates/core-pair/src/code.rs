//! Pairing codes, offers and the `proot-ide://pair` link a QR code carries.

use std::time::Duration;

use rand::Rng;
use url::Url;

use crate::{Fingerprint, PairError, Result, now_ms};

/// How long a pairing code stays valid.
pub const OFFER_TTL: Duration = Duration::from_secs(5 * 60);
/// Wrong guesses before a code is burned. With 6 digits and SPAKE2 (one guess
/// per attempt), an attacker's chance is 5 in a million.
pub const MAX_ATTEMPTS: u32 = 5;
pub const CODE_DIGITS: usize = 6;
pub const URI_SCHEME: &str = "proot-ide";

/// A fresh random 6-digit code, uniformly distributed, leading zeros kept.
pub fn random_code() -> String {
    format!("{:06}", rand::rngs::OsRng.gen_range(0..1_000_000u32))
}

/// Normalises what a person typed ("123 456", "123-456") to six digits.
pub fn normalize_code(s: &str) -> Result<String> {
    let digits: String = s.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    if digits.len() != CODE_DIGITS || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(PairError::BadUri("a pairing code is six digits".into()));
    }
    Ok(digits)
}

/// The Core's one open pairing offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingOffer {
    pub code: String,
    pub expires_at_ms: u64,
    pub attempts_left: u32,
}

impl PairingOffer {
    pub fn new(code: String, ttl: Duration) -> Self {
        Self {
            code,
            expires_at_ms: now_ms() + ttl.as_millis() as u64,
            attempts_left: MAX_ATTEMPTS,
        }
    }

    pub fn expired(&self) -> bool {
        now_ms() >= self.expires_at_ms
    }
}

/// `proot-ide://pair?addr=HOST:PORT&fp=SHA256&code=123456`, the QR payload.
/// With the fingerprint the Shell pins the Core before pairing starts; a
/// typed code alone still pairs safely, because SPAKE2 binds both
/// certificates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairUri {
    pub addr: String,
    pub fingerprint: Option<Fingerprint>,
    pub code: Option<String>,
}

impl PairUri {
    pub fn to_uri(&self) -> String {
        let mut u = Url::parse(&format!("{URI_SCHEME}://pair")).expect("static url");
        {
            let mut q = u.query_pairs_mut();
            q.append_pair("addr", &self.addr);
            if let Some(fp) = &self.fingerprint {
                q.append_pair("fp", fp.as_str());
            }
            if let Some(c) = &self.code {
                q.append_pair("code", c);
            }
        }
        u.to_string()
    }

    /// Parses a `proot-ide://pair` link, or a bare `HOST:PORT` (or `HOST`,
    /// which gets the default port).
    pub fn parse(s: &str) -> Result<Self> {
        let s = s.trim();
        if !s.starts_with(&format!("{URI_SCHEME}:")) {
            return Ok(Self {
                addr: with_default_port(s)?,
                fingerprint: None,
                code: None,
            });
        }
        let u = Url::parse(s).map_err(|e| PairError::BadUri(e.to_string()))?;
        if u.host_str() != Some("pair") {
            return Err(PairError::BadUri(format!("not a pairing link: {s}")));
        }
        let mut out = Self {
            addr: String::new(),
            fingerprint: None,
            code: None,
        };
        for (k, v) in u.query_pairs() {
            match &*k {
                "addr" => out.addr = with_default_port(&v)?,
                "fp" => out.fingerprint = Some(Fingerprint::parse(&v)?),
                "code" => out.code = Some(normalize_code(&v)?),
                _ => {} // newer links may carry more
            }
        }
        if out.addr.is_empty() {
            return Err(PairError::BadUri("the link has no address".into()));
        }
        Ok(out)
    }
}

fn with_default_port(s: &str) -> Result<String> {
    let s = s.trim();
    if s.is_empty() || s.contains('/') || s.chars().any(char::is_whitespace) {
        return Err(PairError::BadUri(format!("not a host or host:port: {s}")));
    }
    // `[v6]:port`, `host:port`, bare `v6` or bare host.
    let has_port = if let Some(rest) = s.strip_prefix('[') {
        rest.contains("]:")
    } else {
        s.matches(':').count() == 1
    };
    if has_port {
        let port = s.rsplit(':').next().unwrap_or_default();
        port.parse::<u16>()
            .map_err(|_| PairError::BadUri(format!("bad port in {s}")))?;
        Ok(s.to_string())
    } else if s.contains(':') {
        Ok(format!("[{s}]:{}", crate::DEFAULT_PORT))
    } else {
        Ok(format!("{s}:{}", crate::DEFAULT_PORT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_004_codes_are_six_digits() {
        for _ in 0..200 {
            let c = random_code();
            assert_eq!(c.len(), 6);
            assert!(c.chars().all(|c| c.is_ascii_digit()));
        }
        assert_eq!(normalize_code("012 345").unwrap(), "012345");
        assert_eq!(normalize_code("012-345").unwrap(), "012345");
        assert!(normalize_code("12345").is_err());
        assert!(normalize_code("12345a").is_err());
    }

    #[test]
    fn arc_004_qr_link_round_trips() {
        let fp = Fingerprint::of(b"cert");
        let u = PairUri {
            addr: "192.168.1.20:7443".into(),
            fingerprint: Some(fp.clone()),
            code: Some("004211".into()),
        };
        let s = u.to_uri();
        assert!(s.starts_with("proot-ide://pair?addr=192.168.1.20%3A7443&fp="));
        assert_eq!(PairUri::parse(&s).unwrap(), u);
        let v6 = PairUri {
            addr: "[::1]:7443".into(),
            fingerprint: None,
            code: None,
        };
        assert_eq!(PairUri::parse(&v6.to_uri()).unwrap(), v6);
    }

    #[test]
    fn bare_addresses_get_the_default_port() {
        assert_eq!(PairUri::parse("desk.lan").unwrap().addr, "desk.lan:7443");
        assert_eq!(
            PairUri::parse("10.0.0.2:9000").unwrap().addr,
            "10.0.0.2:9000"
        );
        assert_eq!(PairUri::parse("::1").unwrap().addr, "[::1]:7443");
        assert!(PairUri::parse("10.0.0.2:x").is_err());
        assert!(PairUri::parse("proot-ide://pair?fp=00").is_err());
        assert!(PairUri::parse("proot-ide://other?addr=a:1").is_err());
    }

    #[test]
    fn offers_expire() {
        let o = PairingOffer::new("123456".into(), Duration::ZERO);
        assert!(o.expired());
        let o = PairingOffer::new("123456".into(), OFFER_TTL);
        assert!(!o.expired());
        assert_eq!(o.attempts_left, MAX_ATTEMPTS);
    }
}
