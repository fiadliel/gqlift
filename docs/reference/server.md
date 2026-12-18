# Operation resolution and HTTP policy

Look up operation selection, document matching, plan caching, and execution
dispatch. For a runnable example, use the
[server quickstart](../../crates/gqlift-server/README.md).

## Enable runtime queries

Runtime queries let clients supply query text with new selections. Enable the
`interpreter` Cargo feature on `gqlift`, `gqlift-server`, or `gqlift-axum`.
The transport features forward to `gqlift`; enabling it on `gqlift` directly
also makes the parser available to the server.

Cargo dependency metadata tells `Compiler` to generate runtime dispatch. The
same feature makes `gqlift::interpreter::Interpreter` available for direct CLI
use. Server acceptance is a separate, explicit policy: runtime documents and
runtime subscriptions both default to off, regardless of Cargo feature
unification or generated metadata.

To accept runtime queries and mutations, set `.runtime_documents(true)` on the
resolver. To also accept unregistered subscriptions, set
`.runtime_subscriptions(true)` on the same builder.

| Setting | Use |
| --- | --- |
| `Compiler::builder().runtime_dispatch(false)` | Generate compiled operations and schema contracts without runtime dispatch. |
| `Compiler::builder().runtime_dispatch(true)` | Generate dispatch explicitly, including outside a Cargo build script. |
| `Resolver::builder().runtime_documents(true)` | Accept runtime queries and mutations; requires the interpreter and generated dispatch. |
| `Resolver::builder().runtime_subscriptions(true)` | Also accept unregistered subscriptions; runtime documents must be enabled. |

With the default resolver, exact registered documents and registered names
remain available without a runtime parser. Another dependency enabling the
`interpreter` feature doesn't change which documents that resolver accepts.

## Operation lookup

`Resolver::<schema::Definition>::builder().build()?` connects to a generated
schema and builds name and document indexes for its registered operations.
`schema::Definition` supplies metadata and execution dispatch;
`schema::registered::Operation` identifies one actual compiled operation.
By default both indexes include every compiled operation. Use
[`.registered_operations(...)`](../how-to/registered-operations.md#choose-operations-for-each-route)
to supply an iterator of this schema's operation identifiers, such as
`[schema::operations::greet::OPERATION]`. An empty list registers none.
Repeating an identifier has no effect. The generated `Operation::by_name`
lookup and direct Rust calls still see the full compiled set.

The selection applies to registered names, exact documents and normalized
matches. Excluded names return `UnknownOperation`. Excluded documents follow
the same policy as unregistered documents. With runtime documents disabled,
they return `DocumentsDisabled`. Otherwise the interpreter can prepare a dynamic
plan, subject to runtime subscription policy. This setting does not restrict
schema visibility or field access.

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
| Cargo `interpreter` feature | Enables parsing and inferred runtime dispatch; does not change server request policy. |
| `.runtime_documents(bool)` | Defaults to `false`. `true` requires the interpreter and generated runtime dispatch. |
| `.runtime_subscriptions(bool)` | Defaults to `false`; runtime documents must also be enabled. |
| `.capacity(n)` | Bounds successful cached entries; default `1024`, `0` disables caching. |
| `.error_disclosure(ErrorDisclosure::Detailed)` | Includes schema names and expected types in validation messages. Default is `Redacted`. |

`.build()` returns `Error::RuntimeSubscriptionsRequireDocuments` if
`.runtime_subscriptions(true)` is set without `.runtime_documents(true)`.
Registered subscriptions work with both flags off.

`.build()` rejects runtime documents when dispatch wasn't generated. Its error
names `.runtime_dispatch(true)` and `build.rs`. Direct uses of disabled
`schema::dynamic` entry points also produce a compiler note with that setting;
add it to the compiler builder and rebuild the schema crate.
Disclosure is independent of introspection. Both modes retain locations and
omit suggestions, schema excerpts, and terminal formatting. See
[validation disclosure](http.md#validation-error-disclosure).

For queries and mutations, `Resolved::run` returns an owned
`gqlift::operation::EncodedResponse`. Use `Resolved::run_into` to append JSON
to an existing buffer. Both use the generated `gqlift::schema::Executable`
contract and borrow request resources through encoding. Pass `context.with_budget(&budget)` to
either method for budgeted execution. Subscriptions use `Resolved::subscribe`.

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

The cache uses CLOCK to evict successful entries. A new entry starts unmarked.
A hit marks it for a second chance. When the cache is full, a rotating cursor
clears and skips marked entries until it finds an unmarked entry to replace.
Repeated hits before the cursor reaches an entry earn only one second chance.

The cache retains no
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

Use `http::Request::decode(body, media)` to read a complete GraphQL request.
The decoder checks UTF-8, JSON syntax, Unicode escapes, and nesting across the
entire envelope. Invalid JSON returns 400, even if a field has the wrong type
earlier in the document. Malformed fields and duplicate recognized envelope
keys return 422 with GraphQL response media.

For a standalone variables object, use `JsonVariables::parse(text)`.
`variables.raw(name)` returns `Option<&str>` borrowing the original JSON token,
including quotes, escapes, and number spelling. A missing field returns `None`
and an explicit null returns `Some("null")`. If a key repeats, the last value
wins. Keys such as `$serde_json::private::RawValue` remain ordinary object keys.

For a small set of known fields, `JsonVariables::select(text, ["id", "method"])`
returns the borrowed tokens in the requested order without building a map.
The outer `None` means the input could not be parsed as an object. Each field
uses the same missing, null, and duplicate rules as `raw`.

`gqlift::input::VariableValues` decodes individual values on demand. When you
parse standalone variables, call `gqlift_server::validate_json(text.as_bytes())`
first to check Unicode escapes and nesting in ignored and overwritten values.
HTTP and WebSocket decoders already perform these checks.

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
| `.runtime_subscriptions(false)` | Restricts subscriptions to the registry while retaining runtime queries and mutations. |
| `Resolved::subscribe_with_options` | Applies fresh budgets per event and timeouts to setup and event execution. |

With runtime documents enabled and runtime subscriptions disabled (the default),
unregistered subscription documents fail before setup with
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
`gqlift::operation::ExecutionResult`. Generated execution and `Resolved::run_into`
carry that metadata to adapters, which pass its `status` to `MediaType::success`.
HTTP status selection never parses the response body.

Variable-coercion errors retain the public codec explanation and diagnostic code.
When an input location is available, `extensions.inputPath` identifies the variable
followed by nested input-field names and list indices, for example
`["filter", "limits", 1]`. This location is distinct from an execution error's
response-field `path`.

Schema introspection is enabled by default. Gqlift checks
`Schema::allow_introspection` on each execution that requests `__schema`
or `__type`, even when the plan comes from the cache. See
[Schema metadata and introspection](schema-metadata.md) for build settings,
the order of checks, and denial responses.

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
