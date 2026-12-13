//! MCP `2026-07-28` protocol dispatch, `_meta` and SEP-2243 header validation,
//! and tool result/error formatting layered over JSON-RPC 2.0.

use std::{
    borrow::Cow,
    io::{self, Write},
};

use gqlift::{
    BorrowedResolverContext,
    contract::ExecutionError,
    execution::ExecutionBudget,
    input::parse_json,
    wiring::output::{self, Aborted, Buffer},
};
use serde_json::{Value, json};

use crate::{
    CallError, McpServer, ToolOutput,
    jsonrpc::{
        INTERNAL_ERROR, INVALID_PARAMS, JsonRpcOutcome, METHOD_NOT_FOUND_ERROR, Params,
        ParsedEnvelope, ok_response, parse_envelope, protocol_error, response_error,
    },
};

/// The MCP protocol version implemented by this crate (`2026-07-28`).
pub const PROTOCOL_VERSION: &str = "2026-07-28";

/// MCP protocol versions advertised in `server/discover` and accepted by HTTP
/// protocol version validation.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[PROTOCOL_VERSION];

const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

/// JSON-RPC error code for SEP-2243 HTTP routing header mismatches or missing
/// required routing headers.
pub const HEADER_MISMATCH_ERROR: i64 = -32020;

/// JSON-RPC error code for unsupported MCP protocol versions.
pub const UNSUPPORTED_PROTOCOL_VERSION_ERROR: i64 = -32022;

/// Optional transport-level MCP headers validated against the JSON-RPC body
/// per SEP-2243 and `2026-07-28` metadata rules.
///
/// Set `require_routing_headers` to `true` for HTTP transports so `Mcp-Method`
/// (on every request and notification) and `Mcp-Name` (on `tools/call`) are
/// required and checked against the JSON-RPC payload.
#[derive(Clone, Debug, Default)]
pub struct RequestMetadata<'a> {
    /// Require SEP-2243 HTTP routing headers (`Mcp-Method`, and `Mcp-Name` for `tools/call`).
    pub require_routing_headers: bool,
    /// `MCP-Protocol-Version` header value, if supplied.
    pub protocol_version: Option<&'a str>,
    /// `Mcp-Method` header value, if supplied.
    pub method: Option<&'a str>,
    /// `Mcp-Name` header value, if supplied (may use `=?base64?...?=` encoding).
    pub name: Option<&'a str>,
}

/// Construct a standard `-32022` unsupported-protocol-version JSON-RPC error
/// payload with `data: { requested, supported }`.
#[must_use]
pub fn unsupported_version_error_body(id: &Value, requested: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": UNSUPPORTED_PROTOCOL_VERSION_ERROR,
            "message": format!("Unsupported protocol version: {requested}"),
            "data": {
                "requested": requested,
                "supported": SUPPORTED_PROTOCOL_VERSIONS,
            }
        }
    })
}

// Inline RFC 4648 base64 decoder for SEP-2243 `=?base64?...?=` sentinels to
// avoid pulling an extra dependency into `gqlift-mcp`. Unclosed sentinels are
// rejected strictly as invalid header encodings.
fn decode_header_value(raw: &str) -> Result<Cow<'_, str>, ()> {
    let Some(rest) = raw.strip_prefix("=?base64?") else {
        return Ok(Cow::Borrowed(raw));
    };
    let Some(encoded) = rest.strip_suffix("?=") else {
        return Err(());
    };
    let bytes = decode_base64(encoded.as_bytes())?;
    String::from_utf8(bytes).map(Cow::Owned).map_err(|_| ())
}

fn decode_base64(input: &[u8]) -> Result<Vec<u8>, ()> {
    let (chunks, remainder) = input.as_chunks::<4>();
    if !remainder.is_empty() {
        return Err(());
    }
    let mut out = Vec::with_capacity(chunks.len() * 3);
    for (chunk_idx, chunk) in chunks.iter().enumerate() {
        let is_last = chunk_idx + 1 == chunks.len();
        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return Err(());
            }
        } else {
            let c = b64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] == b'=' {
                if !is_last {
                    return Err(());
                }
            } else {
                let d = b64_val(chunk[3])?;
                out.push((c << 6) | d);
            }
        }
    }
    Ok(out)
}

fn b64_val(byte: u8) -> Result<u8, ()> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(()),
    }
}

fn server_info<A, C, L>(server: &McpServer<A, C, L>) -> Value {
    json!({
        "name": server.name(),
        "version": server.version(),
    })
}

fn capabilities() -> Value {
    json!({
        "tools": {}
    })
}

fn format_tool_success(output: ToolOutput) -> Result<Value, serde_json::Error> {
    let text = String::from_utf8(output.body).map_err(serde::de::Error::custom)?;
    let parsed = parse_json(text.as_bytes())?;
    // Move both large values directly into the response. json! would
    // serialize them again, copying the entire result tree.
    let content = Value::Object(serde_json::Map::from_iter([
        ("type".into(), Value::from("text")),
        ("text".into(), Value::String(text)),
    ]));
    Ok(Value::Object(serde_json::Map::from_iter([
        ("resultType".into(), Value::from("complete")),
        ("content".into(), Value::Array(vec![content])),
        ("structuredContent".into(), parsed),
    ])))
}

// Defer successful tool formatting until the caller chooses a tree or bytes.
// All other replies share the same protocol and error handling.
pub(crate) enum Dispatch {
    Tool { id: Value, output: ToolOutput },
    Ready(JsonRpcOutcome),
}

fn encoding_error(id: &Value) -> JsonRpcOutcome {
    response_error(
        id,
        INTERNAL_ERROR,
        "The tool response could not be encoded.",
    )
}

impl Dispatch {
    pub(crate) fn into_value(self, budget: Option<&ExecutionBudget>) -> JsonRpcOutcome {
        match self {
            Self::Ready(outcome) => outcome,
            Self::Tool { id, output } => match format_tool_success(output) {
                Ok(result) => tool_value(&id, result, budget),
                Err(_) => encoding_error(&id),
            },
        }
    }

    pub(crate) fn into_bytes(self, budget: Option<&ExecutionBudget>) -> JsonRpcOutcome<Vec<u8>> {
        let outcome = match self {
            Self::Ready(outcome) => outcome,
            Self::Tool { id, output } => {
                let limit = budget.map_or(usize::MAX, ExecutionBudget::max_response_bytes);
                match encode_tool_success(&id, output.body, limit) {
                    Ok(bytes) => {
                        if let Some(budget) = budget {
                            budget.record_response_bytes(bytes.len());
                        }
                        return JsonRpcOutcome::Response(bytes);
                    }
                    Err(error) => match (budget, error.io_error_kind()) {
                        (Some(budget), Some(io::ErrorKind::FileTooLarge)) => {
                            limit_error(&id, budget)
                        }
                        _ => encoding_error(&id),
                    },
                }
            }
        };
        match outcome {
            JsonRpcOutcome::Accepted => JsonRpcOutcome::Accepted,
            JsonRpcOutcome::ProtocolError(error) => JsonRpcOutcome::ProtocolError(error),
            JsonRpcOutcome::Response(value) => {
                JsonRpcOutcome::Response(value.to_string().into_bytes())
            }
        }
    }
}

// Apply the same cap when writing raw JSON to HTTP or counting the compact
// serialization of a normalized Value. Escaped text and IDs count in full.
struct Capped<W> {
    inner: W,
    remaining: usize,
}

impl<W: Write> Write for Capped<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let written = self.inner.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn limit_error(id: &Value, budget: &ExecutionBudget) -> JsonRpcOutcome {
    let source = ExecutionError::Fields {
        errors: vec![gqlift::FieldError {
            error: budget.response_limit_exceeded(),
            path: Vec::new(),
            locations: Vec::new(),
        }],
    };
    // A correlated limit diagnostic must still be deliverable at a zero cap.
    tool_error(id, None, |out| {
        write_execution_error(out, &source, (&[], None))
    })
}

fn tool_value(id: &Value, result: Value, budget: Option<&ExecutionBudget>) -> JsonRpcOutcome {
    let outcome = ok_response(id, result);
    if let (Some(budget), JsonRpcOutcome::Response(value)) = (budget, &outcome) {
        let limit = budget.max_response_bytes();
        let mut writer = Capped {
            inner: io::sink(),
            remaining: limit,
        };
        if let Err(error) = serde_json::to_writer(&mut writer, value) {
            return match error.io_error_kind() {
                Some(io::ErrorKind::FileTooLarge) => limit_error(id, budget),
                _ => encoding_error(id),
            };
        }
        budget.record_response_bytes(limit - writer.remaining);
    }
    outcome
}

fn encode_tool_success(id: &Value, body: Vec<u8>, limit: usize) -> serde_json::Result<Vec<u8>> {
    let text = String::from_utf8(body).map_err(serde::de::Error::custom)?;
    // Custom executors can return arbitrary bytes. Require exactly one valid
    // JSON value before splicing it into the envelope.
    gqlift_server::validate_json(text.as_bytes())?;
    // Reserve the raw value and closing braces up front so escaping cannot
    // consume their budget. Reject early if the two copies alone exceed it.
    let tail = text.len() + 2;
    let remaining = limit
        .checked_sub(tail)
        .filter(|&n| n >= text.len())
        .ok_or_else(|| serde_json::Error::io(io::ErrorKind::FileTooLarge.into()))?;
    let mut bytes = Capped {
        inner: Vec::with_capacity(limit.min(160usize.saturating_add(text.len().saturating_mul(2)))),
        remaining,
    };
    bytes
        .write_all(br#"{"jsonrpc":"2.0","id":"#)
        .map_err(serde_json::Error::io)?;
    serde_json::to_writer(&mut bytes, id)?;
    bytes
        .write_all(br#","result":{"resultType":"complete","content":[{"type":"text","text":"#)
        .map_err(serde_json::Error::io)?;
    serde_json::to_writer(&mut bytes, &text)?;
    bytes
        .write_all(br#"}],"structuredContent":"#)
        .map_err(serde_json::Error::io)?;
    let mut bytes = bytes.inner;
    bytes.reserve_exact(tail);
    bytes.extend_from_slice(text.as_bytes());
    bytes.extend_from_slice(b"}}");
    Ok(bytes)
}

// The inner JSON is embedded verbatim as text before JSON-RPC escaping.
// Its size is a lower bound on the final reply. Stop building it at the
// cap, then let tool_value count the exact escaped envelope including ID.
fn tool_error(
    id: &Value,
    budget: Option<&ExecutionBudget>,
    encode: impl FnOnce(&mut Buffer<'_>) -> Result<(), Aborted>,
) -> JsonRpcOutcome {
    let mut payload = Vec::new();
    let mut out = match budget {
        Some(budget) => Buffer::bounded(&mut payload, budget.max_response_bytes()),
        None => Buffer::unbounded(&mut payload),
    };
    if encode(&mut out).is_err() {
        return limit_error(
            id,
            budget.expect("only bounded diagnostic writes can abort"),
        );
    }
    let text = String::from_utf8(payload).expect("public error JSON is UTF-8");
    let mut result = json!({
        "resultType": "complete",
        "content": [{"type": "text"}],
        "isError": true,
    });
    result["content"][0]["text"] = Value::String(text);
    tool_value(id, result, budget)
}

fn write_not_found(out: &mut Buffer<'_>, message: &str) -> Result<(), Aborted> {
    out.extend_from_slice(
        br#"{"error":"not_found","errors":[{"extensions":{"code":"not_found"},"message":"#,
    )?;
    out.write_str(message)?;
    out.extend_from_slice(b"}]}")
}

fn write_execution_error(
    out: &mut Buffer<'_>,
    error: &ExecutionError,
    (variables, root): (
        &[gqlift::contract::Variable],
        Option<gqlift_openapi::ObjectInput>,
    ),
) -> Result<(), Aborted> {
    match error {
        ExecutionError::Input { source } => {
            out.extend_from_slice(br#"{"error":"invalid_input","errors":[{"extensions":{"code":"#)?;
            out.write_str(source.code())?;
            // Write the path before formatting a message that may repeat a
            // large, client-supplied argument name.
            let path = root.and_then(|root| root.argument_tail(source)).unwrap_or_else(|| source.path());
            if !path.is_empty() {
                out.extend_from_slice(br#","inputPath":"#)?;
                output::path_into(out, path)?;
            }
            out.extend_from_slice(br#"},"message":"#)?;
            let message = match root {
                Some(root) => root.argument_diagnostic(source).0,
                None => gqlift_openapi::argument_message(source, variables),
            };
            out.write_str(&message)?;
            out.extend_from_slice(b"}]}")
        }
        ExecutionError::Request { source } => {
            out.extend_from_slice(br#"{"error":"request_rejected","errors":["#)?;
            output::request_error_into(out, source)?;
            out.extend_from_slice(b"]}")
        }
        ExecutionError::Fields { errors } => {
            out.extend_from_slice(br#"{"error":"execution_failed","errors":"#)?;
            output::errors_into(out, errors)?;
            out.push(b'}')
        }
        _ => out.extend_from_slice(br#"{"error":"internal_error","errors":[{"message":"Tool execution failed.","extensions":{"code":"internal_error"}}]}"#),
    }
}

fn validate_routing_headers(
    id: &Value,
    method: &str,
    metadata: &RequestMetadata<'_>,
) -> Result<(), JsonRpcOutcome> {
    if metadata.require_routing_headers && metadata.protocol_version.is_none() {
        return Err(protocol_error(
            id,
            HEADER_MISMATCH_ERROR,
            "Missing required MCP-Protocol-Version header",
        ));
    }
    match metadata.method {
        Some(header_method) if header_method != method => Err(protocol_error(
            id,
            HEADER_MISMATCH_ERROR,
            "Mcp-Method header does not match JSON-RPC method",
        )),
        None if metadata.require_routing_headers => Err(protocol_error(
            id,
            HEADER_MISMATCH_ERROR,
            "Missing required Mcp-Method header",
        )),
        _ => Ok(()),
    }
}

fn validate_request_metadata<'a>(
    id: &Value,
    method: &str,
    params: Option<Params<'a>>,
    metadata: &RequestMetadata<'_>,
) -> Result<Params<'a>, JsonRpcOutcome> {
    validate_routing_headers(id, method, metadata)?;

    if method != "tools/call" && metadata.name.is_some() {
        return Err(protocol_error(
            id,
            HEADER_MISMATCH_ERROR,
            "Mcp-Name header is only valid for named calls",
        ));
    }

    // Require `_meta` with `protocolVersion` and `clientCapabilities` on every
    // MCP `2026-07-28` request (including `server/discover`).
    let Some(params) = params else {
        return Err(protocol_error(
            id,
            INVALID_PARAMS,
            "Invalid params: expected a JSON object with _meta",
        ));
    };
    let Some(meta) = &params.meta else {
        return Err(protocol_error(
            id,
            INVALID_PARAMS,
            "Invalid params: missing required _meta object",
        ));
    };
    let Some(meta_version) = meta.version.and_then(|raw| borrowed_string(raw.get()).ok()) else {
        return Err(protocol_error(
            id,
            INVALID_PARAMS,
            "Invalid params: _meta must include string io.modelcontextprotocol/protocolVersion",
        ));
    };
    if !meta.capabilities.is_some_and(|v| v.get().starts_with('{')) {
        return Err(protocol_error(
            id,
            INVALID_PARAMS,
            "Invalid params: _meta must include object io.modelcontextprotocol/clientCapabilities",
        ));
    }
    if let Some(header_version) = metadata.protocol_version
        && header_version != meta_version
    {
        return Err(protocol_error(
            id,
            HEADER_MISMATCH_ERROR,
            "MCP-Protocol-Version header does not match _meta protocolVersion",
        ));
    }
    if !SUPPORTED_PROTOCOL_VERSIONS.contains(&meta_version.as_ref()) {
        return Err(JsonRpcOutcome::ProtocolError(
            unsupported_version_error_body(id, &meta_version),
        ));
    }
    Ok(params)
}

fn borrowed_string(raw: &str) -> serde_json::Result<Cow<'_, str>> {
    #[derive(serde::Deserialize)]
    struct Name<'a>(#[serde(borrow)] Cow<'a, str>);

    serde_json::from_str::<Name>(raw).map(|name| name.0)
}

fn tool_name(raw: &str) -> serde_json::Result<Cow<'_, str>> {
    if raw.starts_with('"') {
        return borrowed_string(raw);
    }
    // Preserve the marker-safe type diagnostic for non-string names.
    serde_json::from_value::<String>(parse_json(raw.as_bytes())?).map(Cow::Owned)
}

async fn handle_call_tool<A, C, L>(
    server: &McpServer<A, C, L>,
    id: &Value,
    params: Params<'_>,
    metadata: &RequestMetadata<'_>,
    api: &A,
    context: BorrowedResolverContext<'_, C, L>,
) -> Result<ToolOutput, JsonRpcOutcome>
where
    C: Sync,
    L: Sync,
{
    let Some(raw_name) = params.name else {
        return Err(response_error(
            id,
            INVALID_PARAMS,
            "Invalid params: missing field `name`",
        ));
    };
    let name = match tool_name(raw_name.get()) {
        Ok(name) => name,
        Err(error) => {
            return Err(response_error(
                id,
                INVALID_PARAMS,
                format!("Invalid params: {error}"),
            ));
        }
    };
    match metadata.name {
        Some(raw_name) => match decode_header_value(raw_name) {
            Ok(decoded) if decoded == name => {}
            Ok(_) => {
                return Err(protocol_error(
                    id,
                    HEADER_MISMATCH_ERROR,
                    "Mcp-Name header does not match params.name",
                ));
            }
            Err(()) => {
                return Err(protocol_error(
                    id,
                    HEADER_MISMATCH_ERROR,
                    "Invalid base64 encoding in Mcp-Name header",
                ));
            }
        },
        None if metadata.require_routing_headers => {
            return Err(protocol_error(
                id,
                HEADER_MISMATCH_ERROR,
                "Missing required Mcp-Name header for tools/call",
            ));
        }
        None => {}
    }
    let Some(arguments) = params.arguments else {
        return Err(response_error(
            id,
            INVALID_PARAMS,
            "Invalid params: arguments must be a JSON object",
        ));
    };
    let budget = context.options.budget;
    match server.execute_tool(&name, &arguments, api, context).await {
        Ok((output, None)) => Ok(output),
        Ok((_, Some(message))) => Err(tool_error(id, budget, |out| write_not_found(out, message))),
        Err(CallError::UnknownTool { name }) => Err(response_error(
            id,
            INVALID_PARAMS,
            format!("Unknown tool: {name}"),
        )),
        Err(CallError::InvalidArguments) => Err(response_error(
            id,
            INVALID_PARAMS,
            "Invalid params: arguments must be a JSON object",
        )),
        Err(CallError::NotFound { message }) => {
            Err(tool_error(id, budget, |out| write_not_found(out, &message)))
        }
        Err(CallError::Execution { source }) => Err(tool_error(id, budget, |out| {
            write_execution_error(out, &source, server.inputs(&name))
        })),
    }
}

pub(crate) async fn dispatch<A, C, L>(
    server: &McpServer<A, C, L>,
    body: &[u8],
    metadata: &RequestMetadata<'_>,
    api: &A,
    context: BorrowedResolverContext<'_, C, L>,
) -> Dispatch
where
    C: Sync,
    L: Sync,
{
    let (id, method, params) = match parse_envelope(body) {
        Ok(ParsedEnvelope::ClientResponse) => return Dispatch::Ready(JsonRpcOutcome::Accepted),
        Ok(ParsedEnvelope::Notification { method }) => {
            if let Err(outcome) = validate_routing_headers(&Value::Null, &method, metadata) {
                return Dispatch::Ready(outcome);
            }
            if metadata.name.is_some() {
                return Dispatch::Ready(protocol_error(
                    &Value::Null,
                    HEADER_MISMATCH_ERROR,
                    "Mcp-Name header is not valid on notifications",
                ));
            }
            return Dispatch::Ready(JsonRpcOutcome::Accepted);
        }
        Ok(ParsedEnvelope::Request { id, method, params }) => (id, method, params),
        Err(outcome) => return Dispatch::Ready(outcome),
    };

    // Give pre-2026 clients opening with `initialize` (which never send
    // `MCP-Protocol-Version`) an explicit `-32022` version error so they can
    // detect `2026-07-28` support automatically.
    if method == "initialize" {
        let requested = params
            .as_ref()
            .and_then(|params| params.protocol_version.as_deref())
            .unwrap_or("pre-2026");
        return Dispatch::Ready(JsonRpcOutcome::ProtocolError(
            unsupported_version_error_body(&id, requested),
        ));
    }

    let params = match validate_request_metadata(&id, &method, params, metadata) {
        Ok(params) => params,
        Err(outcome) => return Dispatch::Ready(outcome),
    };

    Dispatch::Ready(match method.as_ref() {
        "server/discover" => {
            let mut result = json!({
                "resultType": "complete",
                "supportedVersions": SUPPORTED_PROTOCOL_VERSIONS,
                "capabilities": capabilities(),
                "_meta": {
                    META_SERVER_INFO: server_info(server),
                },
                "ttlMs": server.cache_ttl_ms(),
                "cacheScope": "public",
            });
            if let Some(instructions) = server.instructions() {
                result["instructions"] = Value::String(instructions.to_owned());
            }
            ok_response(&id, result)
        }
        "ping" => ok_response(&id, json!({ "resultType": "complete" })),
        "tools/list" => {
            let tools: Vec<&crate::ToolDefinition> = server.tools().collect();
            ok_response(
                &id,
                json!({
                    "resultType": "complete",
                    "tools": tools,
                    "ttlMs": server.cache_ttl_ms(),
                    "cacheScope": "public",
                }),
            )
        }
        "tools/call" => match handle_call_tool(server, &id, params, metadata, api, context).await {
            Ok(output) => return Dispatch::Tool { id, output },
            Err(outcome) => outcome,
        },
        other => protocol_error(
            &id,
            METHOD_NOT_FOUND_ERROR,
            format!("Method not found: {other}"),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_keeps_last_decoded_key_in_both_parsers() {
        let version = r#""io.modelcontextprotocol/protocolVersion":"2026-07-\u00328""#;
        let capabilities = r#""io.modelcontextprotocol/clientCapabilities":{}"#;
        let bad_version = r#""io.modelcontextprotocol/protocolVersi\u006fn":null"#;
        let bad_caps = r#""io.modelcontextprotocol/clientCapabilitie\u0073":[]"#;
        for (fields, valid) in [
            (
                format!("{bad_version},{version},{bad_caps},{capabilities}"),
                true,
            ),
            (format!("{version},{bad_version},{capabilities}"), false),
            (format!("{version},{capabilities},{bad_caps}"), false),
        ] {
            for shadow in ["", r#""id":false,"#] {
                let body = format!(
                    r#"{{"jsonrpc":"2.0",{shadow}"id":7,"method":"ping","params":{{"_meta":{{{fields}}}}}}}"#
                );
                let ParsedEnvelope::Request { id, method, params } =
                    parse_envelope(body.as_bytes()).unwrap()
                else {
                    panic!()
                };
                let result =
                    validate_request_metadata(&id, &method, params, &RequestMetadata::default());
                assert_eq!(result.is_ok(), valid, "{body}");
                if !valid {
                    let Err(JsonRpcOutcome::ProtocolError(response)) = result else {
                        panic!("expected invalid metadata for {body}");
                    };
                    assert_eq!(response["error"]["code"], INVALID_PARAMS, "{body}");
                    assert_eq!(response["id"], 7);
                }
            }
        }
    }

    fn tool_reply(body: &[u8]) -> Dispatch {
        Dispatch::Tool {
            id: json!("key\"\n\\🌱"),
            output: ToolOutput {
                body: body.to_vec(),
                cache_policy: gqlift::CachePolicy::Unspecified,
                typename: None,
                is_null: false,
            },
        }
    }

    #[test]
    fn encoded_success_matches_value_and_preserves_original_text() {
        for text in [
            "null",
            "true",
            "1.25e+123",
            "18446744073709551616",
            r#""a\"b\\c\n\u0000🌱""#,
            r#" [ {"$serde_json::private::Number":"42"},{"$serde_json::private::RawValue":"false"} ] "#,
            r#"{"x":0,"\u0078":1}"#,
        ] {
            let JsonRpcOutcome::Response(bytes) = tool_reply(text.as_bytes()).into_bytes(None)
            else {
                panic!()
            };
            let JsonRpcOutcome::Response(expected) = tool_reply(text.as_bytes()).into_value(None)
            else {
                panic!()
            };
            let actual = parse_json(&bytes).unwrap();
            assert_eq!(actual["result"]["content"][0]["text"], text);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn budgets_count_final_tool_replies_including_escaped_ids_and_text() {
        use gqlift::execution::ExecutionLimits;
        let raw = br#" { "x":"\n\u0000\\\"", "x":1 } "#;
        for direct in [true, false] {
            let encode = |budget| {
                let reply = tool_reply(raw);
                if direct {
                    let JsonRpcOutcome::Response(bytes) = reply.into_bytes(budget) else {
                        panic!()
                    };
                    bytes
                } else {
                    let JsonRpcOutcome::Response(value) = reply.into_value(budget) else {
                        panic!()
                    };
                    serde_json::to_vec(&value).unwrap()
                }
            };
            let baseline = encode(None);
            assert!(parse_json(&baseline).unwrap()["result"]["structuredContent"].is_object());
            let exact = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_response_bytes(baseline.len())
                    .build(),
            );
            let tight = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_response_bytes(baseline.len() - 1)
                    .build(),
            );
            assert_eq!(encode(Some(&exact)), baseline);
            assert_eq!(exact.stats().response_bytes, baseline.len());
            assert!(!exact.stats().stopped);
            let error = parse_json(&encode(Some(&tight))).unwrap();
            assert!(tight.stats().stopped);
            assert_eq!(tight.stats().response_bytes, 0);
            assert_eq!(error["id"], "key\"\n\\🌱");
            assert_eq!(error["result"]["isError"], true);
            assert!(error["result"].get("structuredContent").is_none());
        }
    }

    #[test]
    fn tool_field_errors_keep_locations_paths_and_public_extensions() {
        let field = gqlift::FieldError {
            error: gqlift::ResolverError::builder()
                .message("Unavailable")
                .code("offline")
                .extension("retry", true)
                .source(std::io::Error::other("private host"))
                .build(),
            locations: vec![gqlift::Location { line: 2, column: 7 }],
            path: vec![
                gqlift::PathSegment::Field("items"),
                gqlift::PathSegment::Index(1),
            ],
        };
        let JsonRpcOutcome::Response(reply) = tool_error(&Value::Null, None, |out| {
            write_execution_error(
                out,
                &ExecutionError::Fields {
                    errors: vec![field.clone(), field],
                },
                (&[], None),
            )
        }) else {
            panic!()
        };
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let entry = json!({"message":"Unavailable","extensions":{"code":"offline","retry":true},
            "locations":[{"line":2,"column":7}],"path":["items",1]});
        assert_eq!(
            parse_json(text.as_bytes()).unwrap(),
            json!({"error":"execution_failed","errors":[entry,entry]})
        );
    }

    #[test]
    fn invalid_output_returns_correlated_internal_error() {
        let deep = format!("{}0{}", "[".repeat(128), "]".repeat(128));
        for body in [
            b"".as_slice(),
            b"\xff",
            br#""\ud800""#,
            br#"null,"extra":true"#,
            deep.as_bytes(),
        ] {
            let JsonRpcOutcome::Response(bytes) = tool_reply(body).into_bytes(None) else {
                panic!()
            };
            let response = parse_json(&bytes).unwrap();
            assert_eq!(response["error"]["code"], INTERNAL_ERROR);
            assert_eq!(
                response["error"]["message"],
                "The tool response could not be encoded."
            );
            let JsonRpcOutcome::Response(value) = tool_reply(body).into_value(None) else {
                panic!()
            };
            assert_eq!(value, response);
            assert_eq!(response["id"], "key\"\n\\🌱");
            assert!(response.get("result").is_none());
        }
    }

    #[test]
    fn structured_tool_results_preserve_marker_objects() {
        let text =
            r#"[{"$serde_json::private::Number":"42"},{"$serde_json::private::RawValue":"false"}]"#;
        let output = ToolOutput {
            body: text.as_bytes().to_vec(),
            cache_policy: gqlift::CachePolicy::Unspecified,
            typename: None,
            is_null: false,
        };
        let result = format_tool_success(output).unwrap();
        let response = ok_response(&json!(1), result);
        let JsonRpcOutcome::Response(body) = response else {
            panic!("expected response")
        };
        assert_eq!(body["result"]["content"][0]["text"], text);
        assert_eq!(body["result"]["structuredContent"].to_string(), text);
    }
}
