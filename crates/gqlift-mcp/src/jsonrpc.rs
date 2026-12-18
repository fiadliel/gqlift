//! JSON-RPC 2.0 envelope parsing, strict ID validation, and response builders
//! for MCP's single-object JSON-RPC profile.

use std::borrow::Cow;

use gqlift_server::{JsonVariables, validate_json};
use serde_json::{Value, json};

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
/// JSON-RPC error code for unknown RPC methods (`-32601`).
pub const METHOD_NOT_FOUND_ERROR: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const INTERNAL_ERROR: i64 = -32603;

/// Result of handling one stateless JSON-RPC 2.0 message.
#[derive(Debug)]
pub enum JsonRpcOutcome<T = Value> {
    /// A JSON-RPC response (success, tool-level `isError: true`, or in-protocol
    /// error such as unknown tool / bad tool arguments / internal error).
    /// HTTP transports return `200 OK`.
    Response(T),
    /// A JSON-RPC framing, envelope, header, version, `_meta`, or unknown-method
    /// error. HTTP transports map `-32601` to `404 Not Found` and other framing
    /// errors to `400 Bad Request`.
    ProtocolError(Value),
    /// A JSON-RPC notification or client response accepted with no body.
    /// HTTP transports return `202 Accepted`.
    Accepted,
}

pub(crate) enum ParsedEnvelope<'a> {
    /// A client JSON-RPC response (`id` + `result`/`error`).
    ClientResponse,
    /// A JSON-RPC notification (no `id`, string `method`).
    Notification { method: String },
    /// A JSON-RPC request with a valid string or integer `id`.
    Request {
        id: Value,
        method: Cow<'a, str>,
        params: Option<Params<'a>>,
    },
}

pub(crate) struct Params<'a> {
    pub meta: Option<&'a str>,
    pub protocol_version: Option<String>,
    // Keep explicit null distinct from a missing name for tool error messages.
    pub name: Option<&'a str>,
    pub arguments: Option<JsonVariables<'a>>,
}

impl<'a> Params<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let [meta, version, name, arguments] =
            JsonVariables::select(text, ["_meta", "protocolVersion", "name", "arguments"])?;
        Some(Self {
            meta,
            protocol_version: version.and_then(|raw| serde_json::from_str(raw).ok()),
            name,
            // Missing arguments default to an empty object. Invalid shapes
            // stay absent so routing errors still take precedence.
            arguments: match arguments {
                None => Some(JsonVariables::default()),
                Some(raw) => JsonVariables::parse(raw).ok(),
            },
        })
    }
}

fn is_valid_request_id(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Number(number) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}

pub(crate) fn borrowed_string(raw: &str) -> serde_json::Result<Cow<'_, str>> {
    #[derive(serde::Deserialize)]
    struct Name<'a>(#[serde(borrow)] Cow<'a, str>);

    serde_json::from_str::<Name>(raw).map(|name| name.0)
}

fn parse_id(raw: &str) -> Option<Value> {
    // Reject containers before serde_json can interpret private marker keys.
    if raw.starts_with(['{', '[']) {
        return None;
    }
    let id = serde_json::from_str(raw).ok()?;
    is_valid_request_id(&id).then_some(id)
}

/// Extract a valid MCP JSON-RPC request ID (string or integer) from a raw body.
///
/// Returns `None` for notifications (missing `id`), malformed JSON, or invalid
/// ID types (such as `null`, booleans, floats, arrays, or objects). Useful for
/// preserving request correlation on transport-level timeouts.
#[must_use]
pub fn request_id(body: &[u8]) -> Option<Value> {
    validate_json(body).ok()?;
    let [id] = JsonVariables::select(std::str::from_utf8(body).ok()?, ["id"])?;
    parse_id(id?)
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

pub(crate) fn ok_response(id: &Value, result: Value) -> JsonRpcOutcome {
    JsonRpcOutcome::Response(Value::Object(serde_json::Map::from_iter([
        ("jsonrpc".into(), Value::from("2.0")),
        ("id".into(), id.clone()),
        ("result".into(), result),
    ])))
}

pub(crate) fn parse_envelope(body: &[u8]) -> Result<ParsedEnvelope<'_>, JsonRpcOutcome> {
    validate_json(body).map_err(|error| {
        protocol_error(&Value::Null, PARSE_ERROR, format!("Parse error: {error}"))
    })?;
    // Validate all occurrences before applying last-key-wins to routing
    // and argument fields, including ignored and overwritten values.
    let Some([version, id, method, params, result, error]) =
        std::str::from_utf8(body).ok().and_then(|text| {
            JsonVariables::select(
                text,
                ["jsonrpc", "id", "method", "params", "result", "error"],
            )
        })
    else {
        return Err(protocol_error(
            &Value::Null,
            INVALID_REQUEST,
            "Invalid Request: expected a single JSON-RPC 2.0 object",
        ));
    };

    if version.and_then(|raw| borrowed_string(raw).ok()).as_deref() != Some("2.0") {
        let error_id = id.and_then(parse_id).unwrap_or(Value::Null);
        return Err(protocol_error(
            &error_id,
            INVALID_REQUEST,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }

    // Client JSON-RPC responses (`id` + `result` or `error`, with no `method`)
    // are acknowledged with HTTP 202 Accepted. Error responses may carry `null`.
    if method.is_none() && (result.is_some() || error.is_some()) {
        let valid_response_id =
            id.and_then(parse_id).is_some() || (id == Some("null") && error.is_some());
        if valid_response_id {
            return Ok(ParsedEnvelope::ClientResponse);
        }
    }

    // Notifications omit `id`, carry a string `method`, and never receive a
    // JSON-RPC result body (though HTTP routing headers are still checked).
    if id.is_none() {
        if let Some(method) = method.and_then(|raw| serde_json::from_str(raw).ok()) {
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
    let Some(id) = id.and_then(parse_id) else {
        return Err(protocol_error(
            &Value::Null,
            INVALID_REQUEST,
            "Invalid Request: id must be a string or integer",
        ));
    };

    let Some(method) = method.and_then(|raw| borrowed_string(raw).ok()) else {
        return Err(protocol_error(
            &id,
            INVALID_REQUEST,
            "Invalid Request: method must be a string",
        ));
    };
    let params = params.and_then(Params::parse);

    Ok(ParsedEnvelope::Request { id, method, params })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_must_be_objects_when_present() {
        for (fields, valid) in [
            ("", true),
            (r#""arguments":{},"#, true),
            (r#""arguments":null,"#, false),
            (r#""arguments":{},"arguments":null,"#, false),
            (r#""arguments":null,"arguments":{"note":null},"#, true),
        ] {
            let body = format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{{fields}"name":null}}}}"#
            );
            let Ok(ParsedEnvelope::Request {
                params: Some(params),
                ..
            }) = parse_envelope(body.as_bytes())
            else {
                panic!("expected request for {fields}");
            };
            assert_eq!(params.name.unwrap(), "null");
            assert_eq!(params.arguments.is_some(), valid, "{fields}");
        }
    }

    #[test]
    fn marker_objects_are_invalid_request_ids_even_for_timeouts() {
        for marker in ["Number", "RawValue"] {
            let body = format!(
                r#"{{"jsonrpc":"2.0","id":{{"$serde_json::private::{marker}":"42"}},"method":"ping"}}"#
            );
            assert_eq!(request_id(body.as_bytes()), None);
            let Err(JsonRpcOutcome::ProtocolError(error)) = parse_envelope(body.as_bytes()) else {
                panic!("expected invalid request ID");
            };
            assert!(error["id"].is_null());
            assert_eq!(error["error"]["code"], INVALID_REQUEST);
        }
    }
}
