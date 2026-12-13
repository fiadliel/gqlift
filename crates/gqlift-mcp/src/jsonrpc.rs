//! JSON-RPC 2.0 envelope parsing, strict ID validation, and response builders
//! for MCP's single-object JSON-RPC profile.

use std::{borrow::Cow, fmt};

use gqlift_server::{JsonVariables, validate_json};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::{Value, json, value::RawValue};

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

// The common request shape can borrow arguments directly while walking the
// envelope. Keep the ID raw so object-shaped serde_json markers cannot become IDs.
#[derive(Deserialize)]
struct Request<'a> {
    #[serde(borrow)]
    jsonrpc: Cow<'a, str>,
    id: &'a RawValue,
    #[serde(borrow)]
    method: Cow<'a, str>,
    #[serde(borrow, deserialize_with = "object")]
    params: Params<'a>,
}

// Serde also accepts positional arrays for structs. Both levels of an MCP
// request must be objects, even when an array happens to match the field order.
fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    struct Object<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON object")
        }
        fn visit_map<M: MapAccess<'de>>(self, map: M) -> Result<T, M::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }
    de.deserialize_map(Object(std::marker::PhantomData))
}

// Keep only the two routing fields. Repeated keys overwrite their previous
// value, including when a later null or wrong type masks a valid value.
#[derive(Default)]
pub(crate) struct Metadata<'a> {
    pub version: Option<&'a RawValue>,
    pub capabilities: Option<&'a RawValue>,
}

impl<'de: 'a, 'a> Deserialize<'de> for Metadata<'a> {
    fn deserialize<D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier)]
        enum Key {
            #[serde(rename = "io.modelcontextprotocol/protocolVersion")]
            Version,
            #[serde(rename = "io.modelcontextprotocol/clientCapabilities")]
            Capabilities,
            #[serde(other)]
            Other,
        }

        struct MetadataVisitor;
        impl<'de> Visitor<'de> for MetadataVisitor {
            type Value = Metadata<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a metadata object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut meta = Metadata::default();
                while let Some((key, raw)) = map.next_entry::<Key, &RawValue>()? {
                    match key {
                        Key::Version => meta.version = Some(raw),
                        Key::Capabilities => meta.capabilities = Some(raw),
                        Key::Other => {}
                    }
                }
                Ok(meta)
            }
        }
        de.deserialize_map(MetadataVisitor)
    }
}

#[derive(Deserialize)]
pub(crate) struct Params<'a> {
    #[serde(borrow, rename = "_meta")]
    pub meta: Option<Metadata<'a>>,
    #[serde(rename = "protocolVersion")]
    pub protocol_version: Option<String>,
    // Keep explicit null distinct from a missing name for tool error messages.
    #[serde(default, borrow, deserialize_with = "present")]
    pub name: Option<&'a RawValue>,
    // Missing and null both mean empty arguments. Only the general parser
    // produces None, for an invalid shape reported after routing checks.
    #[serde(default = "empty_arguments", borrow, deserialize_with = "arguments")]
    pub arguments: Option<JsonVariables<'a>>,
}

fn present<'de, D: Deserializer<'de>>(de: D) -> Result<Option<&'de RawValue>, D::Error> {
    <&RawValue>::deserialize(de).map(Some)
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Serde requires the default function to return the field's Option type."
)]
fn empty_arguments<'a>() -> Option<JsonVariables<'a>> {
    Some(JsonVariables::default())
}

fn arguments<'de, D: Deserializer<'de>>(de: D) -> Result<Option<JsonVariables<'de>>, D::Error> {
    Ok(Some(
        Option::<JsonVariables>::deserialize(de)?.unwrap_or_default(),
    ))
}

impl<'a> From<JsonVariables<'a>> for Params<'a> {
    fn from(map: JsonVariables<'a>) -> Self {
        Self {
            meta: field(&map, "_meta"),
            protocol_version: field(&map, "protocolVersion"),
            name: map.raw("name"),
            arguments: match map.raw("arguments") {
                None => empty_arguments(),
                Some(raw) => serde_json::from_str::<Option<JsonVariables>>(raw.get())
                    .ok()
                    .map(Option::unwrap_or_default),
            },
        }
    }
}

fn is_valid_request_id(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Number(number) => number.is_i64() || number.is_u64(),
        _ => false,
    }
}

// Read protocol fields by type without materializing unrelated subtrees.
fn field<'a, T: serde::Deserialize<'a>>(map: &JsonVariables<'a>, name: &str) -> Option<T> {
    serde_json::from_str(map.raw(name)?.get()).ok()
}

fn id_field(map: &JsonVariables<'_>) -> Option<Value> {
    parse_id(map.raw("id")?)
}

fn parse_id(raw: &RawValue) -> Option<Value> {
    let raw = raw.get();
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
    id_field(&serde_json::from_slice(body).ok()?)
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
    // Validation covers trailing data, ignored values and overwritten keys.
    // Fall back to last-key-wins maps for duplicate fields, non-requests and
    // unexpected shapes so protocol errors retain their original precedence.
    if let Ok(request) = object::<_, Request>(&mut serde_json::Deserializer::from_slice(body))
        && request.jsonrpc == "2.0"
        && let Some(id) = parse_id(request.id)
    {
        return Ok(ParsedEnvelope::Request {
            id,
            method: request.method,
            params: Some(request.params),
        });
    }
    let Ok(map) = serde_json::from_slice::<JsonVariables>(body) else {
        return Err(protocol_error(
            &Value::Null,
            INVALID_REQUEST,
            "Invalid Request: expected a single JSON-RPC 2.0 object",
        ));
    };

    if field::<String>(&map, "jsonrpc").as_deref() != Some("2.0") {
        let error_id = id_field(&map).unwrap_or(Value::Null);
        return Err(protocol_error(
            &error_id,
            INVALID_REQUEST,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }

    // Client JSON-RPC responses (`id` + `result` or `error`, with no `method`)
    // are acknowledged with HTTP 202 Accepted. Error responses may carry `null`.
    if map.raw("method").is_none() && (map.raw("result").is_some() || map.raw("error").is_some()) {
        let valid_response_id = id_field(&map).is_some()
            || (map.raw("id").is_some_and(|id| id.get() == "null") && map.raw("error").is_some());
        if valid_response_id {
            return Ok(ParsedEnvelope::ClientResponse);
        }
    }

    // Notifications omit `id`, carry a string `method`, and never receive a
    // JSON-RPC result body (though HTTP routing headers are still checked).
    if map.raw("id").is_none() {
        if let Some(method) = field(&map, "method") {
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
    let Some(id) = id_field(&map) else {
        return Err(protocol_error(
            &Value::Null,
            INVALID_REQUEST,
            "Invalid Request: id must be a string or integer",
        ));
    };

    let Some(method) = field(&map, "method") else {
        return Err(protocol_error(
            &id,
            INVALID_REQUEST,
            "Invalid Request: method must be a string",
        ));
    };
    let params = field::<JsonVariables>(&map, "params").map(Params::from);

    Ok(ParsedEnvelope::Request { id, method, params })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_and_null_arguments_are_empty_even_with_duplicate_fields() {
        for fields in [
            "",
            r#""arguments":null,"#,
            r#""arguments":[],"arguments":null,"#,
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
            assert_eq!(params.name.unwrap().get(), "null");
            assert!(params.arguments.is_some());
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
