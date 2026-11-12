# Operation resolution and HTTP policy

Reference for `gqlift-server` operation lookup, plan caching, borrowed inputs,
and transport-independent execution. For an introduction and a runnable
example, see the [crate README](../../crates/gqlift-server/README.md).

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

Enable the `interpreter` feature and explicitly set
`.runtime_documents(true)` to accept formatting variants and arbitrary
documents. Runtime interpretation is an instance policy: omitting that setter
allows only exact registered documents, even when Cargo feature unification
compiles the interpreter into the application. `.capacity(1024)` controls the
successful plan cache size and is the default. Zero disables caching. The
generator pairs runtime metadata with the definition's dispatch. `.build()`
rejects runtime documents when the schema was generated without runtime dispatch.
Validation messages default to `ErrorDisclosure::Redacted`, which returns a
generic explanation for schema-dependent errors and retains short explanations
for document-only errors, such as undeclared variables or duplicate operation
names. Both forms include query locations. For development or trusted clients,
set `.error_disclosure(gqlift_server::ErrorDisclosure::Detailed)` to include
schema names and expected types. This setting is independent of introspection
access. Both modes omit suggestions, schema excerpts, and terminal formatting;
syntax errors retain their request-specific explanations.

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

`http::MediaType` validates JSON POST media types, negotiates Accept ranges, and
encodes request errors. `application/graphql-response+json` uses HTTP 400 for
invalid JSON or GraphQL syntax, and HTTP 422 for malformed envelopes, document
validation, operation selection, and variable coercion errors. Execution responses
containing both `data` and `errors` use the non-standard HTTP 294 only with
`application/graphql-response+json`, including `data: null`. With `application/json`,
those same execution results use HTTP 200. Successful execution without errors
uses HTTP 200 with either media type. Responses retain `execution_status`, and
`Response::cache_control` forces no-store for request and field errors even when
an adapter copies a query's cache policy onto a legacy 200 response.
Non-2xx responses always use `application/graphql-response+json`. Response content
types include `charset=utf-8`. Framework adapters enforce body limits, allowed
methods, timeouts, and context construction, and transfer encoded bytes into
their response body. Document-enabled schemas support introspection through the
same dynamic dispatch and plan cache. HTTP listeners, request batching, and
multipart uploads are not implemented here.

## Streaming execution

Registered and runtime subscriptions use a generated `gqlift::subscription::Executable`
bridge, exposed through `Resolved::subscribe`. It binds variables inside the
execution future, constructs setup resources, drops setup loaders after opening
the source, and creates fresh resources per event. An async callback accepts owned
`EncodedResponse` values and returns `ControlFlow::Continue(())` to keep streaming
or `Break(())` to unsubscribe. Awaiting that callback applies backpressure. Dropping
the execution future cancels setup, event work, and the source. This API adds no
server runtime or background tasks and preserves borrowed variables and context.

`sse::for_post` shares Accept quality/exclusion handling and JSON content-type
validation with the JSON endpoint. `sse::subscription_error` preserves public
messages and extensions while omitting private backend causes. The Axum adapter
implements GraphQL-over-SSE distinct-connections POST framing and keep-alives.
Runtime subscriptions require `.runtime_subscriptions(true)` on the resolver
builder in addition to an interpreter. The default accepts only registered
subscription documents, including normalized matches; query and mutation
interpretation remains independent. Rejected documents produce
`runtime_subscriptions_disabled` before source setup and aren't cached.
Once enabled, runtime plans dispatch their selected source automatically, including scalar,
list, interface, and union roots. `Resolved::subscribe_with_options` applies fresh
resolver-call, list-item, and response-byte limits to each event (exhaustion produces an event
error and leaves the source available for later events) and optional timeouts to
source setup and per-event execution (a timeout terminates the stream). Idle
waits between source events and overall stream lifetime remain application controlled.
`ws` implements runtime-independent `graphql-transport-ws` message decoding,
raw JSON response framing, initialization state, and operation ID tracking.
The Axum adapter's optional `ws` feature supplies sockets, authentication hooks,
bounded output, concurrent operations, heartbeats, and cancellation. Both transports
share subscription error encoding through `streaming::subscription_error` (also
re-exported by `sse`). SSE reservations/multiplexing remain future work.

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
