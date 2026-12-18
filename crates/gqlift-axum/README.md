# gqlift-axum

Serve a Gqlift API with Axum. Extract GraphQL requests, execute your resolvers,
and return HTTP responses. Optional features add SSE, WebSockets, REST
endpoints, and MCP tools.

Your application supplies the listener, authentication, and request data.
For another HTTP framework, use [gqlift-server](../gqlift-server/README.md).

## Get started

Use Rust 1.100 or later and Axum 0.8. The
[HTTP quickstart](../../docs/tutorials/http-quickstart.md) includes the full
dependency list, a server, and a request you can send with `curl`.

For the [greeting API](../../docs/tutorials/serve-graphql.md), pass your configured resolver to `gqlift_axum::router`:

```rust,no_run
use gqlift_server::Resolver;
use hello_api::{Api, schema};

fn app(resolver: Resolver<schema::Definition>) -> axum::Router {
    gqlift_axum::router(Api, resolver)
}
```

This serves GET, HEAD, and POST at `/graphql`, sharing the API and resolver.
It requires `Request = ()` and `Loaders = ()`. Layers such as
`Extension<RouteOptions>` and `DefaultBodyLimit` apply to the returned router.

Use `gqlift_axum::router_with_context(api, resolver, |api, _| api.context())` to create
[fresh loaders from shared state](../../docs/tutorials/domain-models.md#4-update-the-execution-entry-points)
for each request. The factory receives `&Api` and `&http::request::Parts` for
access to headers and extensions. When setup can fail or needs async work, use an ordinary
Axum handler with `GraphqlRequest` last. Create the context there, then call
`GraphqlRequest::execute`. See the
[Axum reference](../../docs/reference/axum.md#request-resources).

An inline resolver needs its generated schema type. Pass
`Resolver::<schema::Definition>::builder().build()?` as the second argument.

## Add a transport

| Feature | Adds | Guide |
| --- | --- | --- |
| `sse` | `GraphqlSseRequest` for subscriptions. | [Serve subscriptions](../../docs/how-to/serve-subscriptions.md) |
| `ws` | `graphql-transport-ws` connections. | [Serve WebSockets](../../docs/how-to/serve-websockets.md) |
| `openapi` | Fixed JSON endpoints and OpenAPI. | [Build a REST API with OpenAPI](../../docs/tutorials/rest-quickstart.md) |
| `mcp` | Stateless MCP tools. | [Expose MCP tools](../../docs/how-to/expose-mcp-tools.md) |
| `operation-directives` | Typed operation metadata and context factories. | [Read operation directives](../../docs/how-to/operation-directives.md) |

The `interpreter` feature enables runtime preparation and inferred dispatch.
Opt in to runtime queries and mutations with `.runtime_documents(true)` on your
resolver. Unregistered subscriptions also require `.runtime_subscriptions(true)`.
Both settings default to `false`, regardless of Cargo feature unification.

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
