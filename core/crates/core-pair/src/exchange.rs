//! The pairing exchange: SPAKE2 on the 6-digit code, then key confirmation
//! bound to both TLS certificate fingerprints.
//!
//! ```text
//! Shell                                        Core
//!   Start   { name, spake: X* }          ->
//!                                        <-    Reply  { spake: Y* }
//!   Confirm { mac: HMAC(K, "shell" | T) } ->
//!                                        <-    Paired { deviceId, mac: HMAC(K, "core" | T) }
//! ```
//!
//! `K` is the SPAKE2 key with the identities `shell:<shell fp>` and
//! `core:<core fp>`; `T` is the transcript (both fingerprints, the device
//! name and both SPAKE2 messages). Each end uses the fingerprints it saw in
//! its own TLS handshake, so a relay that terminates TLS makes the MACs
//! disagree. The Core sends its MAC only after checking the Shell's, so a
//! wrong guess teaches the guesser nothing beyond "wrong".

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD as B64;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use spake2::{Ed25519Group, Identity as SpakeId, Password, Spake2};

use crate::{Fingerprint, PairError, Result};

const VERSION: u32 = 1;
const TRANSCRIPT_LABEL: &[u8] = b"proot-ide/pair/v1";
/// Longest device name kept; longer names are cut.
pub const MAX_NAME: usize = 64;

/// One message of the pairing exchange, sent as a WebSocket text frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum PairMsg {
    #[serde(rename_all = "camelCase")]
    Start { v: u32, name: String, spake: String },
    #[serde(rename_all = "camelCase")]
    Reply { spake: String },
    #[serde(rename_all = "camelCase")]
    Confirm { mac: String },
    #[serde(rename_all = "camelCase")]
    Paired { device_id: String, mac: String },
    #[serde(rename_all = "camelCase")]
    Refused { reason: Refusal },
}

impl PairMsg {
    pub fn to_text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_text(s: &str) -> Result<Self> {
        serde_json::from_str(s).map_err(|e| PairError::Protocol(e.to_string()))
    }
}

/// Why a Core refused to pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// No pairing code is open on the Core.
    NoOffer,
    /// The code expired.
    Expired,
    /// Too many wrong codes; the Core must show a new one.
    TooManyAttempts,
    /// The code was wrong (or a relay sits between the two ends).
    WrongCode,
    /// The Shell speaks a pairing version the Core does not.
    Unsupported,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoOffer => "the Core has no pairing code open; start pairing on the Core first",
            Self::Expired => "the pairing code has expired; ask the Core for a new one",
            Self::TooManyAttempts => {
                "too many wrong codes; the code is no longer valid, ask the Core for a new one"
            }
            Self::WrongCode => "the pairing code was not accepted",
            Self::Unsupported => "the Core does not support this pairing version",
        })
    }
}

/// Removes control characters and cuts the name to [`MAX_NAME`] characters.
pub fn clean_name(name: &str) -> String {
    let n: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    let n = n.trim();
    if n.is_empty() {
        "Unnamed device".into()
    } else {
        n.to_string()
    }
}

fn spake_ids(core: &Fingerprint, shell: &Fingerprint) -> (Vec<u8>, Vec<u8>) {
    (
        format!("shell:{shell}").into_bytes(),
        format!("core:{core}").into_bytes(),
    )
}

fn transcript(core: &Fingerprint, shell: &Fingerprint, name: &str, x: &[u8], y: &[u8]) -> Vec<u8> {
    let mut t = Vec::new();
    for part in [
        TRANSCRIPT_LABEL,
        core.as_str().as_bytes(),
        shell.as_str().as_bytes(),
        name.as_bytes(),
        x,
        y,
    ] {
        t.extend_from_slice(&(part.len() as u32).to_be_bytes());
        t.extend_from_slice(part);
    }
    t
}

fn mac(key: &[u8], label: &[u8], transcript: &[u8]) -> Hmac<Sha256> {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac takes any key length");
    m.update(label);
    m.update(transcript);
    m
}

fn decode(s: &str) -> Result<Vec<u8>> {
    B64.decode(s)
        .map_err(|e| PairError::Protocol(format!("bad base64: {e}")))
}

/// The Shell's side. `core` is the fingerprint the Shell saw in TLS.
pub struct ShellSide {
    state: Spake2<Ed25519Group>,
    core: Fingerprint,
    shell: Fingerprint,
    name: String,
    x: Vec<u8>,
}

/// The Shell's state after the Core replied.
pub struct ShellKeyed {
    key: Vec<u8>,
    transcript: Vec<u8>,
}

impl ShellSide {
    pub fn start(code: &str, core: Fingerprint, shell: Fingerprint, name: &str) -> (Self, PairMsg) {
        let name = clean_name(name);
        let (a, b) = spake_ids(&core, &shell);
        let (state, x) = Spake2::<Ed25519Group>::start_a(
            &Password::new(code.as_bytes()),
            &SpakeId::new(&a),
            &SpakeId::new(&b),
        );
        let msg = PairMsg::Start {
            v: VERSION,
            name: name.clone(),
            spake: B64.encode(&x),
        };
        (
            Self {
                state,
                core,
                shell,
                name,
                x,
            },
            msg,
        )
    }

    /// Takes the Core's SPAKE2 message and returns the Shell's confirmation.
    pub fn on_reply(self, core_spake: &str) -> Result<(ShellKeyed, PairMsg)> {
        let y = decode(core_spake)?;
        let key = self
            .state
            .finish(&y)
            .map_err(|e| PairError::Protocol(format!("spake2: {e:?}")))?;
        let transcript = transcript(&self.core, &self.shell, &self.name, &self.x, &y);
        let tag = mac(&key, b"shell", &transcript).finalize().into_bytes();
        Ok((
            ShellKeyed { key, transcript },
            PairMsg::Confirm {
                mac: B64.encode(tag),
            },
        ))
    }
}

impl ShellKeyed {
    /// Checks the Core's confirmation.
    pub fn verify_core(&self, core_mac: &str) -> Result<()> {
        let tag = decode(core_mac)?;
        mac(&self.key, b"core", &self.transcript)
            .verify_slice(&tag)
            .map_err(|_| PairError::CoreNotVerified)
    }
}

/// The Core's side, created from the Shell's `Start`.
pub struct CoreSide {
    key: Vec<u8>,
    transcript: Vec<u8>,
    pub name: String,
}

impl CoreSide {
    /// Answers a `Start`; `shell` is the client certificate seen in TLS.
    pub fn respond(
        code: &str,
        core: &Fingerprint,
        shell: &Fingerprint,
        name: &str,
        shell_spake: &str,
    ) -> Result<(Self, PairMsg)> {
        let name = clean_name(name);
        let x = decode(shell_spake)?;
        let (a, b) = spake_ids(core, shell);
        let (state, y) = Spake2::<Ed25519Group>::start_b(
            &Password::new(code.as_bytes()),
            &SpakeId::new(&a),
            &SpakeId::new(&b),
        );
        let key = state
            .finish(&x)
            .map_err(|e| PairError::Protocol(format!("spake2: {e:?}")))?;
        let transcript = transcript(core, shell, &name, &x, &y);
        Ok((
            Self {
                key,
                transcript,
                name,
            },
            PairMsg::Reply {
                spake: B64.encode(&y),
            },
        ))
    }

    /// True when the Shell's confirmation proves it used the same code and
    /// saw the same two certificates.
    pub fn shell_confirmed(&self, shell_mac: &str) -> bool {
        decode(shell_mac)
            .map(|tag| {
                mac(&self.key, b"shell", &self.transcript)
                    .verify_slice(&tag)
                    .is_ok()
            })
            .unwrap_or(false)
    }

    /// The Core's own confirmation, sent once the Shell's checked out.
    pub fn core_mac(&self) -> String {
        B64.encode(
            mac(&self.key, b"core", &self.transcript)
                .finalize()
                .into_bytes(),
        )
    }
}

pub fn version_supported(v: u32) -> bool {
    v == VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fps() -> (Fingerprint, Fingerprint) {
        (
            Fingerprint::of(b"core cert"),
            Fingerprint::of(b"shell cert"),
        )
    }

    fn run(
        shell_code: &str,
        core_code: &str,
        shell_sees: &Fingerprint,
        core_sees: &Fingerprint,
    ) -> (bool, Result<()>) {
        let (core_fp, shell_fp) = fps();
        let (shell, start) =
            ShellSide::start(shell_code, shell_sees.clone(), shell_fp.clone(), "Pixel 9");
        let PairMsg::Start { name, spake, .. } = start else {
            panic!()
        };
        let (core, reply) =
            CoreSide::respond(core_code, &core_fp, core_sees, &name, &spake).unwrap();
        let _ = core_fp;
        let PairMsg::Reply { spake } = reply else {
            panic!()
        };
        let (keyed, confirm) = shell.on_reply(&spake).unwrap();
        let PairMsg::Confirm { mac } = confirm else {
            panic!()
        };
        let ok = core.shell_confirmed(&mac);
        (ok, keyed.verify_core(&core.core_mac()))
    }

    #[test]
    fn arc_004_same_code_pairs_both_ways() {
        let (core, shell) = fps();
        let (ok, verified) = run("123456", "123456", &core, &shell);
        assert!(ok);
        verified.unwrap();
    }

    #[test]
    fn arc_004_wrong_code_fails_on_both_sides() {
        let (core, shell) = fps();
        let (ok, verified) = run("123456", "123457", &core, &shell);
        assert!(!ok);
        assert!(matches!(verified, Err(PairError::CoreNotVerified)));
    }

    /// A relay terminating TLS shows each end a different certificate; even
    /// with the right code the exchange fails, and neither side accepts.
    #[test]
    fn arc_004_relay_between_the_ends_is_detected() {
        let (core, shell) = fps();
        let relay = Fingerprint::of(b"relay cert");
        // The Shell saw the relay's certificate instead of the Core's.
        let (ok, verified) = run("123456", "123456", &relay, &shell);
        assert!(!ok);
        assert!(verified.is_err());
        // The Core saw the relay's client certificate instead of the Shell's.
        let (ok, verified) = run("123456", "123456", &core, &relay);
        assert!(!ok);
        assert!(verified.is_err());
    }

    #[test]
    fn garbage_confirmation_is_rejected() {
        let (core_fp, shell_fp) = fps();
        let (_, start) = ShellSide::start("111111", core_fp.clone(), shell_fp.clone(), "x");
        let PairMsg::Start { spake, .. } = start else {
            panic!()
        };
        let (core, _) = CoreSide::respond("111111", &core_fp, &shell_fp, "x", &spake).unwrap();
        assert!(!core.shell_confirmed("not base64!"));
        assert!(!core.shell_confirmed(""));
    }

    #[test]
    fn messages_round_trip_and_names_are_cleaned() {
        let m = PairMsg::Refused {
            reason: Refusal::TooManyAttempts,
        };
        assert_eq!(
            m.to_text(),
            r#"{"type":"refused","reason":"too_many_attempts"}"#
        );
        assert_eq!(PairMsg::from_text(&m.to_text()).unwrap(), m);
        assert_eq!(clean_name("  Kev\u{7}'s phone\n "), "Kev's phone");
        assert_eq!(clean_name(""), "Unnamed device");
        assert_eq!(clean_name(&"x".repeat(200)).len(), MAX_NAME);
    }
}
