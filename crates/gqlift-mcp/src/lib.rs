//! Expose compiled GraphQL queries and mutations as Model Context Protocol (MCP) tools.
//!
//! This server supports only stateless MCP [`2026-07-28`](PROTOCOL_VERSION). Clients discover the
//! server with `server/discover`. Older clients that send `initialize` receive
//! [`UNSUPPORTED_PROTOCOL_VERSION_ERROR`].
//!
//! In `build.rs`, enable `.operation_contracts(true)` on the `gqlift-build`
//! compiler or select operations with `.contract_operations(...)`. Register
//! each generated operation with [`McpServer::register`] at startup.
//!
//! - Use [`ToolBuilder::input_root`] to expose the fields of a single input object as tool arguments.
//! - Use [`ToolBuilder::project`] to return a single result field in `structuredContent`.
//! - Use [`McpServer::handle_jsonrpc`] to dispatch JSON-RPC messages without HTTP routing headers.

mod arguments;
mod jsonrpc;
mod protocol;
mod registry;
mod tool;

pub use gqlift::contract::{ExecutionError, Projection, ProjectionError};
pub use jsonrpc::{JsonRpcOutcome, METHOD_NOT_FOUND_ERROR, request_id};
pub use protocol::{
    HEADER_MISMATCH_ERROR, PROTOCOL_VERSION, RequestMetadata, RequestMetadataBuilder,
    SUPPORTED_PROTOCOL_VERSIONS, UNSUPPORTED_PROTOCOL_VERSION_ERROR,
    unsupported_version_error_body,
};
pub use registry::{CacheScope, CallError, McpServer, McpServerBuilder};
use snafu::Snafu;
pub use tool::{Tool, ToolAnnotations, ToolBuilder, ToolDefinition, ToolOutput};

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
