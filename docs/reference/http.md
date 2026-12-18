# HTTP, SSE, and WebSocket transport

Look up request formats, status codes, limits, caching, and streaming policy
for `gqlift-server` and `gqlift-axum`.

For framework integration details, see the [Axum adapter API](axum.md).
For operation lookup and borrowed-input APIs, see
[Operation resolution and HTTP policy](server.md).
For all schema, endpoint, and middleware response controls in one place, see
[Response customization](responses.md).

## Configuration map

Settings apply at three stages: build-time code generation, `Resolver`
construction, and Axum route options (`Extension<RouteOptions>`).

Enable the Cargo `interpreter` feature for runtime queries and subscriptions.
The build infers dispatch from it. Each resolver must explicitly opt in to
runtime documents and, separately, runtime subscriptions. See
[Enable runtime queries](server.md#enable-runtime-queries).

| Setting | Configured on | Default | Scope |
| --- | --- | --- | --- |
| Runtime dispatch | `Compiler::builder().runtime_dispatch(bool)` | Follows the runtime's `interpreter` feature in Cargo; `false` without dependency metadata | Generated schema |
| Runtime parser | Cargo `interpreter` feature (`gqlift`, `gqlift-server`, or `gqlift-axum`) | Off | Binary |
| Runtime documents | `Resolver::builder().runtime_documents(bool)` | `false` | Resolver instance |
| [Schema introspection](schema-metadata.md#introspection-settings) | `Compiler::builder().introspection(bool)` | `true` | Generated schema |
| Introspection access | `Schema::allow_introspection` | Allowed | Request |
| [Object visibility](schema-metadata.md#object-visibility) | `Schema::visible_in_introspection` | All visible | Request |
| [Validation messages](#validation-error-disclosure) | `Resolver::builder().error_disclosure(...)` | `ErrorDisclosure::Redacted` | Resolver instance |
| Runtime subscriptions | `Resolver::builder().runtime_subscriptions(bool)` | `false` | Resolver instance |
| Preparation limits | `Resolver::builder().limits(...)` | `Limits::default()` | Runtime parsing, validation, planning |
| Plan cache capacity | `Resolver::builder().capacity(n)` | `1,024` | Resolver instance (`0` disables cache) |
| Document policy | `RouteOptions::builder().document_policy(...)` | `DocumentPolicy::Standard` | GraphQL JSON, SSE and WebSockets |
| Cache floor | `RouteOptions::builder().cache_policy(...)` | `Unspecified` | GraphQL JSON and fixed endpoints |
| [Private caching](#cache-control-finalization) | `RouteOptions::builder().private_cache_when(...)` | Checks for `Cookie` unless `Authorization` is present | GraphQL JSON and fixed endpoints |
| Execution budget | `RouteOptions::builder().limits(...)` | `Some(ExecutionLimits::default())` | JSON/REST per request; SSE/WebSockets per event/retry |
| Execution timeout | `RouteOptions::builder().timeout(...)` | `Some(30s)` | JSON/fixed endpoints after extraction; SSE/WebSocket queries/mutations, subscription setup, and per-event execution |
| Fixed-endpoint errors | `RouteOptions::builder().endpoint_errors(...)` | Adapter defaults | Fixed endpoints and OpenAPI responses |
| Request body limit | Axum `DefaultBodyLimit::max(...)` | `2 MiB` | Body-consuming POST/PATCH/PUT routes |

More local `Extension<RouteOptions>` layers replace the entire struct rather
than merging individual fields. Clone an existing `RouteOptions` before
overriding a single field on a route.

## GraphQL JSON requests

Gqlift rejects requests with more than one `Host` header, even if the
values match. This check also applies to GraphQL SSE requests and WebSocket
handshakes.

### POST

- `Content-Type: application/json` (UTF-8).
- `Accept: application/graphql-response+json` (recommended) or
  `application/json` (negotiated for 2xx responses only; non-2xx responses use
  `application/graphql-response+json`).

| Envelope field | Type | Behavior |
| --- | --- | --- |
| `query` | String | GraphQL source. Supply exactly one of `query` and `documentId`. JSON `null` counts as omitted for either field. |
| `documentId` | String | Nonempty, case-sensitive persisted ID. Required under `DocumentPolicy::TrustedOnly`. |
| `operationName` | String | Selects within the document. Must match if sent with an ID. |
| `variables` | Object | Operation variables. Omission or `null` supplies an empty object. |
| `extensions` | Object | Accepted and ignored (APQ is not implemented). |
| `onError` | String | Experimental `PROPAGATE` (default) or `NULL`; see [error behavior](errors.md#client-selected-error-behavior-onerror). |

For `ID` variables, send large identifiers as strings. Exact JSON integers in
the signed or unsigned 64-bit range retain their digits. Numbers decoded as
floating point must be integral and have an absolute value below 2^53 to
prevent rounding two different IDs to the same value.

The same floating-point limit applies to Gqlift's bounded integer scalars.
The JSON and JSON object scalars reject integer tokens outside the signed
and unsigned 64-bit ranges, including in nested arrays and objects. Decimal
and exponent tokens use floating-point semantics for JSON and Float. Integer
and ID coercion reject fractional tokens even when floating-point rounding
would produce a whole number.

### GET and HEAD

Mount GET and POST on the same handler with `post(graphql).get(graphql)`.

- Reads form-encoded `query` or `documentId`, `operationName`, `variables` (JSON object), and
  `extensions` (JSON object) from the URL query string.
- Rejects invalid UTF-8 in decoded parameter names and GraphQL parameter values.
- Rejects mutations with HTTP 405 and `Allow: POST` before any resolver runs.
- Rejects subscriptions; streaming uses an SSE or WebSocket endpoint.
- `HEAD` runs the same query path and strips the body while preserving headers.

## HTTP status codes

The following table applies to GraphQL JSON requests. SSE errors after request
extraction use HTTP 200 and stream their GraphQL errors; see
[Subscription streams (SSE)](#subscription-streams-sse).

| Status | Meaning |
| --- | --- |
| `200` | Completed without field errors, or completed with field errors when `Accept: application/json`. |
| `294` | Completed with field errors (including `data: null`) when `Accept: application/graphql-response+json`. |
| `400` | Duplicate `Host` headers, invalid JSON, or invalid GraphQL syntax (`document_parse`). |
| `403` | Introspection is disabled, `allow_introspection` denied the operation, or the visibility hook hid the query root (`introspection_disabled`). |
| `405` | Unsupported HTTP method, or a mutation sent over `GET`/`HEAD` (`Allow: POST`). |
| `406` | No acceptable response media type. |
| `413` | Request body exceeds Axum's `DefaultBodyLimit`. |
| `415` | Unsupported `Content-Type` or encoding. |
| `422` | Malformed envelope, validation/selection failure, preparation limit exceeded (`query_limit`), rejected unregistered document (`documents_disabled`), or variable coercion failure. |
| `500` | Server configuration or encoding failure. |
| `504` | `RouteOptions::timeout` expired (`execution_timeout`). |

## Validation error disclosure

With the `interpreter` feature enabled, configure client-facing validation
messages on `Resolver::builder()`. The default is `ErrorDisclosure::Redacted`,
which hides schema-dependent validation details. Document-only errors, such as
undeclared variables or duplicate operation names, retain short explanations.
Other validation errors return `"The document is not valid for this schema."`.
Both forms include query locations and the `invalid_operation` code.

For development or trusted clients, select `ErrorDisclosure::Detailed`:

```rust,no_run
use gqlift_server::{ErrorDisclosure, Resolver};
use hello_api::schema;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _resolver = Resolver::<schema::Definition>::builder()
        .error_disclosure(ErrorDisclosure::Detailed)
        .build()?;
    Ok(())
}
```

Detailed mode includes schema names and expected types in short validation
messages. Both modes omit suggestions, schema excerpts, and terminal formatting.
Syntax errors retain their request-specific explanations in either mode.
Disclosure is independent of the [schema introspection settings](schema-metadata.md#introspection-settings).

When using the interpreter directly, configure disclosure before building it.

```rust,ignore
let interpreter = Interpreter::builder(&schema::dynamic::METADATA)
    .error_disclosure(ErrorDisclosure::Detailed)
    .build()?;
```

Use `Interpreter::new(metadata)` for the default limits and redacted errors.
Full local diagnostic reports remain available for server-side reporting in both modes.

## Query preparation limits

`gqlift::interpreter::Limits` bounds untrusted runtime document processing
before execution. Zero admits none of that resource.

| Field | Default | Scope |
| --- | --- | --- |
| `max_document_bytes` | `262,144` (256 KiB) | UTF-8 query text before copying or parsing. |
| `max_tokens` | `16,384` | Lexer tokens across the entire document. |
| `max_depth` | `64` | Field depth after fragment expansion (Apollo validation independently rejects deeper than 128). |
| `max_selections` | `10,000` | Expanded selection visits across all operations and unused fragments before validation. |
| `max_aliases` | `100` | Expanded aliased fields across all operations and unused fragments before validation. |
| `max_root_fields` | `64` | Expanded root fields per operation (including root fragments) before validation. |
| `max_directives` | `1,000` | Directives across operations, variables, fragment definitions, and expanded selections before validation. |
| `max_plan_selections` | `10,000` | Potential concrete field visits before evaluating request directives. Shared children count once per path through abstract branches. |

Interpreted plans retain the submitted query text, including comments and
literal values, while cached or in use. The first field error or explicit
`Plan::selections()` inspection computes and caches line and column numbers.
Use variables for sensitive values and account for query size when setting
cache capacity.

Exact registered documents and ID lookups bypass preparation
limits. Exceeding any limit returns HTTP 422 with `extensions.code = "query_limit"`
and no `data`.

## Execution budgets and timeouts

`gqlift::execution::ExecutionLimits` bounds execution-time work for both
registered and dynamic operations:

| Field | Default | Scope |
| --- | --- | --- |
| `max_resolver_calls` | `10,000` | Admitted resolver calls across all parent rows (including built-ins and denied guards). |
| `max_list_items` | `100,000` | Returned GraphQL list items (including nested lists and null items), checked before descendants run. |
| `max_response_bytes` | `16,777,216` (16 MiB) | Encoded JSON response bytes, checked incrementally during serialization; on overflow, partial output is discarded and replaced by a small `execution_limit` error response. |

The byte limit covers a GraphQL operation response, including a request-policy
rejection, or the successful JSON projection of a fixed REST endpoint. For
streams it applies per result before SSE or WebSocket framing. HTTP headers,
transport diagnostics such as REST Problem Details, and the replacement
limit error itself fall outside this budget. A rejected GraphQL request
retains its request-error status and omits `data` even on overflow.
See [MCP tool result budgets](mcp.md#tool-result-budgets) for JSON-RPC.

- **Query exhaustion:** Drops pending work and returns `data: null` with one
  operation-level `execution_limit` error.
- **Mutation exhaustion:** Drops the interrupted root, reports its root alias
  as the error path, starts no further roots, and preserves earlier completed
  roots where GraphQL nullability permits.
- **Timeout (`RouteOptions::timeout`):** Encloses resolution, binding,
  execution, and encoding on JSON and fixed endpoints, and encloses
  queries/mutations, subscription setup, and per-event execution on SSE/WebSocket streams
  (idle waits between source events and overall stream lifetime are not timed;
  unlike per-event budget exhaustion, a subscription setup or per-event timeout
  terminates the stream); requires a Tokio runtime with time enabled; cannot
  preempt synchronous work or roll back completed writes.

## Cache-Control finalization

For successful queries, the adapter joins the completed `ResponsePolicy` with
`RouteOptions::cache_policy`. The adapter also applies `CachePolicy::PrivateOnly`
according to these rules.

| Request | When the adapter adds `PrivateOnly` |
| --- | --- |
| With `Authorization` | Always. The adapter skips the predicate. |
| Without `Authorization`, using the default settings | When any `Cookie` header is present, including a preference cookie. |
| Without `Authorization`, using `private_cache_when` | When the predicate returns `true`, whether or not the request carries cookies. |

The predicate takes `&http::request::Parts`. It can read headers and
middleware extensions. Returning `false` preserves the route and resolver
constraints. See [how to check for a verified caller](../how-to/authenticate-requests.md#choose-when-to-restrict-caching).

The resulting policy determines the response headers.

- `public(ttl)` → `Cache-Control: public, max-age=N` (rounded down to seconds).
- `private(ttl)` → `Cache-Control: private, max-age=N`.
- `Unspecified`, `PrivateOnly` (without TTL), `NoStore`, mutations, streams,
  and any response with errors → `Cache-Control: no-store`.
- GraphQL responses always contribute `Accept` to `Vary`, covering both response
  media type and status selection. Schema contributions from
  `cx.response.vary("Accept-Language")?` merge case-insensitively with transport
  dependencies; `*` dominates. Contributions name request headers, not response
  headers, and apply even when the named request header is absent.

If a cookie changes the response, call `cx.response.vary("Cookie")?` even
for requests without cookies. This keeps caches from reusing an anonymous
response for a later request with a session cookie.

Middleware adding `Vary` afterward must merge rather than overwrite existing
dependencies. `gqlift_server::http::merge_vary` accepts a validated `gqlift::Vary`
and merges it with all existing `Vary` header values.

## Subscription streams (SSE)

`gqlift-axum/sse` implements GraphQL-over-SSE distinct-connections mode on
`POST` with `Accept: text/event-stream`:

- Accepted streams return HTTP `200` and send `event: next` for each execution
  result and `event: complete` (`data: null`) on completion or terminal error.
- Comment heartbeats are sent every 15 seconds by default.
- Disconnecting cancels active setup, polling, or event execution and drops the
  source. Attach `.with_shutdown(future)` on `GraphqlSseResponse` for graceful
  server shutdown.
- Unregistered subscriptions require `.runtime_documents(true)` and
  `.runtime_subscriptions(true)`. With only runtime documents enabled, the resolver
  returns `runtime_subscriptions_disabled`.

`GraphqlSseRequest` checks media negotiation, content encoding, and body size
before starting a stream. These failures return an HTTP error response, such
as 406, 415, or 413. After extraction succeeds, the response has HTTP 200.
Malformed JSON or envelopes, GraphQL syntax and validation errors, variable
coercion failures, and subscription setup failures produce a `next` event
containing a GraphQL `errors` array, followed by `complete`. They don't produce
a separate SSE event named `error` or change the HTTP status. Clients must
inspect streamed results as well as the HTTP status.

The SSE resource factory returns `Ok((request_state, loaders))`, as does the
WebSocket resource callback. In contrast, the JSON handler takes a reference to
a `ResolverContext` containing those resources. Streaming factories provide
fresh resources for subscription setup and each event execution.

## WebSocket connections

`gqlift-axum/ws` implements the
[`graphql-transport-ws` protocol](https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md).
The JavaScript package named `graphql-ws` implements this protocol; the legacy
subprotocol named `graphql-ws` is not supported.

`GraphqlWebSocket` rejects handshakes that do not offer the supported subprotocol
with HTTP 400. After an upgrade, the client sends `connection_init`. The adapter
calls the application's authentication callback and sends `connection_ack` if
it succeeds. Operation requests before acknowledgement close the connection
with `4401`.

Each `subscribe` message requires an ID and a GraphQL request payload containing
either `query` or `documentId`. Queries and mutations produce one `next` message followed by
`complete`. Subscriptions produce zero or more `next` messages followed by
`complete`. Terminal failures produce `error` with a GraphQL error array and no
subsequent `complete`. Field errors remain in `next` results. HTTP status codes,
media negotiation, and cache headers do not apply to WebSocket messages.

The adapter reads `RouteOptions::limits` and `RouteOptions::timeout`. Queries
and mutations receive one execution budget. Subscriptions receive fresh budgets
for each event; timeouts apply to source setup and each event's execution, as
with SSE. The shared resolver controls document matching and runtime execution.
The adapter enforces `RouteOptions::document_policy` on each subscribe payload.
Under `TrustedOnly`, sending query text closes the connection with `4400`.
An unknown ID produces an operation error and leaves the connection open.

`GraphqlWebSocket::with_options` sets connection policy:

| `WebSocketOptions` field | Default | Scope |
| --- | --- | --- |
| `max_operations` | 32 (nonzero) | Active queries, mutations, and subscriptions together |
| `max_message_bytes` | 65,536 (nonzero) | Incoming messages and individual frames |
| `init_timeout` | 10 seconds | Upgrade through initialization and application authentication |
| `write_timeout` | 10 seconds | Sending each operation, control, or close frame |
| `heartbeat` | 15 seconds | Protocol `ping` interval; `None` disables probes |
| `pong_timeout` | 30 seconds | Response deadline starting when the writer flushes the protocol ping |

Only one heartbeat probe can be outstanding. Queueing and writing the ping
do not consume the peer's pong allowance. The write timeout still applies to
each frame. An unsolicited pong received before the ping is flushed cannot
satisfy that probe.

The operation output queue holds at most 16 frames, alongside one frame being
sent and one pending result per operation. A separate eight-frame control queue
holds connection acknowledgements, protocol pings, and protocol pongs. The writer
drains controls before the next operation frame; a write already in progress
still finishes under its write deadline. Operation backpressure cannot fill the
control queue. Tungstenite handles WebSocket-level pongs automatically.
Execution response-byte budgets bound result size. Slow writes backpressure
operation futures while reads, cancellations, and deadlines remain active. Only
an excess of control traffic can fill the control queue and close the connection.
Source buffering remains application-owned.

| Close code | Trigger |
| --- | --- |
| `1001` | Application shutdown signal |
| `1013` | Maximum operations exceeded or control output queue full |
| `4400` | Invalid JSON, message type, message structure, or binary application message |
| `4401` | Subscribe before acknowledgement |
| `4403` | Application authentication rejection (`Close::FORBIDDEN`) |
| `4408` | Initialization, authentication, or pong timeout |
| `4409` | Reuse of an active operation ID |
| `4429` | Repeated initialization, including while authentication is pending |

Authentication may return another application-selected `Close`. I/O errors or
write timeouts drop the connection; delivery of a close frame is not guaranteed.
Client `complete` drops that operation and suppresses queued results. Unknown
completion IDs are ignored. Socket closure and `.with_shutdown(signal)` cancel
all operations. On connection exit (including shutdown, overload, and errors),
queued frames are discarded before the best-effort close frame; shutdown does
not drain pending operation results. The adapter spawns no per-operation tasks.
Reconnection starts new subscriptions without replay. The adapter does not
refresh credentials; the application controls authorization in its resource
factory and validates handshake origins and credentials.

See [Serve GraphQL over WebSockets](../how-to/serve-websockets.md) for the runnable
People client and application integration.

## Current transport limits

The HTTP adapter does not implement request batching, GraphQL multipart file
uploads, Automatic Persisted Queries (APQ), SSE
single-connection reservations/replay, or weighted execution-cost analysis.
