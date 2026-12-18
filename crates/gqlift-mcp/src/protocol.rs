//! MCP `2026-07-28` protocol dispatch, `_meta` and SEP-2243 header validation,
//! and tool result/error formatting layered over JSON-RPC 2.0.

mod discovery;
mod metadata;
mod reply;

use gqlift::BorrowedResolverContext;
use serde_json::{Value, json};

use self::{
    metadata::{
        decode_header_value, tool_name, validate_request_metadata, validate_routing_headers,
    },
    reply::{Dispatch, tool_error, write_execution_error, write_not_found},
};
use crate::{
    CallError, McpServer, ToolOutput,
    jsonrpc::{
        INVALID_PARAMS, JsonRpcOutcome, METHOD_NOT_FOUND_ERROR, Params, ParsedEnvelope,
        ok_response, parse_envelope, protocol_error, response_error,
    },
};

/// The MCP protocol version implemented by this crate (`2026-07-28`).
pub const PROTOCOL_VERSION: &str = "2026-07-28";

/// MCP protocol versions advertised in `server/discover` and accepted by HTTP
/// protocol version validation.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[PROTOCOL_VERSION];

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
/// required and checked against the JSON-RPC payload. Client responses carry
/// only the protocol version and have no method or name to mirror.
#[derive(Clone, Debug, bon::Builder)]
#[non_exhaustive]
pub struct RequestMetadata<'a> {
    /// Require SEP-2243 HTTP routing headers (`Mcp-Method`, and `Mcp-Name` for `tools/call`).
    #[builder(default)]
    pub require_routing_headers: bool,
    /// `MCP-Protocol-Version` header value, if supplied.
    pub protocol_version: Option<&'a str>,
    /// `Mcp-Method` header value, if supplied.
    pub method: Option<&'a str>,
    /// `Mcp-Name` header value, if supplied (may use `=?base64?...?=` encoding).
    pub name: Option<&'a str>,
}

impl Default for RequestMetadata<'_> {
    fn default() -> Self {
        Self::builder().build()
    }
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
    let name = match tool_name(raw_name) {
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
    let envelope = match parse_envelope(body) {
        Ok(envelope) => envelope,
        Err(outcome) => return Dispatch::Ready(outcome),
    };

    // Give pre-2026 clients opening with `initialize` (which never send
    // `MCP-Protocol-Version`) an explicit `-32022` version error so they can
    // detect `2026-07-28` support automatically.
    if let ParsedEnvelope::Request { id, method, params } = &envelope
        && method == "initialize"
    {
        let requested = params
            .as_ref()
            .and_then(|params| params.protocol_version.as_deref())
            .unwrap_or("pre-2026");
        return Dispatch::Ready(JsonRpcOutcome::ProtocolError(
            unsupported_version_error_body(id, requested),
        ));
    }

    if let Err(outcome) = validate_routing_headers(&envelope, metadata) {
        return Dispatch::Ready(outcome);
    }
    let ParsedEnvelope::Request { id, method, params } = envelope else {
        return Dispatch::Ready(JsonRpcOutcome::Accepted);
    };
    let params = match validate_request_metadata(&id, params, metadata) {
        Ok(params) => params,
        Err(outcome) => return Dispatch::Ready(outcome),
    };

    Dispatch::Ready(match method.as_ref() {
        "server/discover" => ok_response(&id, discovery::discover(server)),
        "ping" => ok_response(&id, json!({ "resultType": "complete" })),
        "tools/list" => ok_response(&id, discovery::list_tools(server, context.request)),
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
    fn request_metadata_builder_accepts_optional_borrowed_headers() {
        let defaults = RequestMetadata::default();
        assert!(!defaults.require_routing_headers);
        assert!(defaults.protocol_version.is_none());
        assert!(defaults.method.is_none());
        assert!(defaults.name.is_none());

        let name = String::from("Inspect");
        let headers = RequestMetadata::builder()
            .require_routing_headers(true)
            .protocol_version(PROTOCOL_VERSION)
            .method("tools/call")
            .maybe_name(Some(name.as_str()))
            .build();
        assert!(headers.require_routing_headers);
        assert_eq!(headers.name, Some(name.as_str()));
    }

    #[test]
    fn metadata_keeps_last_decoded_key_with_or_without_duplicate_ids() {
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
                let ParsedEnvelope::Request { id, params, .. } =
                    parse_envelope(body.as_bytes()).unwrap()
                else {
                    panic!()
                };
                let result = validate_request_metadata(&id, params, &RequestMetadata::default());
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
}
