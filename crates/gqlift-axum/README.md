# gqlift-axum

Serve a Gqlift API with Axum. Extract GraphQL requests, execute your resolvers,
and return HTTP responses. Optional features add SSE, WebSockets, REST
endpoints, and MCP tools.

Your application supplies the listener, router, authentication, and request
data. For another HTTP framework, use [gqlift-server](../gqlift-server/README.md).

## Get started

Use Rust 1.100 or later and Axum 0.8. Follow
[Serve your API over HTTP](../../docs/tutorials/serve-graphql.md) for the full
dependency list, server, and a request you can send with `curl`.

In that lesson's greeting API, the handler's job is small:

```rust,no_run
use std::sync::Arc;
use axum::{Router, extract::State, routing::post};
use gqlift::ResolverContext;
use gqlift_axum::{GraphqlRequest, GraphqlResponse};
use gqlift_server::Resolver;
use hello_api::{Api, schema};

#[derive(Clone)]
struct Application {
    api: Arc<Api>,
    resolver: Arc<Resolver<schema::Definition>>,
}

async fn graphql(State(app): State<Application>, request: GraphqlRequest) -> GraphqlResponse {
    let context: ResolverContext = ResolverContext::default();
    request.execute(&app.resolver, &*app.api, &context).await
}

fn router(app: Application) -> Router {
    Router::new().route("/graphql", post(graphql)).with_state(app)
}
```

Keep the body-consuming `GraphqlRequest` last. Replace the empty context with
your request data and fresh loaders when your API needs them.

## Add a transport

| Feature | Adds | Guide |
| --- | --- | --- |
| `sse` | `GraphqlSseRequest` for subscriptions. | [Serve subscriptions](../../docs/how-to/serve-subscriptions.md) |
| `ws` | `graphql-transport-ws` connections. | [Serve WebSockets](../../docs/how-to/serve-websockets.md) |
| `openapi` | Fixed JSON endpoints and OpenAPI. | [Expose REST endpoints](../../docs/how-to/expose-rest-endpoints.md) |
| `mcp` | Stateless MCP tools. | [Expose MCP tools](../../docs/how-to/expose-mcp-tools.md) |
| `operation-directives` | Typed operation metadata and context factories. | [Read operation directives](../../docs/how-to/operation-directives.md) |

The `interpreter` feature makes runtime preparation available. Each resolver
still needs `.runtime_documents(true)` to accept arbitrary query text.

## Configure request policy

Attach `Extension<RouteOptions>` to change limits, timeouts, cache constraints,
or fixed-endpoint errors. Defaults apply without an extension: 30 seconds,
10,000 resolver calls, 100,000 list items, and 16 MiB of response bytes.

Requests require a query document by default. See
[Accept only registered operations](../../docs/how-to/registered-operations.md)
for exact-document and name-only requests.

Use [Set server limits](../../docs/how-to/protect-server.md) for configuration,
the [HTTP reference](../../docs/reference/http.md) for defaults, and the
[Axum reference](../../docs/reference/axum.md) for integration contracts.
