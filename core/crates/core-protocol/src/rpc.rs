//! JSON-RPC 2.0 envelope and LF-delimited framing used on every transport
//! (Unix socket, named pipe, WebSocket, stdio).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const JSONRPC: &str = "2.0";

/// Any message on the wire. Requests have `id` and `method`; notifications
/// have `method` only; responses have `id` and `result` or `error`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Message {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("JSON-RPC error {code}: {message}")]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

pub mod codes {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// Application errors.
    pub const NOT_FOUND: i64 = -32001;
    pub const INCOMPATIBLE_VERSION: i64 = -32002;
    pub const DENIED: i64 = -32003;
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }
}

impl Message {
    pub fn request(id: impl Into<Value>, method: &str, params: impl Serialize) -> Self {
        Self {
            jsonrpc: JSONRPC.into(),
            id: Some(id.into()),
            method: Some(method.into()),
            params: Some(serde_json::to_value(params).unwrap_or(Value::Null)),
            ..Default::default()
        }
    }

    pub fn notification(method: &str, params: impl Serialize) -> Self {
        Self {
            jsonrpc: JSONRPC.into(),
            method: Some(method.into()),
            params: Some(serde_json::to_value(params).unwrap_or(Value::Null)),
            ..Default::default()
        }
    }

    pub fn response(id: Value, result: impl Serialize) -> Self {
        Self {
            jsonrpc: JSONRPC.into(),
            id: Some(id),
            result: Some(serde_json::to_value(result).unwrap_or(Value::Null)),
            ..Default::default()
        }
    }

    pub fn error_response(id: Option<Value>, error: RpcError) -> Self {
        Self {
            jsonrpc: JSONRPC.into(),
            id: Some(id.unwrap_or(Value::Null)),
            error: Some(error),
            ..Default::default()
        }
    }

    pub fn is_request(&self) -> bool {
        self.method.is_some() && self.id.is_some()
    }

    pub fn is_notification(&self) -> bool {
        self.method.is_some() && self.id.is_none()
    }

    /// Encode as one LF-terminated line. serde_json never emits raw newlines.
    pub fn to_line(&self) -> String {
        let mut s = serde_json::to_string(self).expect("JSON-RPC message serializes");
        s.push('\n');
        s
    }

    pub fn from_line(line: &str) -> Result<Self, RpcError> {
        let m: Message = serde_json::from_str(line.trim_end_matches(['\r', '\n']))
            .map_err(|e| RpcError::new(codes::PARSE_ERROR, e.to_string()))?;
        if m.jsonrpc != JSONRPC {
            return Err(RpcError::new(
                codes::INVALID_REQUEST,
                "jsonrpc must be \"2.0\"",
            ));
        }
        Ok(m)
    }

    /// Decode typed params, mapping failures to `INVALID_PARAMS`.
    pub fn params_as<T: serde::de::DeserializeOwned>(&self) -> Result<T, RpcError> {
        serde_json::from_value(
            self.params
                .clone()
                .unwrap_or(Value::Object(Default::default())),
        )
        .map_err(|e| RpcError::new(codes::INVALID_PARAMS, e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionTextParams, methods};

    #[test]
    fn arc_010_request_round_trip() {
        let m = Message::request(
            1,
            methods::SESSION_PROMPT,
            SessionTextParams {
                session_id: "s".into(),
                text: "multi\nline".into(),
            },
        );
        let line = m.to_line();
        assert_eq!(line.matches('\n').count(), 1);
        let back = Message::from_line(&line).unwrap();
        assert!(back.is_request());
        let p: SessionTextParams = back.params_as().unwrap();
        assert_eq!(p.text, "multi\nline");
    }

    #[test]
    fn arc_010_rejects_wrong_version() {
        assert!(Message::from_line(r#"{"jsonrpc":"1.0","method":"x"}"#).is_err());
        assert_eq!(
            Message::from_line("{nope").unwrap_err().code,
            codes::PARSE_ERROR
        );
    }
}
