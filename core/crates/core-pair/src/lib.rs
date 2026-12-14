//! The paired-Core connection (`ARC-004`, ADR 0009).
//!
//! A Shell reaches a Core on another machine, or a Core running inside Termux
//! on the same phone (ADR 0008), over WebSocket with mutual TLS 1.3. Both
//! ends hold a self-signed certificate and recognise each other by its
//! SHA-256 fingerprint; no certificate authority is involved.
//!
//! The fingerprints are exchanged once, during **pairing**: the Core shows a
//! 6-digit code (and a QR code carrying the same code plus the Core's
//! fingerprint), and the Shell proves it knows the code with SPAKE2. SPAKE2
//! gives an attacker one guess per attempt, so a 6-digit code with an attempt
//! limit is safe even against someone who can intercept the connection,
//! which a plain hash of the code would not be. Both TLS fingerprints are
//! bound into the exchange, so a relay between the two ends makes it fail.
//!
//! After pairing the Core keeps the Shell's fingerprint as a **paired device**
//! (`SEC-030`) and the Shell pins the Core's fingerprint. Revoking a device
//! closes its open connections at once and refuses new ones.

pub mod client;
pub mod code;
pub mod devices;
pub mod exchange;
pub mod identity;
pub mod server;
pub mod tls;

use std::path::{Path, PathBuf};

pub use code::{PairUri, PairingOffer};
pub use devices::{DeviceStore, PairedDevice};
pub use identity::{Fingerprint, Identity};

/// WebSocket path for the one-time pairing exchange.
pub const PAIR_PATH: &str = "/pair";
/// WebSocket path for the Shell protocol, open only to paired devices.
pub const SHELL_PATH: &str = "/shell";
/// Default TCP port for a Core's remote listener.
pub const DEFAULT_PORT: u16 = 7443;
/// Largest WebSocket message accepted, matching the local socket's line limit.
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum PairError {
    #[error("i/o: {0}")]
    Io(#[from] std::io::Error),
    #[error("tls: {0}")]
    Tls(#[from] rustls::Error),
    #[error("websocket: {0}")]
    Ws(#[from] Box<tokio_tungstenite::tungstenite::Error>),
    #[error("certificate: {0}")]
    Cert(String),
    #[error("stored pairing data is unreadable: {0}")]
    Store(String),
    #[error("invalid pairing link: {0}")]
    BadUri(String),
    /// The other end broke the pairing exchange's message order or format.
    #[error("pairing protocol error: {0}")]
    Protocol(String),
    /// The Core refused the pairing, with its reason code (see [`exchange::Refusal`]).
    #[error("{0}")]
    Refused(exchange::Refusal),
    /// The Core's confirmation did not match: wrong Core, or someone in between.
    #[error("the Core could not prove it knows the pairing code; it may not be the Core you meant")]
    CoreNotVerified,
    #[error("the Core's certificate does not match the paired fingerprint")]
    FingerprintMismatch,
    #[error("this device is not paired with that Core")]
    NotPaired,
    #[error("timed out")]
    Timeout,
}

impl From<tokio_tungstenite::tungstenite::Error> for PairError {
    fn from(e: tokio_tungstenite::tungstenite::Error) -> Self {
        Self::Ws(Box::new(e))
    }
}

pub type Result<T, E = PairError> = std::result::Result<T, E>;

/// Writes a file only this user can read, replacing it atomically.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    }
    let tmp = dir.join(format!(
        ".{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("pair")
    ));
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
