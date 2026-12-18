use std::borrow::Cow;

use gqlift::input::parse_json;
use gqlift_server::JsonVariables;
use serde_json::Value;

use super::{
    HEADER_MISMATCH_ERROR, RequestMetadata, SUPPORTED_PROTOCOL_VERSIONS,
    unsupported_version_error_body,
};
use crate::jsonrpc::{
    INVALID_PARAMS, JsonRpcOutcome, Params, ParsedEnvelope, borrowed_string, protocol_error,
};

// Inline RFC 4648 base64 decoder for SEP-2243 `=?base64?...?=` sentinels to
// avoid pulling an extra dependency into `gqlift-mcp`. Unclosed sentinels are
// rejected strictly as invalid header encodings.
pub(super) fn decode_header_value(raw: &str) -> Result<Cow<'_, str>, ()> {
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
            if !is_last || chunk[3] != b'=' || (b & 0x0f) != 0 {
                return Err(());
            }
        } else {
            let c = b64_val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] == b'=' {
                if !is_last || (c & 0x03) != 0 {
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

pub(super) fn validate_routing_headers(
    envelope: &ParsedEnvelope<'_>,
    metadata: &RequestMetadata<'_>,
) -> Result<(), JsonRpcOutcome> {
    let (id, method, named_call) = match envelope {
        ParsedEnvelope::Request { id, method, .. } => {
            (id, Some(method.as_ref()), method == "tools/call")
        }
        ParsedEnvelope::Notification { method } => (&Value::Null, Some(method.as_str()), false),
        ParsedEnvelope::ClientResponse => (&Value::Null, None, false),
    };
    match metadata.protocol_version {
        None if metadata.require_routing_headers => {
            return Err(protocol_error(
                id,
                HEADER_MISMATCH_ERROR,
                "Missing required MCP-Protocol-Version header",
            ));
        }
        Some(version) if !SUPPORTED_PROTOCOL_VERSIONS.contains(&version) => {
            return Err(JsonRpcOutcome::ProtocolError(
                unsupported_version_error_body(id, version),
            ));
        }
        _ => {}
    }
    let mismatch = match metadata.method {
        Some(header) if Some(header) != method => {
            Some("Mcp-Method header does not match JSON-RPC method")
        }
        None if metadata.require_routing_headers && method.is_some() => {
            Some("Missing required Mcp-Method header")
        }
        _ if metadata.name.is_some() && !named_call => {
            Some("Mcp-Name header is only valid for named calls")
        }
        _ => None,
    };
    if let Some(message) = mismatch {
        return Err(protocol_error(id, HEADER_MISMATCH_ERROR, message));
    }
    Ok(())
}

pub(super) fn validate_request_metadata<'a>(
    id: &Value,
    params: Option<Params<'a>>,
    metadata: &RequestMetadata<'_>,
) -> Result<Params<'a>, JsonRpcOutcome> {
    // Require `_meta` with `protocolVersion` and `clientCapabilities` on every
    // MCP `2026-07-28` request (including `server/discover`).
    let Some(params) = params else {
        return Err(protocol_error(
            id,
            INVALID_PARAMS,
            "Invalid params: expected a JSON object with _meta",
        ));
    };
    let Some([version, capabilities]) = params.meta.and_then(|raw| {
        JsonVariables::select(
            raw,
            [
                "io.modelcontextprotocol/protocolVersion",
                "io.modelcontextprotocol/clientCapabilities",
            ],
        )
    }) else {
        return Err(protocol_error(
            id,
            INVALID_PARAMS,
            "Invalid params: missing required _meta object",
        ));
    };
    let Some(meta_version) = version.and_then(|raw| borrowed_string(raw).ok()) else {
        return Err(protocol_error(
            id,
            INVALID_PARAMS,
            "Invalid params: _meta must include string io.modelcontextprotocol/protocolVersion",
        ));
    };
    if !capabilities.is_some_and(|v| v.starts_with('{')) {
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

pub(super) fn tool_name(raw: &str) -> serde_json::Result<Cow<'_, str>> {
    if raw.starts_with('"') {
        return borrowed_string(raw);
    }
    // Preserve the marker-safe type diagnostic for non-string names.
    serde_json::from_value::<String>(parse_json(raw.as_bytes())?).map(Cow::Owned)
}
