# Gqlift

Gqlift is a schema-first GraphQL server library for Rust (currently under
development, requiring Rust 1.100+). Write GraphQL SDL, generate typed Rust
resolver contracts at build time, and implement them on your API type—keeping
your domain models completely free of GraphQL traits.

## What it looks like

```rust,ignore
use std::borrow::Cow;
use schema::objects::person;

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loaders;
    type ModelPerson = Person; // ordinary application struct
}

impl schema::objects::Person for Api {
    schema::objects::person::fields!(id);

    async fn resolve_name<'a>(
        &'a self,
        cx: person::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.name))
    }
}
```

## Highlights

- **Schema-first, model-independent**: Domain types implement no GraphQL traits.
  Shared services live on `&self`, per-request state in `cx.request`, and
  batched reads in `cx.loaders`.
- **Precompiled & dynamic execution**: Operations can be registered at build
  time (zero runtime parser/compiler dependency) or prepared at runtime via the
  optional `interpreter` feature. Both paths share the same resolvers, coercion,
  loaders, completion, and encoding.
- **Built for Rust async & low overhead**: Direct JSON encoding to caller-owned
  buffers (`json-escape-simd`, `itoa`, `zmij`), `Cow<str>` borrowing through
  completion, reusable model storage, and `#![forbid(unsafe_code)]`.
- **Standalone DataLoader**: [`gqlift-loader`](crates/gqlift-loader/README.md)
  provides request-local batching, caching, and coalesced driving with
  application-defined errors—usable with Gqlift or `async-graphql`.
- **Subscriptions & HTTP**: Transport-independent subscription runner plus
  Axum JSON POST, GraphQL-over-SSE, and WebSocket support in
  [`gqlift-axum`](crates/gqlift-axum/README.md).
- **Fixed REST endpoints & OpenAPI 3.1/3.2**:
  [`gqlift-openapi`](crates/gqlift-openapi/README.md) exposes precompiled
  GraphQL operations as typed HTTP endpoints with path/query/body bindings,
  root-field projection, conditional GET/ETags, subscription-backed SSE streams,
  and OpenAPI descriptions.
- **Stateless MCP `2026-07-28` tools**:
  [`gqlift-mcp`](crates/gqlift-mcp/README.md) exposes precompiled queries and
  mutations as typed Model Context Protocol tools with generated JSON Schema
  2020-12 input/output schemas, SEP-2243 header validation, and Axum
  `McpRequest` support in [`gqlift-axum`](crates/gqlift-axum/README.md).
- **Production controls**: Field authorization guards, execution budgets
  (resolver-call and list-item limits), lookahead, custom scalar codecs
  (`jiff`, `uuid`, `regex`, `serde_json`), and optional OpenTelemetry/Fastrace
  tracing.

## Get started

Follow [Run your first GraphQL query](docs/tutorials/getting-started.md) to build
an application from an empty directory. Continue through the
[tutorial sequence](docs/README.md#tutorials) to add HTTP, compiled operations,
domain models, and batched reads one concept at a time.

To run existing code from a checkout, try the minimal CLI example from the
repository root (Rust 1.100+):

```sh
cargo run -p gqlift-example-getting-started -- '{"name":"Ada"}'
```

Expected output:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

For a complete server with mutations and multiple transports, see the
[People example](examples/people/README.md).

## Workspace crates

| Crate | Role |
| --- | --- |
| [`gqlift`](crates/gqlift/README.md) | Async execution, shape completion, errors, JSON encoding, and optional `interpreter` |
| [`gqlift-loader`](crates/gqlift-loader/README.md) | Standalone batching, request-local caching, and async operation driver |
| [`gqlift-build`](crates/gqlift-build/README.md) | Build-time SDL/operation validation and Rust wiring generation |
| [`gqlift-frontend`](crates/gqlift-frontend/README.md) | Shared GraphQL analysis for build generation and runtime preparation |
| [`gqlift-server`](crates/gqlift-server/README.md) | Operation resolution, plan caching, and shared HTTP/SSE/WebSocket policy |
| [`gqlift-axum`](crates/gqlift-axum/README.md) | Axum extractors, responses, SSE/WebSockets, fixed-endpoint routing, and stateless MCP |
| [`gqlift-openapi`](crates/gqlift-openapi/README.md) | Fixed-operation endpoint execution and OpenAPI 3.1/3.2 document generation |
| [`gqlift-mcp`](crates/gqlift-mcp/README.md) | Stateless MCP `2026-07-28` tool registry, schemas, and JSON-RPC 2.0 dispatch |
| [`gqlift-http-contract`](crates/gqlift-http-contract/README.md) | Shared HTTP method, response, header, and path-template validation |

## Documentation

- **Start here**: [Run your first GraphQL query](docs/tutorials/getting-started.md)
- **Full docs**: [Documentation index](docs/README.md) (tutorials, how-to guides,
  reference, and explanation)
- **Examples**: [Example guide](examples/README.md) (including
  [People](examples/people/README.md),
  [cursor connections](examples/cursor-connections/README.md), and
  [Diesel async](examples/diesel-async/README.md))
- **Benchmarks**: [Benchmark guide](bench/README.md)
- **Contributing**: [Development guide](docs/development/README.md) (engine
  architecture, build feedback, and testing)

## License

Dual-licensed under MIT OR Apache-2.0.
