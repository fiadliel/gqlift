# Gqlift documentation

Gqlift is a schema-first GraphQL server library for Rust (requiring Rust
1.100+). Define your API in GraphQL SDL, generate typed Rust resolver contracts
at build time, and implement them on your API type—keeping your domain models
free of GraphQL traits.

**New to Gqlift?** Start with
[Run your first GraphQL query](tutorials/getting-started.md).

## Tutorials

*Learning-oriented lessons that take you through working code step by step.*

Follow these lessons in order. Each lesson extends the same `hello-api` crate
and ends with a working result.

1. [Run your first GraphQL query](tutorials/getting-started.md): Define a schema,
   implement a resolver, and pass variables from a CLI.
2. [Serve your API over HTTP](tutorials/serve-graphql.md): Send the same query
   through an Axum endpoint.
3. [Compile an operation](tutorials/compiled-operations.md): Validate a query at
   build time and call its generated Rust entry point.
4. [Return domain models](tutorials/domain-models.md): Bind GraphQL objects to
   ordinary Rust structs and resolve fields from a parent model.
5. [Batch your backend reads](tutorials/batch-reads.md): Replace direct
   person lookups with one loader and observe the batch.
6. [Batch nested reads with a second loader](tutorials/nested-loaders.md): Combine
   loaders and reuse a team lookup across two people.

For complete applications to run and inspect, see the
[example catalog](../examples/README.md), including the
[People example](../examples/people/README.md).

## How-to guides

*Task-oriented recipes for solving specific problems in your application.*

### Schema and resolvers
- [Add a field to your API](how-to/add-field.md)
- [Expose model fields](how-to/expose-model-fields.md)
- [Return structured errors and borrow strings](how-to/handle-errors.md)
- [Register custom scalars](how-to/custom-scalars.md)
- [Expose a cursor-paginated connection](how-to/cursor-pagination.md)

### Data loading and writes
- [Batch backend reads with `gqlift-loader`](how-to/batch-reads.md)
- [Transact compound mutations](how-to/transact-mutations.md)
- [Use Diesel with async resolvers](how-to/diesel-async.md)

### Security and production
- [Authorize fields with guards and directives](how-to/authorize-fields.md)
- [Read operation directives and construct context](how-to/operation-directives.md)
- [Accept only registered operations](how-to/registered-operations.md)
- [Set query limits, execution budgets, and timeouts](how-to/protect-server.md)
- [Add OpenTelemetry or Fastrace tracing](how-to/add-telemetry.md)

### Transports
- [Serve GraphQL subscriptions over SSE](how-to/serve-subscriptions.md)
- [Serve GraphQL over WebSockets](how-to/serve-websockets.md)
- [Expose compiled operations as REST endpoints](how-to/expose-rest-endpoints.md)
- [Expose compiled operations as MCP tools](how-to/expose-mcp-tools.md)

## Reference

*Information-oriented lookup tables for APIs, options, defaults, and behavior.*

- [Build compiler and generated API](reference/compiler.md): `Compiler::builder()`
  options, Cargo feature flags, generated modules, `FieldInfo`, lookahead, and
  dev build profiles.
- [Loader API and lifecycle](reference/loader.md): Batch results, loaded handles,
  driver lifetime, loader sets, context mapping, and cache invalidation.
- [Operation resolution and HTTP policy](reference/server.md): Registered
  lookup, normalization, plan caching, borrowed inputs, and streaming execution.
- [HTTP, SSE, and WebSocket transport](reference/http.md): Configuration map,
  JSON envelopes, GET and HEAD requests, status codes, preparation limits,
  execution budgets, caching, SSE framing, and WebSocket connection policy.
- [Axum adapter API](reference/axum.md): Extractors, response composition,
  streaming resources, endpoint handlers, and error definitions.
- [Response customization](reference/responses.md): One map of field values,
  error payloads, cache and `Vary` contributions, endpoint statuses and headers,
  HTTP wrapping, and streaming boundaries.
- [Error types and codes](reference/errors.md): `ResolverError`, `FieldError`,
  `InputError`, `LoadError`, and built-in `extensions.code` values.
- [Fixed-operation contracts and OpenAPI](reference/openapi.md): `CONTRACT`,
  root projection, parameter bindings, conditional `GET`/ETags, SSE
  subscription streams, and Problem Details policies.
- [MCP `2026-07-28` transport and tool reference](reference/mcp.md):
  `McpServer`, `Tool`, required `_meta` and SEP-2243 headers, HTTP/JSON-RPC
  status mapping, and `Origin`/`Host` policies.

## Explanation

*Understanding-oriented guides covering architecture, concepts, and tradeoffs.*

- [Application state, models, and borrowing](explanation/state-and-borrowing.md)
- [Registered and runtime operations](explanation/operations-and-caching.md)
- [Cooperative batching, mutations, and cache freshness](explanation/batching-and-mutations.md)
- [Errors and null propagation](explanation/errors-and-nulls.md)
- [Serving GraphQL and REST from one schema](explanation/graphql-and-rest.md)

## Contribute

See the [development guide](development/README.md) for testing and workflows,
[engine architecture](development/architecture.md) for internals, and the
[documentation guide](development/documentation.md) for Diátaxis and style
conventions.
