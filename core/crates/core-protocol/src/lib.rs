//! The Shell protocol (`ARC-010`..`ARC-012`).
//!
//! Payload types live in [`generated`], produced from
//! `protocol/shell-protocol.schema.json` by `protocol-codegen` (`ARC-011`).
//! This file only adds the generic JSON-RPC 2.0 envelope, which carries no
//! protocol-specific fields, and the version-compatibility rule.

#[rustfmt::skip]
mod generated;
pub mod rpc;

pub use generated::*;

/// `ARC-012`: a Shell refuses a Core with a different major version. Minor and
/// patch differences are tolerated (unknown fields and notifications are ignored).
pub fn is_compatible(ours: &str, theirs: &str) -> bool {
    fn major(v: &str) -> Option<u64> {
        v.trim_start_matches('v').split('.').next()?.parse().ok()
    }
    match (major(ours), major(theirs)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arc_012_major_version_gate() {
        assert!(is_compatible("0.1.0", "0.9.3"));
        assert!(is_compatible("1.2.0", "1.0.0"));
        assert!(!is_compatible("1.0.0", "2.0.0"));
        assert!(!is_compatible("1.0.0", "garbage"));
    }

    #[test]
    fn arc_012_unknown_fields_tolerated() {
        let json = r#"{"sessionId":"s1","text":"hi","futureField":42}"#;
        let p: SessionTextParams = serde_json::from_str(json).unwrap();
        assert_eq!(p.text, "hi");
    }

    /// Golden files are shared with the Kotlin round-trip test (section 14.4).
    #[test]
    fn golden_files_round_trip() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/golden");
        let mut count = 0;
        for entry in std::fs::read_dir(&dir).expect("golden dir") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let original: serde_json::Value = serde_json::from_str(&text).unwrap();
            let ty = path
                .file_stem()
                .unwrap()
                .to_str()
                .unwrap()
                .split('.')
                .next()
                .unwrap();
            let reencoded = golden::round_trip(ty, &original)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert_eq!(original, reencoded, "{} did not round-trip", path.display());
            count += 1;
        }
        assert!(count >= 5, "expected golden files in {}", dir.display());
    }

    mod golden {
        use super::super::*;
        use serde_json::Value;

        fn rt<T: serde::Serialize + serde::de::DeserializeOwned>(
            v: &Value,
        ) -> Result<Value, String> {
            let t: T = serde_json::from_value(v.clone()).map_err(|e| e.to_string())?;
            serde_json::to_value(t).map_err(|e| e.to_string())
        }

        pub fn round_trip(ty: &str, v: &Value) -> Result<Value, String> {
            match ty {
                "HelloResult" => rt::<HelloResult>(v),
                "SessionInfo" => rt::<SessionInfo>(v),
                "SessionSnapshot" => rt::<SessionSnapshot>(v),
                "SessionEventParams" => rt::<SessionEventParams>(v),
                "A2uiActionParams" => rt::<A2uiActionParams>(v),
                "A2uiMessageParams" => rt::<A2uiMessageParams>(v),
                "FsListResult" => rt::<FsListResult>(v),
                "PairingOffer" => rt::<PairingOffer>(v),
                "DeviceListResult" => rt::<DeviceListResult>(v),
                other => Err(format!("no golden mapping for {other}")),
            }
        }
    }
}
