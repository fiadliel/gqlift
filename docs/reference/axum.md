# Axum adapter API

Look up Axum extractors, handlers, route policy, and endpoint registration.
For a complete server, follow [Serve your API over HTTP](../tutorials/serve-graphql.md).

The snippets here show integration points in an existing application. `AppState`,
authentication, and service methods are application-defined.

See the [configuration map](http.md#configuration-map) for
build settings, resolver flags, route options, and their defaults in one table.
See [Response customization](responses.md) for the response controls available
to resolvers, endpoint declarations, handlers, and middleware in one place.

## GraphQL JSON

`gqlift_axum::router(api, resolver)` returns an `axum::Router` serving GET,
HEAD, and POST at `/graphql`. It owns and shares the API and resolver, creates
an empty context per request, and requires the generated schema's `Request` and
`Loaders` types to both be `()`. Merge the returned router into your application
or serve it directly. Route layers, including `Extension<RouteOptions>` and
`DefaultBodyLimit`, apply as usual. SSE and WebSockets use separate routes.

Use `gqlift_axum::router_with_context` for the same routes with a per-request
context. The factory takes `&Api` and `&http::request::Parts` and returns
an owned `ResolverContext<Request, Loaders>`. It runs once after request
extraction and before the execution timeout starts. The
[domain models tutorial](../tutorials/domain-models.md#4-update-the-execution-entry-points)
shows how to share a store and keep loader caches local to each request.

Read headers from `parts.headers` or a principal installed by middleware from
`parts.extensions`. If your context needs only the API, pass
`|api, _| api.context()`. For asynchronous setup or early rejection, use a custom handler.

When constructing the resolver inline, specify `Resolver::<schema::Definition>`.
The API and context types alone do not identify which generated schema to use.

```rust,ignore
let router = gqlift_axum::router_with_context(
    api,
    gqlift_server::Resolver::<schema::Definition>::builder().build()?,
    |api, parts| api.context(parts),
);
```

`GraphqlRequest` is a body-consuming Axum extractor for query-only GET/HEAD and JSON POST endpoints.
`GraphqlResponse` implements `IntoResponse` without reencoding the generated JSON.
Use ordinary handlers to construct your application's generic request context and
fresh loaders from `State`, custom extractors, headers, or HTTP extensions:

```rust,ignore
use axum::{extract::State, routing::post, Router};
use gqlift::ResolverContext;
use gqlift_axum::{GraphqlRequest, GraphqlResponse};

async fn graphql(
    State(app): State<AppState>,
    request: GraphqlRequest,
) -> GraphqlResponse {
    let request_data = app.request_context(&request.parts().extensions);
    let loaders = app.request_loaders(&request_data);
    let context = ResolverContext::new(request_data, loaders);
    request.execute(
        &app.resolver,
        &app.api,
        &context,
    ).await
}

let router = Router::new()
    .route("/graphql", post(graphql).get(graphql))
    .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
    .with_state(app);
```

GET takes form-encoded `query`, `operationName`, `variables`, and `extensions`
URL parameters. Mutations selected through GET return 405 with `Allow: POST`
before binding or execution. HEAD executes the same query path as GET; Axum
retains status and headers and removes the body. Configure URI size limits in the HTTP server or
proxy; `DefaultBodyLimit` applies to POST bodies.

### Cache policy

Guards and resolvers contribute to an execution-local `ResponsePolicy`.
Contributions only tighten the result: the shortest lifetime and private scope
win; `NoStore` dominates. Add a route-wide constraint through
`RouteOptions::cache_policy`.

By default, requests with `Authorization` or `Cookie` also receive a
`PrivateOnly` constraint. Use `RouteOptions::builder().private_cache_when(...)`
to [replace the cookie check](http.md#cache-control-finalization).
Pass a function or noncapturing closure. On existing options,
`with_private_cache_when(None)` restores the default check.

Errors, mutations, streams, and policies without a lifetime use `no-store`.

For accumulation, finalization, and `Vary`, see [Response customization](responses.md).

### Request resources

Your application defines `AppState`, request data, and loaders. Build them in
ordinary Axum handlers:

- Put `State`, `FromRequestParts`, and `Extension<T>` extractors before the
  body-consuming `GraphqlRequest`.
- Read updated headers and extensions through `request.parts()`.
- Create fresh loaders for the request's identity and access scope.
- Keep borrowed state alive through encoding; context needn't be `'static`.

Use middleware or an extractor to [authenticate the caller](../how-to/authenticate-requests.md).
Use [field guards](../how-to/authorize-fields.md) for field permissions
and resolvers for record access.

Requests require `query` by default, with `operationName` selecting an operation
within that document. Controlled clients can opt into gqlift's non-standard
registered-operation extension to GraphQL-over-HTTP on a route:

```rust,ignore
let app = axum::Router::new()
    .route("/graphql", axum::routing::post(graphql))
    .layer(axum::Extension(
        gqlift_axum::RouteOptions::builder()
            .allow_registered_names(true)
            .build(),
    ));
```

That option permits `operationName` without `query`. Enabling an interpreter
does not enable this extension.

Configure a resolver once and share it in application state:

```rust,ignore
// Exact registered query documents only, regardless of enabled Cargo features.
let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
    .runtime_documents(false)
    .build()?;

// Accept runtime queries and mutations using generated dispatch and the interpreter.
let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
    .runtime_documents(true)
    .capacity(1024)
    .build()?;
```

Both runtime policy settings default to `false`, regardless of Cargo feature
unification. Set `.runtime_documents(true)` to accept runtime queries and
mutations. Accepting unregistered subscriptions also requires
`.runtime_subscriptions(true)`. With runtime documents disabled, exact registered
documents bypass parsing and the document cache.
Runtime plans and registered operations share the generated
`gqlift::schema::Executable` bridge; applications do not implement it manually.
Interpreter preparation limits are configured on the resolver.

Configure names, cache policy, limits, and JSON timeouts together with a
Bon-built `RouteOptions` and one Axum extension:

```rust,ignore
use std::time::Duration;
use gqlift::execution::ExecutionLimits;
use gqlift_axum::RouteOptions;

let options = RouteOptions::builder()
    .allow_registered_names(true)
    .cache_policy(gqlift::CachePolicy::PrivateOnly)
    .timeout(Duration::from_secs(10))
    .limits(ExecutionLimits::builder()
        .max_resolver_calls(10_000)
        .max_list_items(100_000)
        .build())
    .build();
let router = Router::new()
    .route(
        "/graphql",
        post(graphql).get(graphql).layer(axum::Extension(options)),
    )
    .with_state(app);
```

Route options apply through `request.execute(...)`:

| Setting | Behavior |
| --- | --- |
| Default | A fresh `ExecutionLimits::default()` budget and a 30-second timeout. |
| `.limits(None)` or `.timeout(None)` | Disables that control. |
| `RouteOptions::without_limits_and_timeout()` | Starts with both disabled and all other policies at their defaults. |
| A more local extension | Replaces the whole configuration. |
| `context.with_budget(&budget)` | Uses the caller's budget, overriding route limits while retaining the timeout. |

`execute` requires `gqlift::schema::Executable`, supplied by generated schema adapters.

The timeout begins after extraction and resource construction. It covers
resolution, binding, execution, and encoding, then drops pending work on expiry.
The JSON response is HTTP `504`, code `execution_timeout`, with `no-store`.

It requires Tokio's time driver and can't preempt synchronous work or undo
writes. See [execution budgets and timeouts](http.md#execution-budgets-and-timeouts)
for streaming scope and counters.

### Extraction and responses

Body buffering honors `DefaultBodyLimit` (2 MiB by default). Negotiation runs
before buffering. The adapter binds borrowed JSON values and finishes encoding
before request resources are dropped; responses own their bytes.

Field errors preserve partial data. Request errors use non-2xx statuses. See
[request formats](http.md#graphql-json-requests) and [status codes](http.md#http-status-codes)
for exact media-type behavior.

Add headers or typed HTTP response extensions through ordinary Axum response
composition, such as `(Extension(stats), response)`. HTTP extensions are metadata
for middleware, separate from GraphQL's JSON `extensions`. Request extensions are
not automatically copied to responses or serialized.

Use Axum middleware for tracing, authentication, and request deadlines.
For browser clients on another origin, [configure CORS](../how-to/configure-cors.md).
The crate starts no runtime or listener. Batching, uploads, and APQ remain future work.

The [People server](../../examples/people/src/server.rs) is a working integration
with a shared backend, per-request loaders, and both execution paths. Its
[fixed endpoints](../../examples/people/src/server/endpoints.rs) expose the same
directory and rename operations, sharing context construction and route policy.
See [the walkthrough](../../examples/people/http.md#graphql-and-fixed-endpoints)
for requests and responses across both transports.

Jump to: [JSON handlers](#request-resources) · [SSE](#server-sent-events) · [WebSockets](#websockets) · [Fixed endpoints](#fixed-operation-endpoints) · [MCP](#model-context-protocol-mcp).

## Server-sent events

Enable `gqlift-axum`'s `sse` feature for GraphQL-over-SSE distinct-connections mode.
Mount `GraphqlSseRequest` on a POST route such as `/graphql/stream`:

```rust,ignore
use std::sync::Arc;
use gqlift_axum::{GraphqlSseRequest, GraphqlSseResponse};

async fn graphql_stream(
    State(app): State<AppState>,
    request: GraphqlSseRequest,
) -> GraphqlSseResponse {
    // Authenticate using extractors or request.parts() before returning a body.
    let identity = app.authenticate(request.parts()).await;
    let services = Arc::clone(&app.services);
    request.execute(
        Arc::clone(&app.resolver),
        Arc::clone(&app.api),
        move || {
            let identity = identity.clone();
            let services = Arc::clone(&services);
            async move {
                let context = services.refresh_context(identity).await?;
                let loaders = services.request_loaders(&context);
                Ok((context, loaders))
            }
        },
    )
}
```

The factory returns owned request data and fresh loaders for setup and each
event. Setup loaders are dropped after the source opens; setup request data
stays with the source. Loaders mustn't borrow the temporary factory context.
Refresh permissions in the factory when they can change during a stream.

Queries and mutations produce one result. Unregistered subscriptions also need
the `interpreter` feature, `.runtime_documents(true)`, and
`.runtime_subscriptions(true)` on the resolver. Both settings default to `false`.

| Control | SSE behavior |
| --- | --- |
| `RouteOptions::limits` | One budget per query or mutation; a fresh budget per subscription event and retry. |
| `request.with_limits(limits)` | Overrides route limits for that request. |
| Budget exhaustion | Emits an `execution_limit` event result and leaves the source open. |
| `RouteOptions::timeout` | Bounds setup and event execution; expiry terminates the stream. |
| Idle waits and total lifetime | Controlled by your application. |

`execute` requires generated budget and subscription dispatch implementations.

Send `Content-Type: application/json` and `Accept: text/event-stream`.
Negotiation and body-limit failures return HTTP errors before streaming.
Accepted streams use HTTP `200` with these frames:

| Frame | Meaning |
| --- | --- |
| `next` | A GraphQL result, including field errors. |
| `next`, then `complete` | Envelope, operation, variable, or source-setup failure. |
| `complete` with `data: null` | End of the stream. |

Per-event execution status doesn't change the HTTP status. See the
[SSE reference](http.md#subscription-streams-sse) for request policy.

The body polls execution directly, without a spawned task. It waits for the
consumer to take one encoded result before executing the next event. Network
buffers can hold more bytes; source queue limits remain application-owned.
Dropping the body cancels execution and unregisters the source.

Comment heartbeats default to 15 seconds. Change them with
`.keep_alive(axum::response::sse::KeepAlive::new().interval(...))`.
Use `.with_shutdown(signal)` to bound total lifetime or complete on shutdown.
Configure proxy buffering and idle timeouts too.

Streams send `Cache-Control: no-store`, `Vary: Accept`, and
`X-Accel-Buffering: no`.

Use a fetch-based client such as [`graphql-sse`](https://the-guild.dev/graphql/sse)
with `singleConnection: false`; native `EventSource` cannot send a POST body.
HTTP/2 or HTTP/3 on the browser-facing connection avoids HTTP/1 browser connection
limits. A proxy can provide that while forwarding to the example over HTTP/1.1.
The SSE endpoint does not implement replay, resumable event IDs,
single-connection reservations, or GET requests. Reconnection opens a fresh
subscription. For WebSocket connections, use the separate adapter below.

## WebSockets

Enable `gqlift-axum/ws` to serve `graphql-transport-ws` connections through the
`GraphqlWebSocket` extractor. Mount it with `axum::routing::any` and call
`request.execute(resolver, api, authenticate, resources)`. The resolver and API
are shared `Arc`s. Your authentication callback returns connection state; the
resource callback returns owned request state and fresh loaders for each query,
mutation, subscription setup, and subscription event.

Use [Serve GraphQL over WebSockets](../how-to/serve-websockets.md) to add
a handler, connect application authentication, and verify the route. The
[transport reference](http.md#websocket-connections) lists
connection defaults, execution policy, buffering, cancellation, and close codes.
The [People handler](../../examples/people/src/server.rs) includes subscription
resources and application shutdown handling.

## Fixed-operation endpoints

Fixed subscriptions can serve projected results over SSE using `openapi,sse`.
Declare `Response::stream(StreamFormat::ServerSentEvents)`, register an ordinary
handler with `EndpointRouter::route`, and call
`request.execute_stream(endpoint, api, resources).await`. GET works with browser
EventSource; POST also supports body bindings. Setup failures use HTTP errors;
later failures emit a terminal Problem Details event. See the
[streaming reference](openapi.md#subscription-streaming-openapi-32).

Enable the optional `openapi` feature. The primary path is a complete generated
endpoint declaration, one shared `EndpointHandler`, and an `EndpointRouter` that
registers routing and documentation together. The
[People example](../../examples/people/http.md#graphql-and-fixed-endpoints)
uses this path for reads, creation, PATCH, and domain errors.

Generated endpoints already own the HTTP method, response alternatives, path, bindings, and projection.
Build the registry with `EndpointRouter::builder().document(document).options(options).build()?`.

When Axum state is the API and operations need no request data or loaders,
use `let handler = EndpointHandler::empty();`. Register each operation with
`routes.route_with(endpoint, &handler).call()?`.

Use `.api(|app: &Application| app.api.as_ref())` to borrow the API from a
larger state. Use `.context(|app, parts| Ok::<_, !>(app.context(parts)))`
to create request data and loaders. You can also supply both callbacks with
`EndpointHandler::new(api, context)`.

The context callback receives `&state` and `&Parts` and returns
`Result<ResolverContext<Request, Loaders>, E>` with fresh owned resources.
The rejection type must implement `IntoResponse`.
Use `!` when construction cannot fail. The operation type is inferred
from the endpoint. This path uses the same extraction, policy, budgets, and
timeouts as `EndpointRequest::execute`.
Only mount `EndpointHandler` through `route_with`; it requires the typed endpoint
extension installed by that registration.

Authentication belongs to existing application middleware, which can insert a
verified identity into HTTP extensions for the context factory. The callback
runs after HTTP extraction. Context rejections are returned unchanged by
`IntoResponse`, without Problem Details conversion. To apply the configured
problem format, return an `EndpointError` constructed by that error policy.
Document application rejections through endpoint metadata or the shared policy.
The [People endpoint setup](../../examples/people/src/server/endpoints.rs) shares
one factory across generated read and PATCH endpoints. Its creation handler adds
an escaped `Location` header derived from the successful response.

The registry attaches the typed endpoint and route options as extensions,
and adds matching error metadata. `into_router()` serves the encoded document at
`/openapi.json`; configure `.openapi_path(...)` or use `into_parts()` for separate
export. Methods on one path share a correct 405 fallback and `Allow` listing only
registered methods, with HEAD included for GET.

### Custom endpoint handlers

Use `routes.route(endpoint, handler).call()?` when you need:

- Async resource setup or an existing async extractor.
- A transaction or snapshot shared across resolvers.
- Work after execution, such as a transaction commit.
- An explicit budget and its usage statistics.
- Dynamic response headers that an automatic declaration can't supply.

`route_with` supports synchronous, owned context setup. For custom setup and
commit errors, use `EndpointErrorKind::Application { source }` with the route's
error policy. See [compound transactions](../how-to/transact-mutations.md).

A startup endpoint without a declared method needs `.method(...)`; a supplied
method must agree with the declaration. Extract the registered endpoint by type:

```rust,ignore
use std::sync::Arc;
use axum::Extension;
use gqlift_openapi::Endpoint;
use schema::operations::rename_person;

async fn fixed(
    State(app): State<AppState>,
    Extension(endpoint): Extension<Arc<Endpoint<rename_person::Op>>>,
    request: gqlift_axum::EndpointRequest,
) -> Result<gqlift_axum::EndpointResponse, gqlift_axum::EndpointError> {
    let context = app.request_context(request.parts());
    request.execute(&endpoint, &app.api, &context).await
}
```

The extension type must match the registered endpoint; Axum rejects a missing
extension at request time. Extractors and middleware retain their normal Axum
behavior. Configure document-wide metadata
before passing a document with no existing routes to the registry. Use
`.metadata(EndpointMetadata { ... })` for per-operation annotations and additional
middleware error responses. Policy-owned responses cannot be overridden.

### Endpoint extraction and response selection

`EndpointRequest` decodes paths and query parameters, preserves repeated query
keys, validates JSON bodies, and honors `DefaultBodyLimit`. Its `body()` accessor
returns the original validated bytes as `Option<&[u8]>`. An empty body gives
`None`. During extraction, `gqlift_server::IndexedJson` records the byte range
of each top-level field. Duplicate names use the last value, and validation
still covers every occurrence. Execution decodes requested fields from the
original bytes. Valid non-object JSON fails at binding. Successful output
has no GraphQL envelope.

For method compatibility, see [HTTP methods](openapi.md#http-methods-and-parameter-bindings).
Your application owns update semantics, including idempotence for PUT and DELETE.

| Response choice | API |
| --- | --- |
| Declare alternatives at build time | `.responses(...)`. |
| Declare alternatives at startup | `Endpoint::with_responses(...)`. |
| JSON with an output schema | `Response::json(status)`. |
| No body | `Response::empty(status)`. |

JSON alternatives share the operation's schema and can have separate headers,
examples, and descriptions. Multiple alternatives need explicit or declared
automatic selection.

| Execution API | Result |
| --- | --- |
| `request.execute(...)` | Selects a sole automatic outcome. |
| `request.run(...)`, then `request.respond(...).status(...).headers(...).call()` | Selects a declared outcome and supplies dynamic headers. |
| `route_with` | Requires an automatic outcome without required application headers. |
| `EndpointResponse::into_inner()` | Returns an Axum response. |
| `EndpointResponse::into_output()` | Retains validated output, cache constraints, and headers for custom wrapping. |

Required headers are checked before construction. Conditional GET and Location
templates own their headers and status choices; see [response customization](responses.md#fixed-http-contracts).
A `202` response still awaits execution; your application supplies any work queue.

### Method enforcement

Prefer `EndpointRouter` or `endpoint_route`: they reject wrong methods before
body extraction and generate a matching `Allow` header.

| Registration | Behavior |
| --- | --- |
| Routing helper | Authorizes the registered method; GET includes HEAD. |
| Plain route with declared GET or POST | Checks the declaration after extraction; invalid bodies can fail before the method check. |
| Declared PUT, PATCH, or DELETE without a helper | Configuration error (`500`). |
| Undeclared endpoint on `any(handler)` | Queries allow GET/HEAD/POST; mutations allow POST. |
| Conflicting method or operation declarations | Configuration error before resolver execution. |

For manually assembled routes, keep the method used by `endpoint_route` and
document registration in sync.

Errors default to RFC 9457 `application/problem+json`, with `type`, `title`, and
`status`. Generic server errors hide diagnostics. Client errors can include an
`errors` extension with public messages, codes, and paths. Errors always use
no-store; method failures retain `Allow`, and 5xx conversion logs diagnostics.

### Error definitions

Define a problem once and share it between matching rules and documentation:

```rust,ignore
let missing = gqlift_axum::EndpointProblem::builder()
    .status(axum::http::StatusCode::NOT_FOUND)
    .type_uri("https://example.com/problems/person-not-found")
    .title("Person not found")
    .detail("The person does not exist or is inaccessible.")
    .build()?;
let policy = gqlift_axum::EndpointErrorPolicy::builder()
    .resolver_error("missing_record", missing)
    .build()?;
let options = gqlift_axum::RouteOptions::builder().endpoint_errors(policy).build();
let mut routes = gqlift_axum::EndpointRouter::builder()
    .document(document).options(options).build()?;
routes.route(endpoint, fixed).method(gqlift_openapi::Method::Post).call()?;
let router = routes.into_router()?;
```

The registry supplies `EndpointMetadata::responses`. Handlers keep returning
`request.execute(...).await`. A definition's status and problem fields drive
both the runtime response and its schema. The `about:blank` type and HTTP reason
phrase are defaults. Custom titles require a type URI other than `about:blank`,
and validated type URIs retain exactly the string configured.

Use `.match_errors(problem, |errors| ...)` to match the complete GraphQL field-error
list. Ordered rules run before code mappings, so applications can choose a
problem for combinations of errors. Without a matching rule, every field error
must map to the same definition; mixed or unmapped failures retain 500.

Definitions default to `EndpointErrorDetails::ClientErrors`, exposing public
messages, codes, and paths on 4xx responses. Choose `None` for generic problem
fields only, or `Public` to include public diagnostics on 5xx too. Private causes
remain diagnostic-only. `EndpointErrorFormat::StatusOnly` on the policy gives
empty error bodies, including extraction and method fallback errors.

`error.problem()` and `error.status()` expose the selected definition;
`error.kind()` retains the original failures. Accept
`Result<EndpointRequest, EndpointError>` to customize extraction failures too.
Response components use document-wide `EndpointError{code}` names; separate policies
must agree on schemas for shared statuses. Use `options.clone().with_timeout(duration)`
to retain the error policy and registered-name setting on a route with its own timeout.
See [error definitions and matching](openapi.md#error-definitions-and-matching).

## Model Context Protocol (MCP)

Enable the optional `mcp` feature to expose precompiled operations as stateless
MCP `2026-07-28` tools over `POST` using `McpRequest` and `McpResponse`:

```rust,ignore
use axum::{Extension, Router, extract::State, routing::post};
use gqlift_axum::{McpRequest, McpResponse, RouteOptions};

async fn mcp(State(app): State<AppState>, request: McpRequest) -> McpResponse {
    let context = app.request_context(request.parts());
    request.execute(&app.mcp, &app.api, &context).await
}
```

`McpRequest` is a body-consuming Axum extractor that composes with your
existing authentication middleware and extractors. It enforces `POST`,
`Content-Type: application/json`, `DefaultBodyLimit`, `RouteOptions::timeout`,
`RouteOptions::limits`, SEP-2243 routing headers, `RouteOptions::mcp_origins`
(defaulting to `McpOriginPolicy::DenyAll`), and `RouteOptions::mcp_hosts`.

See [Expose compiled operations as MCP tools](../how-to/expose-mcp-tools.md)
and the [MCP `2026-07-28` transport and tool reference](mcp.md).
