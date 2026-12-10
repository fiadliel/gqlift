# Operation resolution and HTTP policy

Look up operation selection, document matching, plan caching, and execution
dispatch. For a runnable example, use the
[server quickstart](../../crates/gqlift-server/README.md).

## Enable runtime queries

Runtime queries let clients supply query text with new selections. Enabling
them on an HTTP server takes three steps:

| Where | Setting | Role |
| --- | --- | --- |
| `build.rs` | `Compiler::builder().runtime_dispatch(true)` | Generate the schema metadata and typed execution dispatch used by runtime queries. |
| `Cargo.toml` | The `interpreter` feature on `gqlift-server` or `gqlift-axum` | Compile the GraphQL parser, validator, and planner. The feature forwards to `gqlift/interpreter`. |
| Server setup | `Resolver::builder().runtime_documents(true)` | Allow this resolver instance to prepare incoming query text. Defaults to `false`. |

These names configure the generated code, available library code, and server
policy for the same capability. You can share generated dispatch and an
interpreter across resolvers while enabling runtime queries on only some of
them. The [HTTP tutorial](../tutorials/serve-graphql.md) puts all three together.

For a CLI calling `gqlift::interpreter::Schema::prepare` directly, use the
first two steps, with `interpreter` on `gqlift`; there is no server resolver to
configure. Exact registered documents work with all three settings off.
Unregistered subscriptions additionally require `.runtime_subscriptions(true)`.

## Operation lookup

`Resolver::<schema::Definition>::builder().build()?` connects to a generated
schema and builds name and document indexes for its registered operations.
`schema::Definition` supplies metadata and execution dispatch;
`schema::registered::Operation` identifies one actual compiled operation.
The generated `Operation::by_name` is a separate linear convenience lookup for
callers that do not construct a resolver.
`OperationRequest::Registered { name }` resolves a compiled operation directly,
without a query document or interpreter. `OperationRequest::Document { text, name }`
also works without an interpreter when the text exactly matches a registered
operation's `document()` and the optional name matches that operation. Whitespace
and comments must match exactly. Other documents are rejected.

Over HTTP, supplying `operationName` without `query` is a non-standard
registered-operation extension to GraphQL-over-HTTP, disabled by default.
`http::Request::decode` requires `query`. Controlled clients can opt in through
`Request::decode_with_options` with options built using
`RequestOptions::builder().allow_registered_names(true).build()`.
The extension looks up a compiled operation by its exact registered name.
Standard requests supply `query` and use `operationName` only to select an
operation within that document. Direct Rust registered-name lookup is independent
of this HTTP policy.

| Runtime setting | Contract |
| --- | --- |
| Cargo `interpreter` feature | Makes preparation available; doesn't enable it for a resolver. |
| `.runtime_documents(true)` | Accepts formatting variants and arbitrary documents. Requires generated runtime dispatch. |
| `.capacity(n)` | Bounds successful cached entries; default `1024`, `0` disables caching. |
| `.error_disclosure(ErrorDisclosure::Detailed)` | Includes schema names and expected types in validation messages. Default is `Redacted`. |

`.build()` rejects runtime documents when dispatch wasn't generated. Its error
names `.runtime_dispatch(true)` and `build.rs`. Direct uses of disabled
`schema::dynamic` entry points also produce a compiler note with that setting;
add it to the compiler builder and rebuild the schema crate.
Disclosure is independent of introspection. Both modes retain locations and
omit suggestions, schema excerpts, and terminal formatting. See
[validation disclosure](http.md#validation-error-disclosure).

`Resolved::execute` uses the generated `gqlift::schema::Executable` contract
to bind, execute, and encode while application context and loaders remain
borrowed.

## Document matching and plan caching

Exact registered documents bypass parsing, preparation limits, and the cache,
even with an interpreter. Other text uses a local cache keyed by the SHA-256 of
the original document and selected operation name. On a miss, the entire
document is checked against preparation limits, parsed, and validated. The
selected operation and its transitive fragments are printed canonically and
matched against the immutable compiled registry. A match dispatches to generated
code; a miss prepares a dynamic plan. Variables are bound afresh on every request.

Without an interpreter, document rejection also bypasses the cache.
With an interpreter, a zero-capacity resolver skips hashing, cache locks,
and counters, and prepares directly. Applications never pair registry and
interpreter metadata themselves.

The cache bounds successful entries, evicts in insertion order, and retains no
request context, variables, loader cache, response data, or failures. Parsing and
execution happen outside its mutex. Concurrent misses may duplicate preparation;
eviction does not invalidate an active request's shared plan. Scope a resolver to
one schema version. The resolver does not implement APQ or distributed caching.

Normalization preserves operation names, aliases, argument order, field order,
directives, and literal values. It removes formatting/comments/insignificant
commas and sorts reachable fragment definitions by name. It does not expand
fragments or identify all semantically equivalent documents.

Dynamic plans retain locations from the exact submitted text. Registered
execution currently omits error locations, including when selected by document
matching. Messages, extensions, response paths, and completion are preserved.

## HTTP envelopes and negotiation

`http::Request` retains variable values as borrowed `serde_json::value::RawValue`
slices instead of building a JSON DOM.
Valid request envelopes are decoded in one pass after UTF-8 validation. If envelope
decoding fails, a second JSON validation pass distinguishes invalid JSON (400)
from malformed fields (422), including syntax errors after an invalid field.
The parser-independent `gqlift::input::VariableValues` interface decodes only the
variables declared by the operation, directly into the coercion vocabulary.
Unescaped variable keys and input strings borrow the request body; escaped text
is decoded into owned strings. The existing
`serde_json::Value` input API remains supported by the same interface.

`http::get_envelope` normalizes form-encoded GET parameters into an owned envelope.
Use `http::Request::resolve_get_with_options` to reject selected mutations with
405 before binding or execution.

`http::MediaType` validates JSON content types, negotiates `Accept`, and
encodes request errors. It selects status from execution metadata without
parsing the response body.

| Outcome | HTTP behavior |
| --- | --- |
| Success without field errors | `200` for either supported JSON media type. |
| Field errors, including `data: null` | `294` for `application/graphql-response+json`; `200` for `application/json`. Always `no-store`. |
| Invalid JSON or GraphQL syntax | `400`. |
| Invalid envelope, document, selection, or variables | `422`. |
| Any non-2xx response | Uses `application/graphql-response+json`. |

Content types include `charset=utf-8`. Adapters supply method and body limits,
timeouts, resource construction, and the listener. For the full status catalog,
see [HTTP status codes](http.md#http-status-codes).

## Streaming execution

Registered and runtime subscriptions use a generated `gqlift::subscription::Executable`
bridge, exposed through `Resolved::subscribe`. It binds variables inside the
execution future, constructs setup resources, drops setup loaders after opening
the source, and creates fresh resources per event. An async callback accepts owned
`EncodedResponse` values and returns `ControlFlow::Continue(())` to keep streaming
or `Break(())` to unsubscribe. Awaiting that callback applies backpressure. Dropping
the execution future cancels setup, event work, and the source. This API adds no
server runtime or background tasks and preserves borrowed variables and context.

| Streaming API or policy | Behavior |
| --- | --- |
| `sse::for_post` | Negotiates SSE and validates JSON content type. |
| `streaming::subscription_error`, also exported by `sse` | Encodes public error details without private causes. |
| `.runtime_subscriptions(true)` | Allows unregistered subscriptions in addition to query interpretation. |
| `Resolved::subscribe_with_options` | Applies fresh budgets per event and timeouts to setup and event execution. |

Without the subscription opt-in, unregistered documents fail before setup with
`runtime_subscriptions_disabled` and aren't cached. Registered matches still
work. Runtime plans dispatch scalar, list, interface, and union roots.

Budget exhaustion produces an event error and leaves the source available.
Setup or event timeout terminates the stream. Idle waits and total lifetime
remain application-controlled.

The runtime-independent `ws` module handles protocol messages, initialization,
and operation IDs. Axum adds sockets, authentication callbacks, bounded output,
heartbeats, and cancellation. See the [transport reference](http.md).

## Errors, limits, and introspection

GraphQL syntax failures use `extensions.code = "document_parse"`; validation and
operation-selection failures use `"invalid_operation"`.
Preparation-limit failures use HTTP 422 and `extensions.code = "query_limit"`.
Configure `.limits(gqlift::interpreter::Limits::builder()...build())` on the
resolver builder. Limits bound submitted bytes, tokens, expanded field depth,
selection visits, and concrete plan entries before resolvers run. Alias fields
count like other fields, and skipped selections remain part of the budget.
Formatting variants of compiled documents still undergo these checks before
registry matching. See the [limit reference](http.md#query-preparation-limits)
for defaults and the distinction from execution cost.

The response encoder writes bytes and returns
`gqlift::operation::ExecutionResult`. Generated execution and `Resolved::execute`
carry that metadata to adapters, which pass its `status` to `MediaType::success`.
HTTP status selection never parses the response body.

Variable-coercion errors retain the public codec explanation and diagnostic code.
When an input location is available, `extensions.inputPath` identifies the variable
followed by nested input-field names and list indices, for example
`["filter", "limits", 1]`. This location is distinct from an execution error's
response-field `path`.

Schema introspection is enabled by default in generated runtime dispatch and
exposes unreachable types too. Applications can set `.introspection(false)` on
their `gqlift_build::Compiler` to omit the introspection graph and dispatch fields
and reject runtime schema introspection. `__typename` stays available.
Both `.introspection(false)` and a `Schema::allow_introspection` hook returning
`false` reject introspection requests with HTTP 403, code
`introspection_disabled`, and message
`"Schema introspection is disabled for this request."`.

See the [JSON comparison probes](../../bench/json/README.md) for implementation
measurements of variable decoding and response writing.

## Response policy

Execution results carry `status` and owned `cache_policy` and `vary` snapshots.
Application contexts contain request data and loaders only. Generated storage
owns and resets response-policy accumulation for each execution. Framework
adapters can join route and identity constraints through
`RequestOptions::constrain_response(headers, &mut result)` after execution.
HTTP adapters merge `vary` with endpoint, application, and transport dependencies.
See [Response customization](responses.md) for the available controls and how
execution policy, response contracts, and middleware compose.
