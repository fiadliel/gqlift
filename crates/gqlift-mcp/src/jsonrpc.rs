//! JSON-RPC 2.0 envelope parsing, strict ID validation, and response builders
//! for MCP's single-object JSON-RPC profile.

use serde_json::{Value, json};

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC error code for unknown RPC methods (`-32601`).
pub const METHOD_NOT_FOUND_ERROR: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const INTERNAL_ERROR: i64 = -32603;

/// Result of handling one stateless JSON-RPC 2.0 message.
#[derive(Debug)]
pub enum JsonRpcOutcome {
    /// A JSON-RPC response (success, tool-level `isError: true`, or in-protocol
    /// error such as unknown tool / bad tool arguments / internal error).
    /// HTTP transports return `200 OK`.
    Response(Value),
    /// A JSON-RPC framing, envelope, header, version, `_meta`, or unknown-method
    /// error. HTTP transports map `-32601` to `404 Not Found` and other framing
    /// errors to `400 Bad Request`.
    ProtocolError(Value),
    /// A JSON-RPC notification or client response accepted with no body.
    /// HTTP transports return `202 Accepted`.
    Accepted,
}

pub(crate) enum ParsedEnvelope {
    /// A client JSON-RPC response (`id` + `result`/`error`).
    ClientResponse,
    /// A JSON-RPC notification (no `id`, string `method`).
    Notification { method: String },
    /// A JSON-RPC request with a valid string or integer `id`.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
}

fn is_valid_request_id(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Number(number) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}

/// Extract a valid MCP JSON-RPC request ID (string or integer) from a raw body.
///
/// Returns `None` for notifications (missing `id`), malformed JSON, or invalid
/// ID types (such as `null`, booleans, floats, arrays, or objects). Useful for
/// preserving request correlation on transport-level timeouts.
#[must_use]
pub fn request_id(body: &[u8]) -> Option<Value> {
    let Value::Object(map) = serde_json::from_slice::<Value>(body).ok()? else {
        return None;
    };
    let id = map.get("id")?;
    is_valid_request_id(id).then(|| id.clone())
}

pub(crate) fn error_body(id: &Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

pub(crate) fn protocol_error(id: &Value, code: i64, message: impl Into<String>) -> JsonRpcOutcome {
    JsonRpcOutcome::ProtocolError(error_body(id, code, message))
}

pub(crate) fn response_error(id: &Value, code: i64, message: impl Into<String>) -> JsonRpcOutcome {
    JsonRpcOutcome::Response(error_body(id, code, message))
}

pub(crate) fn ok_response(id: &Value, result: &Value) -> JsonRpcOutcome {
    JsonRpcOutcome::Response(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    }))
}

pub(crate) fn parse_envelope(body: &[u8]) -> Result<ParsedEnvelope, JsonRpcOutcome> {
    let raw: Value = serde_json::from_slice(body).map_err(|error| {
        protocol_error(&Value::Null, PARSE_ERROR, format!("Parse error: {error}"))
    })?;
    let Value::Object(mut map) = raw else {
        return Err(protocol_error(
            &Value::Null,
            INVALID_REQUEST,
            "Invalid Request: expected a single JSON-RPC 2.0 object",
        ));
    };

    if map.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        let error_id = map
            .get("id")
            .filter(|value| is_valid_request_id(value))
            .cloned()
            .unwrap_or(Value::Null);
        return Err(protocol_error(
            &error_id,
            INVALID_REQUEST,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }

    // Client JSON-RPC responses (`id` + `result` or `error`, with no `method`)
    // are acknowledged with HTTP 202 Accepted. Error responses may carry `null`.
    if !map.contains_key("method") && (map.contains_key("result") || map.contains_key("error")) {
        let valid_response_id = match map.get("id") {
            Some(value) if is_valid_request_id(value) => true,
            Some(Value::Null) => map.contains_key("error"),
            _ => false,
        };
        if valid_response_id {
            return Ok(ParsedEnvelope::ClientResponse);
        }
    }

    // Notifications omit `id`, carry a string `method`, and never receive a
    // JSON-RPC result body (though HTTP routing headers are still checked).
    if !map.contains_key("id") {
        if let Some(Value::String(method)) = map.remove("method") {
            return Ok(ParsedEnvelope::Notification { method });
        }
        return Err(protocol_error(
            &Value::Null,
            INVALID_REQUEST,
            "Invalid Request: method must be a string",
        ));
    }

    // Reject explicit invalid IDs (including `null`, booleans, floats, arrays,
    // or objects) before dispatch so malformed calls cannot execute.
    let id = match map.remove("id") {
        Some(value) if is_valid_request_id(&value) => value,
        _ => {
            return Err(protocol_error(
                &Value::Null,
                INVALID_REQUEST,
                "Invalid Request: id must be a string or integer",
            ));
        }
    };

    let Some(Value::String(method)) = map.remove("method") else {
        return Err(protocol_error(
            &id,
            INVALID_REQUEST,
            "Invalid Request: method must be a string",
        ));
    };
    let params = map.remove("params").unwrap_or(Value::Null);

    Ok(ParsedEnvelope::Request { id, method, params })
}
