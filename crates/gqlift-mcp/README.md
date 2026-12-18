# gqlift-mcp

Expose compiled queries and mutations as MCP tools. Arguments and result
schemas come from generated operation contracts; tools call your existing
resolvers with your request data and loaders.

**Client compatibility** — Only stateless MCP `2026-07-28` is supported.
Clients that use the legacy `initialize` handshake receive error `-32022`.

`server/discover` and `tools/list` advertise a public one-hour cache lifetime.
Use `.cache_ttl(std::time::Duration::ZERO)` during development so clients
can pick up changes immediately. When different callers see different tools
or instructions, use `.cache_scope(gqlift_mcp::CacheScope::Private)`.

Use [`tool_visibility`](https://github.com/fiadliel/gqlift/blob/main/docs/how-to/expose-mcp-tools.md#limit-tools-by-caller)
to filter listings and calls by request. This automatically selects private
caching. Use `tools_for(&request)` for caller-facing listings in custom transports.

This crate provides a registry, direct calls, and JSON-RPC dispatch. Add [gqlift-axum](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-axum/README.md)'s `mcp` feature
for HTTP routing.

## Before you begin

Use Rust 1.100 or later. Complete
[Compile an operation](https://github.com/fiadliel/gqlift/blob/main/docs/tutorials/compiled-operations.md), keeping that
lesson's greeting API and `Greet` operation. Add this dependency to the existing
`[dependencies]` table in `hello-api/Cargo.toml`:

```toml
gqlift-mcp = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

Replace `build.rs` to enable operation contracts, which supply the tool's input
and output schemas:

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("schema.graphql")
        .operations("operations.graphql")
        .operation_contracts(true)
        .build()
        .compile_or_exit();
}
```

## Register and call a tool

Create `examples/tool.rs`:

```rust
use gqlift::ResolverContext;
use gqlift_mcp::{McpServer, Tool};
use hello_api::{Api, schema::operations::greet};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let greet = Tool::<greet::Op>::builder()
        .name("greet")
        .project("greeting")
        .build()?;
    let mcp = McpServer::builder("greetings", "1.0.0").tool(greet)?.build();
    let context = ResolverContext::empty();
    let arguments = serde_json::json!({"name": "Ada"});
    let output =
        futures::executor::block_on(mcp.call_tool("greet", &arguments, &Api, &context))?;
    assert_eq!(
        serde_json::from_slice::<String>(&output.body)?,
        "Hello, Ada!"
    );
    println!("{}", std::str::from_utf8(&output.body)?);
    Ok(())
}
```

From `hello-api`, run `cargo run --example tool`. It prints:

```json
"Hello, Ada!"
```

`Tool<greet::Op>` derives its schema from the compiled `Greet` operation.
`.project("greeting")` selects the root field as the tool result; omit it to
return the selected data object. Register tools once at startup, share the
`McpServer`, and create request data and loaders for each call.

`ResolverContext::empty()` gives this direct call no execution budget. To set
one, pass `context.with_budget(&budget)` as the last argument to `call_tool`.

Queries are marked read-only by default. Mutation tools can declare descriptive
hints such as `.destructive(false)` or `.idempotent(true)`; your implementation
must provide the behavior those hints promise. Subscriptions are not finite
MCP tools and cannot be registered.

## Serve over HTTP

Follow [Expose MCP tools](https://github.com/fiadliel/gqlift/blob/main/docs/how-to/expose-mcp-tools.md) to mount
`McpRequest` on an Axum POST route and reuse your authentication middleware.
Configure allowed origins and hosts for that deployment. By default, the HTTP
adapter rejects requests carrying an `Origin` header; requests without one are
not rejected by that origin policy.

For a custom transport, use `handle_jsonrpc` or
`handle_jsonrpc_with_metadata` on `McpServer`. The latter accepts protocol and
routing metadata supplied by your transport adapter. Direct `call_tool` calls,
as above, need no JSON-RPC framing.

Axum uses `McpServer::encode_jsonrpc_with_metadata` to get an encoded
`JsonRpcOutcome::Response(Vec<u8>)`. Custom transports can use this method
when they send the response directly. Protocol errors still carry a JSON
value so the transport can inspect the code before choosing an HTTP status.

For successful calls, the encoder validates the tool's JSON and copies it
directly into `structuredContent`. It also escapes the same JSON as text in
`content[0].text`. This preserves member order, number spelling and any
duplicate object keys emitted by a custom executor. Emit unique keys for
consistent results across clients. The value-returning methods retain only
the last occurrence of each key in `structuredContent`.

See the [MCP transport and tool reference](https://github.com/fiadliel/gqlift/blob/main/docs/reference/mcp.md) for
supported methods, required metadata and headers, status mapping, and limits.
