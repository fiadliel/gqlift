//! Transport-agnostic Model Context Protocol (MCP) tool registry and stateless
//! JSON-RPC 2.0 dispatcher for compiled `gqlift` operations.
//!
//! Exposes precompiled `gqlift` queries and mutations as typed MCP tools,
//! reusing the same `CONTRACT` descriptors, `OperationSchema` JSON Schemas,
//! strict `decode_endpoint` variable validation, resolvers, loaders, guards,
//! and execution budgets as GraphQL and `OpenAPI` endpoints.

mod arguments;
mod jsonrpc;
mod protocol;
mod registry;
mod tool;

pub use gqlift::contract::{ExecutionError, Projection, ProjectionError};
pub use jsonrpc::{JsonRpcOutcome, METHOD_NOT_FOUND_ERROR, request_id};
pub use protocol::{
    HEADER_MISMATCH_ERROR, PROTOCOL_VERSION, RequestMetadata, SUPPORTED_PROTOCOL_VERSIONS,
    UNSUPPORTED_PROTOCOL_VERSION_ERROR, unsupported_version_error_body,
};
pub use registry::{CallError, McpServer};
use snafu::Snafu;
pub use tool::{Tool, ToolAnnotations, ToolDefinition, ToolOutput};

/// Registration or schema-generation failure for an MCP tool.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum Error {
    /// Subscriptions cannot be registered as finite MCP tools.
    #[snafu(display("mcp_unsupported_kind: operation {operation:?} is a subscription"))]
    UnsupportedOperationKind {
        /// GraphQL operation name.
        operation: &'static str,
    },
    /// A flat tool must bind its sole input-object variable.
    #[snafu(display(
        "mcp_invalid_input_root: expected {variable:?} to be the only variable and have an input object type"
    ))]
    InvalidInputRoot {
        /// Requested variable name.
        variable: String,
    },
    /// Tool name must be non-empty.
    #[snafu(display("mcp_invalid_name: tool name must not be empty"))]
    EmptyName,
    /// Two tools were registered with the same name.
    #[snafu(display("mcp_duplicate_tool: tool {name:?} is already registered"))]
    DuplicateTool {
        /// Conflicting tool name.
        name: String,
    },
    /// Root projection validation failed.
    #[snafu(transparent)]
    Projection {
        /// Retained projection error.
        source: ProjectionError,
    },
    /// JSON Schema generation for the operation contract failed.
    #[snafu(transparent)]
    Schema {
        /// Retained OpenAPI/JSON Schema error.
        source: gqlift_openapi::Error,
    },
}
