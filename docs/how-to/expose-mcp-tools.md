# Expose compiled operations as MCP tools

Let MCP clients call your compiled queries and mutations over HTTP. The tools
reuse your existing resolvers and request resources. This adapter supports
stateless MCP `2026-07-28`.

## Prerequisites

- An existing Gqlift project with named operations in `operations.graphql`.
- `gqlift-mcp` and `gqlift-axum` with the `mcp` feature enabled in `Cargo.toml`:

```toml
[dependencies]
gqlift-mcp = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["mcp"] }
```

## 1. Enable operation contracts in `build.rs`

MCP tools reuse the same build-time `CONTRACT` metadata and `Execute` trait as
fixed REST endpoints. Enable `.operation_contracts(true)` (or select specific
operations with `.contract_operations(...)`) in `build.rs`:

```rust,no_run
use gqlift_build::Compiler;

fn main() {
    Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .operation_contracts(true)
        .build()
        .compile_or_exit();
}
```

## 2. Register compiled operations on `McpServer`

Create one `McpServer` at startup and register your operations as tools.
Descriptions come from the operation file; input and output schemas come from
the generated contract. These snippets use the
[People operations](../../examples/people/operations.graphql) and application-defined
`AppState` and context setup:

```rust,ignore
use std::{sync::Arc, time::Duration};
use gqlift_loader::Loader;
use gqlift_mcp::{McpServer, Tool};

type PeopleMcp = McpServer<Api, Request, Loader<Directory>>;

let list = Tool::<schema::operations::people_directory::Op>::builder()
    .name("list_people")
    .project("directory")
    .build()?;
let update = Tool::<schema::operations::update_person::Op>::builder()
    .name("update_person")
    .input_root("input")
    .project("updatePerson")
    .idempotent(true)
    .build()?;

let builder = PeopleMcp::builder("people-directory", "1.0.0")
    .instructions("Query and update the people directory.")
    .cache_ttl(Duration::from_secs(300))
    .tool(list)?
    .tool(update)?;
let mcp = Arc::new(builder.build());
```

Store the server in `AppState` as `mcp: Arc<PeopleMcp>`. The three type
parameters are your API type and its `Schema::Request` and `Schema::Loaders`
types. The example shortens the public cache lifetime for discovery and
tool listing from one hour to five minutes. Use `.cache_ttl(Duration::ZERO)`
while editing tool definitions. If the registry varies by caller, also set
`.cache_scope(gqlift_mcp::CacheScope::Private)`.

- Use `.project("field")` to unwrap an unconditional root field into
  `structuredContent` without a top-level wrapper object.
- `UpdatePerson` takes one variable, `$input: UpdatePersonInput!`.
  `.input_root("input")` exposes its fields directly in `tools/list` and
  `tools/call`, like REST's `body_root`. Only `id` is required. Omitted
  fields keep their current values and `"note": null` clears the note.
- For a nullable lookup, use `.project("author").on_null("Author not found.")`
  to return a tool error when the resolver finds no match. By default a null
  result succeeds.
- `ToolBuilder::build` rejects subscriptions. Registration also requires
  `Execute`, which generated subscriptions do not implement.

### Limit tools by caller

To give one tenant write access, replace the final line above with the following
code. This example uses the verified tenant from the application's request
data. New tools stay hidden until you add them to the match.

```rust,ignore
let builder = builder.tool_visibility(|request, tool| match tool.name.as_str() {
    "list_people" => true,
    "update_person" => request.tenant == "demo",
    _ => false,
});
let mcp = Arc::new(builder.build());
```

The same predicate filters `tools/list` and runs again on each call, even if
the client cached an earlier listing. Discovery and listings automatically
use private caching. Keep server instructions suitable for every caller.
For example, replace the instructions above with `"Browse the people directory."`
if some callers cannot update it.

## 3. Mount `McpRequest` in Axum

If your GraphQL route requires sign-in, [apply the same authentication
layer to `/mcp`](authenticate-requests.md#protect-graphql-rest-and-mcp-routes-together).
The host and origin checks don't identify the caller. Field guards run
during tool execution and can't restrict discovery or `tools/list`.

Here, `auth` is your application's authentication layer. In `app.context`,
read the verified identity from the request extensions and create fresh
loaders. Keep `McpRequest` last because it reads the body.

```rust,ignore
use axum::{Extension, Router, extract::State, routing::post};
use gqlift::ResolverContext;
use gqlift_axum::{McpHostPolicy, McpOriginPolicy, McpRequest, McpResponse, RouteOptions};

async fn mcp_handler(
    State(app): State<AppState>,
    request: McpRequest,
) -> McpResponse {
    let context = app.context(request.parts());
    request.execute(&app.mcp, &app.api, &context).await
}

let options = RouteOptions::builder()
    .mcp_origins(McpOriginPolicy::DenyAll)
    .mcp_hosts(McpHostPolicy::LoopbackOnly) // use AllowAny or AllowList in production
    .timeout(Duration::from_secs(10))
    .build();

let router = Router::new()
    .route("/mcp", post(mcp_handler))
    .layer(Extension(options))
    .layer(auth)
    .with_state(app);
```

`RouteOptions::mcp_origins` defaults to `McpOriginPolicy::DenyAll`, rejecting
unexpected `Origin` headers with `403 Forbidden` while allowing non-browser MCP
clients that omit `Origin`.

## 4. Verify discovery and tool calls

Start your application with its usual command. Once it's listening at
`127.0.0.1:3000`, send a discovery request from another terminal. Add your
usual credentials to both curl commands. For bearer tokens, include
`-H "Authorization: Bearer $TOKEN"`. Keep the protocol headers and
`_meta` block.

```sh
curl --silent --show-error http://127.0.0.1:3000/mcp \
  -H 'Accept: application/json, text/event-stream' \
  -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' \
  -H 'Mcp-Method: server/discover' \
  --data '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "server/discover",
    "params": {
      "_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
      }
    }
  }'
```

Expected response:

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "result": {
    "resultType": "complete",
    "supportedVersions": ["2026-07-28"],
    "capabilities": { "tools": {} },
    "_meta": {
      "io.modelcontextprotocol/serverInfo": {
        "name": "people-directory",
        "version": "1.0.0"
      }
    },
    "instructions": "Query and update the people directory.",
    "ttlMs": 300000,
    "cacheScope": "public"
  }
}
```

Then invoke a registered tool with `Mcp-Method: tools/call` and `Mcp-Name`:

```sh
curl --silent --show-error http://127.0.0.1:3000/mcp \
  -H 'Accept: application/json, text/event-stream' \
  -H 'Content-Type: application/json' \
  -H 'MCP-Protocol-Version: 2026-07-28' \
  -H 'Mcp-Method: tools/call' \
  -H 'Mcp-Name: list_people' \
  --data '{
    "jsonrpc": "2.0",
    "id": 2,
    "method": "tools/call",
    "params": {
      "name": "list_people",
      "arguments": { "first": 5 },
      "_meta": {
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
      }
    }
  }'
```

To update a name, set the `Mcp-Name` header and `params.name` to
`update_person`. Keep `_meta` and pass the fields directly in `params.arguments`.

```json
{ "id": "1", "name": "Ada Lovelace" }
```

## Related guides

- Look up required headers, error codes, `McpOriginPolicy`, `McpHostPolicy`,
  and protocol limitations in the
  [MCP `2026-07-28` transport and tool reference](../reference/mcp.md).
- Configure execution budgets and request timeouts in
  [Set query limits, execution budgets, and timeouts](protect-server.md).
- See how fixed operation contracts work across transports in
  [Fixed-operation contracts and OpenAPI](../reference/openapi.md).
