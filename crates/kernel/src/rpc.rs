//! JSON-RPC 2.0 envelopes and the core's error kinds.
//!
//! Every failure a client can see is an [`RpcError`] with a stable `kind`, a
//! human `message`, and a `hint` saying what to do next. The kind decides the
//! JSON-RPC code and the CLI's exit code, so the three never drift apart.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A request id: a number or a string. A request without one is a
/// notification and gets no answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Number(i64),
    String(String),
}

/// A request as parsed from the wire.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub id: Option<Id>,
    pub method: String,
    pub params: Value,
}

/// What can go wrong, as a client sees it. The names are part of the API and
/// only grow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The input was not JSON.
    Parse,
    /// The input was JSON but not a JSON-RPC 2.0 request.
    InvalidRequest,
    /// No method has that name.
    MethodNotFound,
    /// The params did not match the method's schema, or a value was refused.
    InvalidParams,
    /// The thing named does not exist.
    NotFound,
    /// The change clashes with what already exists.
    Conflict,
    /// The core could not be reached or is shutting down.
    Unavailable,
    /// The state on disk was written by a newer build.
    Incompatible,
    /// A bug or an IO failure inside the core.
    Internal,
    /// The caller's tier may not do this: a session acting as the operator,
    /// or on another session's things.
    Forbidden,
}

impl ErrorKind {
    /// Every kind, in the order the docs list them.
    pub const ALL: [ErrorKind; 10] = [
        ErrorKind::Parse,
        ErrorKind::InvalidRequest,
        ErrorKind::MethodNotFound,
        ErrorKind::InvalidParams,
        ErrorKind::NotFound,
        ErrorKind::Conflict,
        ErrorKind::Unavailable,
        ErrorKind::Incompatible,
        ErrorKind::Internal,
        ErrorKind::Forbidden,
    ];

    /// The kind's name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::Parse => "parse",
            ErrorKind::InvalidRequest => "invalid_request",
            ErrorKind::MethodNotFound => "method_not_found",
            ErrorKind::InvalidParams => "invalid_params",
            ErrorKind::NotFound => "not_found",
            ErrorKind::Conflict => "conflict",
            ErrorKind::Unavailable => "unavailable",
            ErrorKind::Incompatible => "incompatible",
            ErrorKind::Internal => "internal",
            ErrorKind::Forbidden => "forbidden",
        }
    }

    /// The JSON-RPC error code. The first four are the standard's own.
    pub fn code(self) -> i64 {
        match self {
            ErrorKind::Parse => -32700,
            ErrorKind::InvalidRequest => -32600,
            ErrorKind::MethodNotFound => -32601,
            ErrorKind::InvalidParams => -32602,
            ErrorKind::Internal => -32603,
            ErrorKind::NotFound => -32001,
            ErrorKind::Conflict => -32002,
            ErrorKind::Unavailable => -32003,
            ErrorKind::Incompatible => -32004,
            ErrorKind::Forbidden => -32005,
        }
    }

    /// The CLI's exit code for this kind. 0 is success and 1 is reserved for
    /// a failure that is not an API error.
    pub fn exit_code(self) -> i32 {
        match self {
            ErrorKind::Internal => 70,
            ErrorKind::Parse | ErrorKind::InvalidRequest => 65,
            ErrorKind::MethodNotFound | ErrorKind::InvalidParams => 64,
            ErrorKind::NotFound => 66,
            ErrorKind::Conflict => 73,
            ErrorKind::Unavailable => 69,
            ErrorKind::Incompatible => 78,
            ErrorKind::Forbidden => 77,
        }
    }

    /// The hint used when the error itself gives none.
    fn default_hint(self) -> &'static str {
        match self {
            ErrorKind::Parse => "Send one JSON object per line.",
            ErrorKind::InvalidRequest => {
                "Send {\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"…\",\"params\":{}}."
            }
            ErrorKind::MethodNotFound => "Run `dispatch-core help` to list methods.",
            ErrorKind::InvalidParams => "Run `dispatch-core help <command>` for its inputs.",
            ErrorKind::NotFound => "Check the name, or list what exists.",
            ErrorKind::Conflict => "List what exists and change that instead.",
            ErrorKind::Unavailable => "Run `dispatch-core core status`.",
            ErrorKind::Incompatible => "Run the newer dispatch-core that wrote this state.",
            ErrorKind::Internal => "Run `dispatch-core core logs` and report what it shows.",
            ErrorKind::Forbidden => "Ask the operator to do it, or do it from their own shell.",
        }
    }
}

/// An error as a client sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub kind: ErrorKind,
    pub message: String,
    pub hint: String,
}

impl RpcError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        RpcError {
            kind,
            message: message.into(),
            hint: kind.default_hint().to_owned(),
        }
    }

    /// Replace the default hint with one that fits this failure.
    #[must_use]
    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidParams, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::NotFound, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Conflict, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Internal, message)
    }

    /// The `error` member of a response.
    pub fn to_json(&self) -> Value {
        json!({
            "code": self.kind.code(),
            "message": self.message,
            "data": { "kind": self.kind.as_str(), "hint": self.hint },
        })
    }

    /// Read an error back from a response's `error` member. A code this build
    /// does not know becomes `internal`, keeping the message.
    pub fn from_json(error: &Value) -> Self {
        let message = error["message"]
            .as_str()
            .unwrap_or("unknown error")
            .to_owned();
        let kind = error["data"]["kind"]
            .as_str()
            .and_then(|k| ErrorKind::ALL.into_iter().find(|kind| kind.as_str() == k))
            .or_else(|| {
                let code = error["code"].as_i64()?;
                ErrorKind::ALL.into_iter().find(|kind| kind.code() == code)
            })
            .unwrap_or(ErrorKind::Internal);
        let mut err = RpcError::new(kind, message);
        if let Some(hint) = error["data"]["hint"].as_str() {
            hint.clone_into(&mut err.hint);
        }
        err
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.message)
    }
}

impl std::error::Error for RpcError {}

/// Why a line could not become a [`Request`]. Carries the id when one was
/// readable, so the error answer can name it.
#[derive(Debug, Clone, PartialEq)]
pub struct BadRequest {
    pub id: Option<Id>,
    pub error: RpcError,
}

/// Parse one wire message into a request.
pub fn parse_request(text: &str) -> Result<Request, BadRequest> {
    let value: Value = serde_json::from_str(text).map_err(|err| BadRequest {
        id: None,
        error: RpcError::new(ErrorKind::Parse, format!("not JSON: {err}")),
    })?;
    request_from_value(value)
}

/// Check that a JSON value is a JSON-RPC 2.0 request.
pub fn request_from_value(value: Value) -> Result<Request, BadRequest> {
    let invalid = |id: Option<Id>, message: &str| BadRequest {
        id,
        error: RpcError::new(ErrorKind::InvalidRequest, message),
    };
    let Value::Object(mut map) = value else {
        return Err(invalid(None, "a request must be a JSON object"));
    };
    let id = match map.remove("id") {
        None => None,
        Some(raw) => match serde_json::from_value::<Id>(raw) {
            Ok(id) => Some(id),
            Err(_) => return Err(invalid(None, "`id` must be a number or a string")),
        },
    };
    if map.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(invalid(id, "`jsonrpc` must be \"2.0\""));
    }
    let Some(Value::String(method)) = map.remove("method") else {
        return Err(invalid(id, "`method` must be a string"));
    };
    let params = match map.remove("params") {
        None | Some(Value::Null) => Value::Object(serde_json::Map::new()),
        Some(params @ Value::Object(_)) => params,
        Some(_) => return Err(invalid(id, "`params` must be an object (by-name params)")),
    };
    Ok(Request { id, method, params })
}

/// A success response.
pub fn response_ok(id: &Id, result: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// An error response. `id` is null when the request's id could not be read.
pub fn response_err(id: Option<&Id>, error: &RpcError) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": error.to_json() })
}

/// A notification from the core (no id, no answer expected).
pub fn notification(method: &str, params: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_json_is_a_parse_error_with_a_null_id() {
        let bad = parse_request("{not json").unwrap_err();
        assert_eq!(bad.error.kind, ErrorKind::Parse);
        assert_eq!(bad.id, None);
        let wire = response_err(bad.id.as_ref(), &bad.error);
        assert_eq!(wire["id"], Value::Null);
        assert_eq!(wire["error"]["code"], -32700);
        assert_eq!(wire["error"]["data"]["kind"], "parse");
        assert!(
            wire["error"]["data"]["hint"]
                .as_str()
                .is_some_and(|h| !h.is_empty())
        );
    }

    #[test]
    fn a_request_without_the_version_is_invalid_and_keeps_its_id() {
        let bad = parse_request(r#"{"id":7,"method":"x"}"#).unwrap_err();
        assert_eq!(bad.error.kind, ErrorKind::InvalidRequest);
        assert_eq!(bad.id, Some(Id::Number(7)));
    }

    #[test]
    fn positional_params_are_refused() {
        let bad =
            parse_request(r#"{"jsonrpc":"2.0","id":"a","method":"x","params":[1]}"#).unwrap_err();
        assert_eq!(bad.error.kind, ErrorKind::InvalidRequest);
        assert_eq!(bad.id, Some(Id::String("a".into())));
    }

    #[test]
    fn missing_params_become_an_empty_object() {
        let req = parse_request(r#"{"jsonrpc":"2.0","id":1,"method":"x"}"#).unwrap();
        assert_eq!(req.params, json!({}));
        assert_eq!(req.method, "x");
    }

    #[test]
    fn errors_round_trip_through_the_wire() {
        let err = RpcError::not_found("no project p-1").hint("Run `project list`.");
        assert_eq!(RpcError::from_json(&err.to_json()), err);
    }

    #[test]
    fn every_kind_has_a_distinct_code_and_name() {
        let mut codes: Vec<_> = ErrorKind::ALL.iter().map(|k| k.code()).collect();
        let mut names: Vec<_> = ErrorKind::ALL.iter().map(|k| k.as_str()).collect();
        codes.sort_unstable();
        codes.dedup();
        names.sort_unstable();
        names.dedup();
        assert_eq!(codes.len(), ErrorKind::ALL.len());
        assert_eq!(names.len(), ErrorKind::ALL.len());
    }

    #[test]
    fn exit_codes_avoid_success_and_the_generic_failure() {
        for kind in ErrorKind::ALL {
            assert!(kind.exit_code() > 1, "{kind:?}");
        }
    }
}
