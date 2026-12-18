# MCP `2026-07-28` transport and tool reference

Look up the protocol, schemas, headers, and errors used by `gqlift-mcp` and
`gqlift-axum/mcp`. These adapters expose compiled operations as stateless tools.

For a step-by-step setup guide, see
[Expose compiled operations as MCP tools](../how-to/expose-mcp-tools.md).

## Protocol scope

`gqlift-mcp` implements the stateless MCP **`2026-07-28`** revision:

| Capability | Status |
| --- | --- |
| Stateless JSON-RPC 2.0 `POST` (`server/discover`, `tools/list`, `tools/call`, `ping`) | Supported |
| Non-object `outputSchema` and `structuredContent` (SEP-2106) | Supported |
| SEP-2243 `Mcp-Method` and `Mcp-Name` (including `=?base64?...?=`) validation | Supported |
| List and discovery caching hints (`ttlMs`, `cacheScope`) (SEP-2549) | Supported |
| Legacy `initialize` handshake and `Mcp-Session-Id` sessions (`2025-xx`) | Not supported (returns `-32022`) |
| `stdio` transport, SSE progress/logs, cancellation, tasks, pagination | Not supported |
| `Mcp-Param-*` (`x-mcp-header` annotations) | Ignored until schema annotations are added |
| GraphQL subscriptions (`contract::Subscribe`) | `ToolBuilder::build` rejects subscriptions. Registration requires `Execute`. |

## Request resources

`McpServer::register` borrows the API, request data, and loaders at execution
time. These resources can borrow application data and only need to be `Sync`
for sharing across the call. The operation defines which loaders it can serve.
`register_with_context` also requires `Send` on the request data and loaders
because the execution future owns the resources returned by the factory.
Storing a server in Axum application state can impose additional lifetime bounds.

## Tool mapping and annotations

Use `Tool::<operation::Op>::new()` for operation defaults or configure a tool
with `Tool::<operation::Op>::builder()`. Call `.build()?` to validate the name,
input root, projection and null handling together.

Start a registry with `McpServer::builder(name, version)`. Repeat `.tool(tool)?`
or `.tool_with_context(tool, factory)?` (with `operation-directives`) to register
operations. Each registration generates schemas and rejects duplicate names
immediately. Finish with `.build()`. You can also use `McpServer::new(name, version)`
and register tools on a mutable server with `.register(tool)?`.

| MCP field | Default source | Override |
| --- | --- | --- |
| `name` | `CONTRACT.name` | `.name(...)` |
| `title` | None | `.title(...)` |
| `description` | `CONTRACT.description` (from `operations.graphql`) | `.description(...)` |
| `inputSchema` | `OperationSchema.variables` (JSON Schema 2020-12, `additionalProperties: false`) | `.input_root("input")` |
| `outputSchema` | `OperationSchema.data` (or projected root field via `.project(...)`) | `.project(...)` |
| `annotations.readOnlyHint` | `true` for queries, `false` for mutations | `.read_only(...)` |
| `annotations.destructiveHint` | `false` for queries, omitted for mutations | `.destructive(...)` |
| `annotations.idempotentHint` | `true` for queries, omitted for mutations | `.idempotent(...)` |
| `annotations.openWorldHint` | Omitted | `.open_world(...)` |

Each input property uses the operation variable's description. If the variable
has no description and directly supplies exactly one field argument, it
inherits that argument's schema description.

In `tools/call`, omitting `params.arguments` supplies `{}`. If present, it must
be an object. An explicit `"arguments": null` returns JSON-RPC error `-32602`.
Fields inside the object can be null when the operation allows it.

For an operation with a single input-object variable, `.input_root("input")`
binds the whole arguments object to `$input`. Clients pass `{"title":"Dune"}`
instead of `{"input":{"title":"Dune"}}`. Discovery, error messages and `inputPath`
use the flat shape. Empty arguments supply `{}`, so field defaults apply and the
variable itself is always present. Omit this option to allow omitting or passing
null for the whole variable.

A projected null is a successful result by default. `.on_null(message)`
requires a nullable root projection and removes null from the success schema.
A null result then returns `CallError::NotFound` to direct callers and
`isError: true` with the public message and no `structuredContent` over JSON-RPC.

All successful `server/discover`, `ping`, `tools/list`, and `tools/call`
results include `"resultType": "complete"`. `server/discover` and `tools/list`
default to public caching for one hour (`"cacheScope": "public"`, `"ttlMs": 3600000`).
Use `McpServerBuilder::cache_ttl` to change the lifetime. If different callers see
different registries or instructions, set
`.cache_scope(gqlift_mcp::CacheScope::Private)` on those servers to limit
client cache reuse to the caller. The scope is a hint to MCP clients. It does
not enforce tool permissions or change Axum’s `Cache-Control: no-store` header.

GraphQL introspection settings don't restrict MCP discovery or tool
listings. See [What can clients discover about your schema?](../explanation/schema-discovery.md).

The dispatcher validates the full JSON-RPC document and borrows tool arguments
from the request bytes. For direct calls, `McpServer::call_tool` accepts a
`VariableValues` provider, including `gqlift_server::JsonVariables` and
`serde_json::Value`. Both paths apply the same endpoint input rules.

## Tool visibility

By default, every registered tool is visible. Set
`McpServerBuilder::tool_visibility(|request, tool| ...)` to select tools using
the base request data and the registered `ToolDefinition`. The predicate is
synchronous. Load permissions when constructing the request context. The builder accepts
one predicate. Combine multiple conditions in that predicate.

- `tools/list` and `McpServer::tools_for(&request)` return visible definitions
  in name order. `McpServer::tools()` still returns the complete registry.
- `tools/call` and `McpServer::call_tool` recheck visibility before binding
  operation inputs or invoking a context factory. Hidden names behave like
  unknown names (`-32602` over JSON-RPC, `CallError::UnknownTool` in Rust).
- With a predicate, both discovery and listing advertise private caching
  regardless of builder order. The TTL stays unchanged. Server instructions
  remain shared across callers.

See [Limit tools by caller](../how-to/expose-mcp-tools.md#limit-tools-by-caller).

## Required headers and `_meta`

For HTTP requests handled through `gqlift-axum`'s `McpRequest`:

| Requirement | Applies to | On failure |
| --- | --- | --- |
| `POST` method | All requests | `405 Method Not Allowed` (`Allow: POST`) |
| `Content-Type: application/json` | All requests | `415 Unsupported Media Type` |
| `MCP-Protocol-Version: 2026-07-28` | All requests except pre-2026 `initialize` probes | Missing: `400` + `-32020`; unsupported: `400` + `-32022` |
| `Mcp-Method` matching JSON-RPC `method` | All requests and notifications | `400` + `-32020` |
| `Mcp-Name` matching `params.name` (supports `=?base64?...?=`) | `tools/call` only | `400` + `-32020` |
| `params._meta["io.modelcontextprotocol/protocolVersion"]` (string) | All requests | Missing/non-string: `400` + `-32602`; mismatch: `400` + `-32020`; unsupported: `400` + `-32022` |
| `params._meta["io.modelcontextprotocol/clientCapabilities"]` (object) | All requests | `400` + `-32602` |

`request.execute(...)` honors `RouteOptions::timeout` (returning `504 Gateway
Timeout` while preserving the validated JSON-RPC request `id`) and
`RouteOptions::limits` (creating a fresh `ExecutionBudget` per request). All
responses set `Cache-Control: no-store`.

## Tool errors

For a tool failure, parse `result.content[0].text` as JSON. Its `error` field
classifies the failure as `invalid_input`, `request_rejected`,
`execution_failed`, `not_found`, or `internal_error`. The `errors` array contains public
diagnostics in selection order. Input messages name the tool argument and
list allowed enum values. They retain the stable code and any nested input path. Field failures retain response paths and
available query locations. Private causes and encoder details stay out of
the reply.

```json
{"error":"invalid_input","errors":[{"message":"Argument \"keys[2]\": Invalid key","extensions":{"code":"invalid_key","inputPath":["keys",2]}}]}
```

## Tool result budgets

Pass `context.with_budget(&budget)` to `McpRequest::execute` or the direct
`McpServer` execution methods to track a call. An explicit budget overrides
`RouteOptions::limits`. The route timeout still applies.

`max_response_bytes` applies to the complete JSON-RPC `tools/call` result,
including the request ID, framing, `structuredContent`, and the separately
escaped text copy. It also covers tool execution errors. The HTTP encoder
counts the actual bytes sent. The value-returning methods count the compact
JSON serialization of the returned value. Direct `call_tool` execution only
produces the raw tool output, so its budget covers that output alone.

Overflow discards the result and returns HTTP 200 with the original ID,
`result.isError: true`, and an `execution_limit` error for `response_bytes`.
The replacement diagnostic can exceed a small limit so clients can still
identify the failed call. Discovery, tool listing, and protocol errors do
not execute a tool and fall outside this execution budget.

## HTTP status and JSON-RPC error mapping

`gqlift-mcp` separates transport-framing errors (`JsonRpcOutcome::ProtocolError`)
from in-protocol responses (`JsonRpcOutcome::Response`) so HTTP clients and
proxies deliver model-recoverable errors cleanly:

| Condition | HTTP status | JSON-RPC code / payload |
| --- | --- | --- |
| Successful tool call | `200 OK` | `result.content`, `result.structuredContent`, `resultType: "complete"` |
| Tool input, authorization, or resolver failure (`ExecutionError`) | `200 OK` | `result.isError: true` with sanitized public error JSON (private `source()` chains are never serialized) |
| Unknown tool name or invalid `tools/call` params | `200 OK` | `-32602` |
| Internal serialization error | `200 OK` | `-32603` |
| Notification or client JSON-RPC response | `202 Accepted` | Empty body |
| Parse error, invalid envelope, or invalid request `id` (including explicit `null`) | `400 Bad Request` | `-32700` or `-32600` |
| Missing or malformed `_meta` / `clientCapabilities` | `400 Bad Request` | `-32602` |
| Missing or mismatched `MCP-Protocol-Version`, `Mcp-Method`, or `Mcp-Name` | `400 Bad Request` | `-32020` (`HEADER_MISMATCH_ERROR`) |
| Unsupported protocol version or legacy `initialize` call | `400 Bad Request` | `-32022` (`UNSUPPORTED_PROTOCOL_VERSION_ERROR`) with `data: { requested, supported }` |
| Disallowed `Origin` or `Host` header | `403 Forbidden` | `-32600` |
| Unknown JSON-RPC method | `404 Not Found` | `-32601` (`METHOD_NOT_FOUND_ERROR`) |
| Body exceeds `DefaultBodyLimit` | `413 Payload Too Large` | `-32600` |
| `RouteOptions::timeout` expired | `504 Gateway Timeout` | `-32603` with preserved request `id` |

## Origin and host protection

Gqlift rejects duplicate `Origin` or `Host` headers under every policy.
It also rejects user information such as `user@localhost` in the request
authority or `Host` header, even with `AllowAny`.
When the request URI includes an authority, such as HTTP/2 `:authority`,
Gqlift checks it against the host policy. If the request also includes
`Host`, both must agree. For example, `example.com` and `example.com:443`
match on HTTPS.

Use `RouteOptions` to choose which origins and hosts to allow.

- **`RouteOptions::mcp_origins` (`McpOriginPolicy`):**
  - `McpOriginPolicy::DenyAll` (default): Rejects any request carrying an
    `Origin` header with `403 Forbidden`. Requests without `Origin` (such as
    CLI or server-to-server MCP clients) are permitted.
  - `McpOriginPolicy::AllowList(Vec<String>)`: Matches origins per RFC 6454
    (normalizing default `http` `:80` and `https` `:443`), supports `"null"`,
    and supports `:*` port wildcards (for example, `"http://localhost:*"`).
  - `McpOriginPolicy::AllowAny`: Permits any `Origin` header. Use only when an
    upstream middleware enforces origin checks.
- **`RouteOptions::mcp_hosts` (`McpHostPolicy`):**
  - `McpHostPolicy::AllowAny` (default): Permits any `Host` header so servers
    deployed behind reverse proxies or load balancers work without extra setup.
  - `McpHostPolicy::LoopbackOnly`: Permits only `localhost`, `127.0.0.1`, and
    `[::1]` (any port). Recommended for local development servers.
  - `McpHostPolicy::AllowList(Vec<String>)`: Permits only listed hostnames or
    `host:port` pairs.
