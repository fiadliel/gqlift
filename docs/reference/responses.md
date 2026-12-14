# Response customization

Look up where to change data, errors, cache policy, statuses, and headers.
Compiled and interpreted operations share the schema-level controls below.

## Choose a control

| Change | API or configuration | Effect and scope |
| --- | --- | --- |
| Field values and JSON scalar encoding | Resolver return values and [scalar codecs](../how-to/custom-scalars.md) | Change the selected data. The operation's selections, aliases, directives, and schema types determine its shape. |
| Error message, code, and extra error fields | `ResolverError::builder().message(...).code(...).extension(...)` | Populate an entry in GraphQL's `errors` array. Private `.source(...)` causes stay on the server. |
| Null propagation after field errors | Request `onError` or Rust `ErrorBehavior` | Choose `PROPAGATE` (default) or `NULL`; errors remain in the result. See [error behavior](../explanation/errors-and-nulls.md#client-selected-error-behavior-onerror). |
| Cache scope and freshness | `cx.response.constrain_cache(...)` and `RouteOptions::cache_policy` | Join execution, route, and identity constraints before producing `Cache-Control`. |
| Request headers used to select the response | `cx.response.vary(...)`, endpoint `.with_vary(...)`, and `gqlift_server::http::merge_vary(...)` | Union dependencies into HTTP `Vary`, including transport contributions such as GraphQL's `Accept`. |
| Fixed-endpoint body and success status | Root projection, declared `Response` alternatives, `.branch(...)`, `.with_on_null(...)`, and `.respond(...).status(...)` | Return full successful data, one root value, or an empty declared outcome; choose a status within the endpoint contract. |
| Conditional retrieval | Endpoint `.with_conditional_get()` | Generate a weak ETag and select bodyless `304` responses for matching `If-None-Match` on GET/HEAD. Execution still occurs. |
| Fixed-endpoint response headers | `.respond(...).headers(...)` and `Response::location(...)` | Supply application header values or derive `Location` from the completed projected fields. |
| Fixed-endpoint failure status and body | `EndpointErrorPolicy`, `EndpointProblem`, and application `IntoResponse` rejections | Map failures to Problem Details or status-only responses; application-owned rejections can supply their own response. |
| Arbitrary HTTP headers and middleware metadata | Axum response parts, `Extension<T>`, or the converted Axum response | Decorate the HTTP response after execution. Typed HTTP extensions are not serialized into JSON. |
| Custom transport wrapping | `GraphqlResponse::into_inner()`, `EndpointResponse::into_output()`, or `EndpointResponse::into_inner()` | Obtain encoded bytes and metadata, validated endpoint output, or an Axum response for application-owned handling. |

## Read an encoded body

`gqlift::operation::EncodedResponse` (returned by compiled and runtime `run`
functions) and `gqlift_server::http::Response` expose `body_str()` to borrow the
JSON body as `Result<&str, Utf8Error>`. The method doesn't allocate. Gqlift's
encoder produces valid UTF-8; replacing the public `body` bytes can make the
method return an error.

## Execution contributions

Guards receive `&ResponsePolicy`; field resolvers access the same execution-local
accumulator as `cx.response`. It accepts cache constraints and request-header
dependencies, rather than a mutable HTTP status or header map.

```rust
use std::time::Duration;
use gqlift::{CachePolicy, ResponsePolicy};

fn localized_field(response: &ResponsePolicy) -> gqlift::Result<()> {
    response.constrain_cache(CachePolicy::public(Duration::from_secs(60)));
    response.vary("Accept-Language")?;
    Ok(())
}

let response = ResponsePolicy::new();
localized_field(&response).unwrap();
response.constrain_cache(CachePolicy::private(Duration::from_secs(10)));
response.vary("X-Tenant").unwrap();
assert_eq!(response.cache(), CachePolicy::private(Duration::from_secs(10)));
assert_eq!(
    response.vary_fields().iter().collect::<Vec<_>>(),
    ["accept-language", "x-tenant"],
);
```

Cache contributions only tighten policy: the shortest lifetime and private scope
win, and `NoStore` dominates. Unspecified policy or private scope without a
lifetime does not grant storage. Applications must account for every field's
cacheability, including fields without annotations. Route constraints join the
completed policy. By default, an `Authorization` or `Cookie` header adds
`PrivateOnly`. You can [replace the cookie check](http.md#cache-control-finalization).
Errors, mutations, and streams remain `no-store`.

`vary` takes one request header name per call. Names deduplicate case-insensitively,
and `*` dominates. Declare a dependency even if the request lacks that header;
its presence on a later request could change the response. GraphQL's transport
contributes `Accept` because it affects response media type and status, including
the `200`/`294` distinction for mixed data/error results. `Vary: Content-Type`
would describe a dependency on the request's content type.

Contributions can come from several guards and concurrently polled resolvers.
Generated storage resets them for each execution, including after cancellation.
Completed responses and encoded results own their metadata, so reusing storage
cannot change earlier results. `Vary` contributions survive field errors, HEAD,
conditional `304`, and declared empty endpoint outcomes. Streaming connection
headers follow the timing rules below.

See [generated response policy](compiler.md#responsepolicy-and-cachepolicy) and
[HTTP finalization](http.md#cache-control-finalization) for the API details.

## Error payloads and nulls

Return `ResolverError` from a resolver or guard to supply public error details:

```rust
let error = gqlift::ResolverError::builder()
    .message("Profile is temporarily unavailable")
    .code("profile_unavailable")
    .extension("retryable", true)
    .source(std::io::Error::other("upstream connection reset"))
    .build();
assert_eq!(error.code(), Some("profile_unavailable"));
```

Execution supplies error paths and interpreted query locations. Schema nullability
and the selected `ErrorBehavior` determine which data positions become null.
Resolver error codes do not directly choose a GraphQL HTTP status: the transport
uses the execution outcome and negotiated media type. For fixed endpoints,
`EndpointErrorPolicy` can map those codes to HTTP problems. Fixed endpoints and
MCP tools reject field errors instead of returning partial successful data.

| Location | What it holds |
| --- | --- |
| Error JSON `extensions` | Public fields set by `ResolverErrorBuilder::extension`, including the code set by [the derive](errors.md#resolvererror-derive). |
| Top-level GraphQL `extensions` | No arbitrary accumulator is provided by `ResponsePolicy`. |
| Axum `Extension<T>` | Server-side middleware metadata; never adds JSON fields. |

See [structured error examples](../how-to/handle-errors.md),
[error types and codes](errors.md), and
[fixed-endpoint error matching](openapi.md#error-definitions-and-matching).

## Fixed HTTP contracts

Declare an endpoint's possible responses before serving it. Build-time endpoint
configuration uses `.responses(...)`; startup configuration uses
`Endpoint::with_responses(...)`. The shared response declarations include
`Response::json(status)` and `Response::empty(status)`.

For example, this declaration documents a required application header on `201`:

```rust
use gqlift_openapi::Response;
use serde_json::json;

let created = Response::json(201).header(
    "X-Request-Id",
    json!({"required": true, "schema": {"type": "string"}}),
);
assert_eq!(created.status, 201);
```

The header declaration describes and validates the contract; it does not supply
the wire value. A custom handler executes with `request.run(...)`, then uses
`request.respond(&endpoint, output).status(201).headers(headers).call()` to select
the declared outcome and provide its headers. Required headers are checked at
response construction. A `Response::location("/people/{id}")` declaration instead
generates the value automatically from selected projected fields.

For automatic selection, a sole response can be returned through
`request.execute(...)`. Branch mappings choose a response from the projected
concrete type; `with_on_null(...)` maps an error-free null root projection to an
empty outcome. Conditional GET owns its `200`/`304` choice. Errors anywhere in
the operation still reject fixed-endpoint success, including outside a projection.

The endpoint transport owns `Content-Type`, `Content-Length`, `Transfer-Encoding`,
and `Cache-Control`; application `.headers(...)` cannot override them. Conditional
GET owns ETag even for `on_null` responses. These omit ETag, so their declarations
cannot require it. A Location template owns its generated header. Application
`Vary` values merge with schema and endpoint dependencies. OpenAPI response
descriptions, examples, and additional error metadata document outcomes; they
do not independently change the runtime response.

See [fixed-endpoint response selection](axum.md#fixed-operation-endpoints),
[root projection](openapi.md#root-field-projection),
[Location templates](openapi.md#created-resources-and-location-headers), and
[conditional retrieval](openapi.md#conditional-get-and-vary).

## Handlers and middleware

Use ordinary Axum response composition for application headers and typed metadata.
For example, middleware that also selects responses using `Origin` can merge that
dependency while attaching a service header and an audit tag:

```rust,no_run
use axum::{Extension, response::{IntoResponse, Response}};
use gqlift::Vary;
use gqlift_axum::GraphqlResponse;

#[derive(Clone)]
struct AuditTag(&'static str);

fn decorate(
    response: GraphqlResponse,
) -> Result<Response, Box<dyn std::error::Error + Send + Sync>> {
    let mut response = (
        Extension(AuditTag("graphql")),
        [("x-service", "people")],
        response,
    ).into_response();
    let mut vary = Vary::new();
    vary.insert("Origin")?;
    gqlift_server::http::merge_vary(response.headers_mut(), &vary)?;
    Ok(response)
}
```

Middleware runs after execution metadata has been finalized. It must merge `Vary`
instead of replacing existing dependencies. Outer response parts can overwrite
headers and statuses, so application-owned wrapping must preserve the transport's
protocol and cache guarantees.

Custom handlers also own application work before and after execution, such as
authentication and transaction commits, and can return a failure response before
sending successful bytes. See [response composition](axum.md) and
[transaction boundaries](../how-to/transact-mutations.md).

## Streaming and MCP

SSE status and connection headers are fixed before event execution. Declare
connection dependencies on the endpoint or transport before starting the stream;
source setup and event resolvers cannot change those headers. Individual events
still contain their own data and errors. Keep-alive and shutdown controls affect
stream delivery. WebSocket execution results are protocol messages; per-result
HTTP statuses and headers do not apply. See [SSE and WebSocket policy](http.md).

MCP tools can use `Tool::project(...)` to change the structured result's root.
Tool annotations describe tool behavior, while the MCP transport owns result
framing, `isError`, and HTTP/JSON-RPC status mapping. See the
[MCP reference](mcp.md) for those controls and their defaults.
