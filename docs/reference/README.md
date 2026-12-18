# Reference

Look up API contracts, settings, and defaults. For instructions you can follow
in an application, use the [how-to guides](../how-to/README.md).

## Schema and execution

| Page | Look up |
| --- | --- |
| [GraphQL types in Rust](type-mappings.md) | Arguments, inputs, [resolver output conversions](type-mappings.md#convert-resolver-results), lists, enums, unions, and interfaces. |
| [Build compiler and generated API](compiler.md) | Builder options, Cargo features, generated types, field contexts, and lookahead. |
| [Schema metadata and introspection](schema-metadata.md) | Introspection settings, field guards, directive lookups, and operation coordinates. |
| [Loader API and lifecycle](loader.md) | Sources, loaded handles, operation driving, context mapping, and invalidation. |
| [Error types and codes](errors.md) | Error payloads, built-in codes, error behavior, and semantic nullability. |
| [Response customization](responses.md) | Field values, errors, cache policy, headers, and response wrapping. |

## Servers and transports

| Page | Look up |
| --- | --- |
| [Operation resolution](server.md) | Registered lookup, document matching, plan caching, and execution dispatch. |
| [HTTP, SSE, and WebSockets](http.md) | Request formats, status codes, limits, caching, and streaming policy. Start with the [configuration map](http.md#configuration-map) for defaults. |
| [Axum adapter](axum.md) | Extractors, response types, route registration, and handler integration. |
| [Fixed endpoints and OpenAPI](openapi.md) | Projection, parameter bindings, response declarations, schemas, and Problem Details. |
| [MCP tools and transport](mcp.md) | Supported protocol, tool schemas, required headers, and error mapping. |

The [crate READMEs](../../README.md#choose-a-crate) explain which packages to
add. For the design behind these APIs, read the [explanations](../explanation/README.md).
