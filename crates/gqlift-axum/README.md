# gqlift-axum

Serve a Gqlift API with Axum. This crate extracts GraphQL requests, executes them
with your generated schema and resolvers, and returns HTTP responses. Optional
features add subscriptions over SSE or WebSockets, fixed REST endpoints with
OpenAPI, and MCP tools.

Your application supplies the router, listener, authentication, and request data.
Use [gqlift-server](../gqlift-server/README.md) directly if you are building an
adapter for a different HTTP framework.

## Before you begin

Use Rust 1.100 or later and Axum 0.8. Start with the `hello-api` crate from
[Run your first GraphQL query](../../docs/tutorials/getting-started.md). The
example below uses that lesson's `Api` and generated `schema`, before the later
lessons add domain models and loaders.

Add these dependencies to the existing `[dependencies]` table in `Cargo.toml`:

<!-- snippet: axum-dependencies -->
```toml
snafu = "0.9"
gqlift-server = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["interpreter"] }
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
axum = { version = "0.8", default-features = false, features = ["http1", "tokio"] }
tokio = { version = "1.54", features = ["macros", "rt-multi-thread", "net", "signal"] }
```

This example accepts client query text. It needs both the `interpreter` feature
on `gqlift-server` and `.runtime_dispatch(true)` in `build.rs`, already set in
the first lesson. To accept only compiled operations, follow
[Accept only registered operations](../../docs/how-to/registered-operations.md).

## Serve a GraphQL endpoint

Create `src/main.rs`:

<!-- snippet: server-main -->
```rust,no_run
use std::sync::Arc;

use axum::{Router, extract::State, routing::post};
use gqlift::ResolverContext;
use gqlift_axum::{GraphqlRequest, GraphqlResponse};
use gqlift_server::{ErrorDisclosure, Resolver};
use snafu::{ResultExt, WhateverLocal};
use hello_api::{Api, schema};

#[derive(Clone)]
struct Application {
    api: Arc<Api>,
    resolver: Arc<Resolver<schema::Definition>>,
}

async fn graphql(
    State(app): State<Application>,
    request: GraphqlRequest,
) -> GraphqlResponse {
    let context: ResolverContext = ResolverContext::default();
    request
        .execute(&app.resolver, &*app.api, &context)
        .await
}

#[snafu::report]
#[tokio::main]
async fn main() -> Result<(), WhateverLocal> {
    let app = Application {
        api: Arc::new(Api),
        resolver: Arc::new(
            Resolver::builder()
                .runtime_documents(true)
                .error_disclosure(ErrorDisclosure::Detailed)
                .build()
                .whatever_context("Could not initialize the GraphQL resolver")?,
        ),
    };
    let router = Router::new()
        .route("/graphql", post(graphql))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .whatever_context("Could not bind the HTTP listener")?;
    println!("GraphQL POST endpoint: http://127.0.0.1:3000/graphql");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .whatever_context("The HTTP server failed")?;
    Ok(())
}
```

`Application` holds shared services. Each handler creates a `ResolverContext`
for that request; both request data and loaders are `()` in this example. In an
application with authentication or a backend, build them from Axum state,
extractors, or `request.parts()`, and create fresh loaders for each request.
Keep the body-consuming `GraphqlRequest` last in the handler's arguments.

The example enables detailed validation messages while you learn. Omit
`.error_disclosure(ErrorDisclosure::Detailed)` to use the default redacted messages.

From `hello-api`, start the server with `cargo run`. Leave it running and send a
query from another terminal:

<!-- snippet: http-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"query Greet($name: String! = \"World\") { greeting(name: $name) }","variables":{"name":"Ada"}}'
```

Expected response:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

This is the same POST route and variable-based query as
[Serve your API over HTTP](../../docs/tutorials/serve-graphql.md). Press **Ctrl+C**
in the server terminal to stop it.

To also accept query requests through GET and HEAD, change the route to
`post(graphql).get(graphql)` and update the startup message to list those methods.
Mutations still require POST. See the
[GET and HEAD reference](../../docs/reference/http.md#get-and-head) for URL inputs.

## Choose additional transports

Add only the features you need to the `gqlift-axum` dependency:

| Feature | Use | Guide |
| --- | --- | --- |
| `interpreter` | Enable runtime query preparation through this crate instead of `gqlift-server`. The resolver still needs `.runtime_documents(true)`. | [Registered and runtime operations](../../docs/explanation/operations-and-caching.md) |
| `sse` | Stream subscriptions with `GraphqlSseRequest`. | [Serve subscriptions over SSE](../../docs/how-to/serve-subscriptions.md) |
| `ws` | Serve queries, mutations, and subscriptions on `graphql-transport-ws` connections. | [Serve GraphQL over WebSockets](../../docs/how-to/serve-websockets.md) |
| `openapi` | Route compiled operations as fixed JSON endpoints and serve OpenAPI. | [Expose REST endpoints](../../docs/how-to/expose-rest-endpoints.md) |
| `mcp` | Expose compiled operations as stateless MCP tools. | [Expose MCP tools](../../docs/how-to/expose-mcp-tools.md) |
| `operation-directives` | Inspect typed operation directives and construct context from them. | [Read operation directives](../../docs/how-to/operation-directives.md) |

## Configure request policy

`RouteOptions` controls request policy through an Axum `Extension`. Defaults
apply even when you don't attach an extension: a 30-second execution timeout,
10,000 resolver calls, 100,000 returned list items, and 16 MiB of response bytes.
The timeout requires a Tokio runtime with its time driver enabled.

Requests require a `query` document by default. Name-only registered-operation
requests need an explicit route setting. Authentication stays in your Axum
middleware and extractors; field and record access stays in your application.

See [Protect a server](../../docs/how-to/protect-server.md) to change limits,
[the configuration map](../../docs/reference/http.md#configuration-map) for
settings and defaults, and [the Axum API reference](../../docs/reference/axum.md)
for extractors, response composition, streaming lifetimes, and endpoint handlers.

## More examples

The [People server](../../examples/people/README.md#http-server) combines shared
state, request-local loaders, mutations, and subscriptions. Its
[GraphQL and fixed endpoints](../../examples/people/README.md#graphql-and-fixed-endpoints)
share the same backend and request context.
