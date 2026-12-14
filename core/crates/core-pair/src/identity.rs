//! A Core's or Shell's own certificate and key, and certificate fingerprints.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{PairError, Result, write_private};

/// SHA-256 of a certificate's DER encoding, as 64 lowercase hex digits.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint(String);

impl Fingerprint {
    pub fn of(cert_der: &[u8]) -> Self {
        let digest = Sha256::digest(cert_der);
        let mut s = String::with_capacity(64);
        for b in digest {
            s.push_str(&format!("{b:02x}"));
        }
        Self(s)
    }

    /// Accepts 64 hex digits, with or without `:` or space separators, any case.
    pub fn parse(s: &str) -> Result<Self> {
        let hex: String = s
            .chars()
            .filter(|c| !matches!(c, ':' | ' ' | '-'))
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(PairError::BadUri(format!("not a SHA-256 fingerprint: {s}")));
        }
        Ok(Self(hex))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// First 16 hex digits in groups of four, for people comparing two screens.
    pub fn short(&self) -> String {
        self.0.as_bytes()[..16]
            .chunks(4)
            .map(|c| std::str::from_utf8(c).unwrap_or(""))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({})", self.short())
    }
}

/// A self-signed certificate and its private key.
#[derive(Clone)]
pub struct Identity {
    cert: CertificateDer<'static>,
    key: Arc<PrivatePkcs8KeyDer<'static>>,
    fingerprint: Fingerprint,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    /// Base64 DER certificate.
    cert: String,
    /// Base64 PKCS#8 private key.
    key: String,
}

impl Identity {
    /// A fresh ECDSA P-256 identity. `name` goes into the certificate's
    /// subject for people inspecting it; nothing checks it.
    pub fn generate(name: &str) -> Result<Self> {
        let key = rcgen::KeyPair::generate().map_err(|e| PairError::Cert(e.to_string()))?;
        let mut params = rcgen::CertificateParams::new(vec![crate::tls::SERVER_NAME.to_string()])
            .map_err(|e| PairError::Cert(e.to_string()))?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, name.to_string());
        // Validity is not checked (peers are pinned by fingerprint), but keep
        // the dates sane for tools that display them.
        params.not_before = rcgen::date_time_ymd(2024, 1, 1);
        params.not_after = rcgen::date_time_ymd(2124, 1, 1);
        let cert = params
            .self_signed(&key)
            .map_err(|e| PairError::Cert(e.to_string()))?;
        Ok(Self::from_der(cert.der().to_vec(), key.serialize_der()))
    }

    fn from_der(cert: Vec<u8>, key: Vec<u8>) -> Self {
        let fingerprint = Fingerprint::of(&cert);
        Self {
            cert: CertificateDer::from(cert),
            key: Arc::new(PrivatePkcs8KeyDer::from(key)),
            fingerprint,
        }
    }

    /// Loads the identity at `path`, creating it (readable by this user only)
    /// if it does not exist.
    pub fn load_or_create(path: &Path, name: &str) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let s: Stored = serde_json::from_slice(&bytes)
                    .map_err(|e| PairError::Store(format!("{}: {e}", path.display())))?;
                let decode = |v: &str| {
                    B64.decode(v)
                        .map_err(|e| PairError::Store(format!("{}: {e}", path.display())))
                };
                Ok(Self::from_der(decode(&s.cert)?, decode(&s.key)?))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let id = Self::generate(name)?;
                let stored = Stored {
                    cert: B64.encode(id.cert.as_ref()),
                    key: B64.encode(id.key.secret_pkcs8_der()),
                };
                write_private(
                    path,
                    &serde_json::to_vec_pretty(&stored).unwrap_or_default(),
                )?;
                Ok(id)
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn fingerprint(&self) -> &Fingerprint {
        &self.fingerprint
    }

    pub fn cert(&self) -> CertificateDer<'static> {
        self.cert.clone()
    }

    pub fn key(&self) -> PrivateKeyDer<'static> {
        PrivateKeyDer::Pkcs8(self.key.clone_key())
    }
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_004_identity_persists_with_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairing/core-identity.json");
        let a = Identity::load_or_create(&path, "core").unwrap();
        let b = Identity::load_or_create(&path, "core").unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert_eq!(a.fingerprint(), &Fingerprint::of(a.cert().as_ref()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dmode = std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dmode, 0o700);
        }
        let c = Identity::generate("other").unwrap();
        assert_ne!(a.fingerprint(), c.fingerprint());
    }

    #[test]
    fn fingerprint_parsing_accepts_common_spellings() {
        let id = Identity::generate("x").unwrap();
        let fp = id.fingerprint().as_str();
        let colons: String = fp
            .as_bytes()
            .chunks(2)
            .map(|c| std::str::from_utf8(c).unwrap().to_uppercase())
            .collect::<Vec<_>>()
            .join(":");
        assert_eq!(&Fingerprint::parse(&colons).unwrap(), id.fingerprint());
        assert!(Fingerprint::parse("abc").is_err());
        assert!(Fingerprint::parse(&"z".repeat(64)).is_err());
        assert_eq!(id.fingerprint().short().len(), 19);
    }
}
