# Axum adapter API

Reference for `gqlift-axum` request extractors, response types, route policy,
streaming, and fixed-endpoint registration. For a complete first application,
follow [Serve your API over HTTP](../tutorials/serve-graphql.md).

The snippets here show integration points in an existing application. `AppState`,
authentication, and service methods are application-defined.

See the [configuration map](http.md#configuration-map) for
build settings, resolver flags, route options, and their defaults in one table.
See [Response customization](responses.md) for the response controls available
to resolvers, endpoint declarations, handlers, and middleware in one place.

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

Guards receive `&gqlift::ResponsePolicy`, and resolvers access the same value
through `cx.response`. Contributions such as
`cx.response.constrain_cache(gqlift::CachePolicy::private(ttl))` join monotonically:
shorter lifetimes and private scope win, and `NoStore` cannot be relaxed.
Configure an API-wide floor with the `RouteOptions` builder's
`.cache_policy(gqlift::CachePolicy::PrivateOnly)` and attach the built options
through `Extension(options)`.
The adapter joins `PrivateOnly` into the completed result for requests with
Authorization,
preventing field-level public policies from enabling shared caching. That scope
restriction does not grant a lifetime. Cookie-based identity requires application
policy, for example the same route-wide private-only floor.
Execution owns the accumulator; application context contains only request data
and loaders. The completed result carries the policy snapshot. Route floors and
Authorization constraints join this snapshot when the adapter finalizes it.
Successful queries emit the joined Cache-Control policy. No lifetime contributions,
errors, mutations, and streams retain `no-store`. Directives are optional and
application-defined; applications must account for the whole response's
cacheability, including fields without annotations.

`AppState`, the context, and the loader set are application types. Handlers can
use custom `FromRequestParts` extractors, `State`/`FromRef`, and `Extension<T>`
before `GraphqlRequest`. HTTP metadata retained by `request.parts()` reflects
changes made by preceding extractors. The adapter supplies no authentication
model or authorization trait. Resolvers receive the application's context and
decide field and record access. Context can borrow state and HTTP extension data;
it need not be `'static`. Loaders belong to each request and its access scope.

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
    .build()?;

// Explicit instance-level opt-in to interpretation; requires the interpreter feature
// and bindings generated with runtime_dispatch(true).
let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
    .capacity(1024)
    .runtime_documents(true)
    .build()?;
```

The `interpreter` feature only makes runtime interpretation available. Omitting
`.runtime_documents(true)` accepts only exact registered query documents,
with an optional matching operation name. This path needs no parser or validator
and bypasses the document cache. Cargo feature unification never enables
interpretation by itself.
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

Handlers keep calling `request.execute(...)`. Limits create a fresh budget on
each request. The default enables `ExecutionLimits::default()` and a 30-second
timeout. Clear either setting explicitly with `.limits(None)` or
`.timeout(None)`, or use `RouteOptions::unrestricted()` to clear both. More local
extensions replace the entire configuration rather than merging fields.
`execute` requires `BudgetedExecutable`, implemented by generated schema adapters.
For callers inspecting counters, `execute_budgeted` retains its explicit budget;
that budget overrides configured limits and still honors the configured timeout.

The timeout covers resolution, variable binding, execution, and encoding after
body buffering and application resource construction. It drops pending work and
returns HTTP 504 with `extensions.code = "execution_timeout"` and `no-store`.
It requires a Tokio runtime with time enabled, cannot preempt synchronous work,
and cannot undo completed writes. Execution limits count resolver calls,
returned GraphQL list items, and encoded response bytes; they do not estimate
backend cost. These options
apply to GET/HEAD and JSON POST. SSE also uses the configured limits, but its
stream lifetime needs the streaming controls below.

Body buffering honors Axum's `DefaultBodyLimit` (2 MiB unless configured), including
raised or disabled limits. Content negotiation happens before buffering. Body
limit and read failures return negotiated JSON errors; method handling belongs
to the application's router. Envelope and variable binding preserve borrowed raw
JSON values. Execution encodes before request resources are dropped, so responses
own only their bytes. Resolver failures preserve partial data, including
`data: null`, and use the non-standard HTTP 294 only with
`application/graphql-response+json`. With `application/json`, those same results
use HTTP 200. Both use no-store and retain the errors array. Request failures
still use non-2xx statuses and `application/graphql-response+json; charset=utf-8`.

Add headers or typed HTTP response extensions through ordinary Axum response
composition, such as `(Extension(stats), response)`. HTTP extensions are metadata
for middleware, separate from GraphQL's JSON `extensions`. Request extensions are
not automatically copied to responses or serialized.

Applications compose tracing, CORS, authentication, and any broader request
deadlines through their normal Axum stack. The crate starts no runtime or
listener. Batching, uploads, and APQ remain future work.

The [People server](../../examples/people/src/server.rs) is a working integration
with a shared backend, per-request loaders, and both execution paths. Its
[fixed endpoints](../../examples/people/src/server/endpoints.rs) expose the same
directory and rename operations, sharing context construction and route policy.
See [the walkthrough](../../examples/people/README.md#graphql-and-fixed-endpoints)
for requests and responses across both transports.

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

The application-defined factory returns owned request state and loaders. It runs
for source setup and each event; setup loaders are dropped after subscription
establishment, while setup request state lives with the source. Do not return
loaders borrowing the temporary context. Refresh permissions and create fresh
loader caches in the factory. Registered and runtime subscriptions execute through
the shared runner; queries and mutations produce one result and complete.
Arbitrary subscription documents require both an interpreter and an explicit
`.runtime_subscriptions(true)` on the resolver builder. By default, subscriptions
must match registered operations (normalization is available with an interpreter).
Query and mutation interpretation does not enable runtime subscriptions.

SSE uses `RouteOptions::limits` by default. Call
`request.with_limits(limits).execute(...)` to override those limits for one request.
Queries and mutations get one budget; subscriptions get a fresh budget for each
event and retry attempt.
Subscription budget exhaustion emits an `execution_limit` event response and
keeps the source open. `RouteOptions::timeout` bounds setup and event execution;
idle source polling and total stream lifetime remain application controlled.
`execute` requires the generated operation's
`BudgetedExecutable` implementation alongside subscription dispatch.

Send `Content-Type: application/json` and `Accept: text/event-stream`. The same
`RouteOptions` opt-in controls name-only requests. Negotiation and body limits
can reject with HTTP errors before streaming. Accepted streams use HTTP 200;
envelope, operation selection, variable, and source errors are GraphQL `next`
events followed by `complete`. Field errors remain event results and allow later
events. Per-event `ExecutionStatus` does not change the stream's HTTP status.
Completion includes JSON `null` data so native SSE parsers dispatch it and
`graphql-sse` accepts its payload.

The response body owns the execution future and polls it directly, without a
spawned task. One encoded result may wait for the body consumer; the next event
is not executed until that result is consumed. Network layers can buffer further
bytes, and application sources must choose their own bounded queue/overflow policy.
Dropping the body cancels setup or event execution and unregisters the source.
Comment heartbeats run every 15 seconds and preserve in-progress work; configure
them with `.keep_alive(axum::response::sse::KeepAlive::new().interval(...))`.
Use `.with_shutdown(signal)` to cancel execution and complete the stream during
server shutdown or after an application-defined maximum lifetime.

`RouteOptions::timeout` bounds queries, mutations, subscription setup, and each
event's execution. A subscription setup or per-event timeout terminates the
stream. Idle waits between events and total stream lifetime remain application
controlled; use `.with_shutdown(signal)` to bound the latter. Responses set
`Cache-Control: no-store`, `Vary: Accept`, and `X-Accel-Buffering: no`. Configure proxy
streaming/idle timeouts as well. The library imposes no total subscription lifetime.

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
[People example](../../examples/people/README.md#graphql-and-fixed-endpoints)
uses this path for reads, creation, PATCH, and domain errors.

Generated endpoints already own the HTTP method, response alternatives, path, bindings, and projection.
Build the registry with `EndpointRouter::builder().document(document).options(options).build()?`.

For endpoints sharing request setup, configure one `EndpointHandler::new(api,
context)` and register each with `routes.route_with(endpoint, &handler).call()?`.
The API accessor borrows services from Axum state. The context callback receives
`&state` and `&Parts`, returning `Result<ResolverContext<Request, Loaders>, E>`
with fresh owned request resources; `E: IntoResponse` remains application-owned.
Use `Infallible` when construction cannot fail. The operation type is inferred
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

Use `routes.route(endpoint, handler).call()?` when a header depends on the returned
resource, a transaction needs finalization
after execution, a transaction or snapshot must be acquired asynchronously and
shared across all resolvers, an existing async
Axum extractor supplies request resources, or you need a caller-owned execution
budget and its usage stats. The shared factory deliberately supports synchronous,
owned setup; ordinary reads and writes still belong in resolvers. The
[Diesel example's handler](../../examples/diesel-async/src/server.rs) demonstrates
using an existing identity extractor rather than implementing authentication here.
The [compound mutation guide](../how-to/transact-mutations.md) demonstrates
transaction finalization in the People application. Setup and commit failures can
use `EndpointErrorKind::Application { source }` with the route's error policy;
its resolver code selects the documented problem and its private cause is retained.
A startup-defined endpoint
without a method also needs `.method(...)`; a supplied method must agree with any
endpoint declaration. These handlers can extract the registered endpoint:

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

The extractor URL-decodes path/query values, preserves repeated query keys,
checks nonempty bodies for JSON content type, parses JSON, and honors
`DefaultBodyLimit`. Execution handles strict binding, storage, projection, and
encoding. One `RouteOptions` extension configures budgets, timeouts, and cache
constraints.
GET/HEAD allow queries only, POST allows queries and mutations, and PUT/PATCH/DELETE
allow mutations only. Register the latter with `Method::Put`, `Method::Patch`,
or `Method::Delete`; they use the same path/query/JSON body bindings as POST.
The application owns replacement/update/deletion semantics and must make PUT and
DELETE effects idempotent. Successful output has no GraphQL envelope.
Declare possible outcomes with `.responses(vec![Response::json(200),
Response::json(201)])` in the build endpoint. Startup-defined endpoints use
`Endpoint::with_responses`. JSON alternatives share the operation's output
schema; each owns its headers, examples, and description. `Response::empty(204)`
declares a bodyless outcome. Multiple alternatives require explicit selection.

Use `request.run(...)` to execute, then
`request.respond(&endpoint, output).status(201).headers(headers).call()` to choose
a declared outcome and supply dynamic headers. Required response headers are
checked before construction. `request.execute(...)` selects a sole outcome;
`route_with` requires an automatic outcome without required application headers.
Enable `.conditional_get(true)` in build configuration (or `with_conditional_get()`
at startup) for ETags, If-None-Match, and bodyless 304 on GET/HEAD. The policy
shares its header/status declarations with OpenAPI and still executes on a hit.
Configure representation-selection headers with `.vary(...)` / `with_vary(...)`.
The People creation handler demonstrates a required Location header declared
in `build.rs`. Responses preserve the completed cache constraints, including
bodyless outcomes. `EndpointResponse::into_inner()` returns an Axum response. Use `into_output()`
to retain typed cache constraints and headers for custom transport wrapping.
202 still awaits execution: the application supplies its deferred-work queue.

`EndpointRouter` and `endpoint_route` explicitly authorize their registered method.
On a plain Axum route, a declared GET permits GET/HEAD and a declared POST permits
POST. That declaration is checked after HTTP extraction, so a wrong-method
request with an invalid body can return 400, 413, or 415 before 405. Prefer
`EndpointRouter` or `endpoint_route` to reject wrong methods before body extraction.
After successful extraction, mismatches return 405 with the declaration's `Allow`.
Declared PUT/PATCH/DELETE endpoints require a routing helper; a missing helper is
a configuration error (500). Endpoints without a method declaration retain
GET/HEAD/POST for queries and POST only for mutations on `any(handler)`.
Without a helper, methods outside GET/HEAD/POST skip body and parameter extraction,
leaving execution to select the method or configuration error. For manual assembly,
`endpoint_route` builds a method filter and matching fallback for an ordinary
Axum handler; use the same method for document registration.
Mismatched manual route/operation kinds or conflicting endpoint declarations
return 500 with typed configuration diagnostics, before resolver execution.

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
must agree on schemas for shared statuses. Clone existing `RouteOptions` before
changing a timeout to retain its error policy and registered-name setting.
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
