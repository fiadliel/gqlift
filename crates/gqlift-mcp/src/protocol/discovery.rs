use serde_json::{Value, json};

use super::SUPPORTED_PROTOCOL_VERSIONS;
use crate::{McpServer, ToolDefinition};

const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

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

pub(super) fn discover<A, C, L>(server: &McpServer<A, C, L>) -> Value {
    let mut result = json!({
        "resultType": "complete",
        "supportedVersions": SUPPORTED_PROTOCOL_VERSIONS,
        "capabilities": capabilities(),
        "_meta": {
            META_SERVER_INFO: server_info(server),
        },
        "ttlMs": server.cache_ttl_ms(),
        "cacheScope": server.cache_scope(),
    });
    if let Some(instructions) = server.instructions() {
        result["instructions"] = Value::String(instructions.to_owned());
    }
    result
}

pub(super) fn list_tools<A, C, L>(server: &McpServer<A, C, L>, request: &C) -> Value {
    let tools: Vec<&ToolDefinition> = server.tools_for(request).collect();
    json!({
        "resultType": "complete",
        "tools": tools,
        "ttlMs": server.cache_ttl_ms(),
        "cacheScope": server.cache_scope(),
    })
}
