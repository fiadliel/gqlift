# People example

Explore models, batched reads, mutations, and subscriptions in one application.
The directory lives in memory, so you don't need a database.

Use Rust 1.100 or later. Run this from the repository root:

```sh
cargo run -p gqlift-example-people -- '{"ids":["1","2"],"prefix":"Dr. "}'
```

The CLI prints:

```json
{"data":{"people":[{"id":"1","name":"Dr. Ada","status":"ACTIVE"},{"id":"2","name":"Dr. Grace","status":"ACTIVE"}]}}
```

## Choose what to explore

| You want to… | Guide |
| --- | --- |
| Run queries and mutations, or follow a read through the code | [CLI and source tour](cli.md). |
| Keep state between requests and try GraphQL or REST | [HTTP server](http.md). |
| Observe updates over SSE or WebSockets | [Subscriptions](subscriptions.md). |

Each CLI invocation creates a fresh directory. The HTTP server keeps changes
until it restarts. Both use a fixed demo tenant; production applications must
build tenant identity from their authentication layer.

## Find the source

| File | Purpose |
| --- | --- |
| [schema.graphql](schema.graphql) | Public fields, models, and input types. |
| [operations.graphql](operations.graphql) | Compiled queries, mutations, and subscriptions. |
| [build.rs](build.rs) | Bindings, runtime dispatch, and endpoint declarations. |
| [src/lib.rs](src/lib.rs) | API types, loader source, resolvers, and CLI execution. |
| [src/directory.rs](src/directory.rs) | Browsing, filtering, and cursor pagination. |
| [src/server.rs](src/server.rs) | Axum state, context, route options, and streaming. |
| [src/server/endpoints.rs](src/server/endpoints.rs) | Fixed endpoints sharing the GraphQL backend. |
| [tests/mcp.rs](tests/mcp.rs) | MCP discovery and tool calls, including flat arguments for `UpdatePerson`. |

To learn the concepts one at a time, follow the
[tutorials](../../docs/tutorials/README.md). To adapt one feature, choose a
[how-to guide](../../docs/how-to/README.md).
