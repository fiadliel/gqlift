# People example

This example combines domain models, batched reads, tenant context, mutations,
subscriptions, and GraphQL and fixed REST endpoints in one application. Its
in-memory directory lets you inspect these features without a database.

To learn the concepts one at a time, follow the
[tutorial sequence](../../docs/README.md#tutorials). This README describes the
complete example's implementation and execution modes.

Use Rust 1.100 or newer and run commands from the repository root. Choose the
execution mode you want to inspect.

## 1. Run a query

The CLI accepts a JSON variables object and writes a GraphQL response:

```sh
cargo run -p gqlift-example-people -- '{"ids":["1","2"],"prefix":"Dr. "}'
```

```json
{"data":{"people":[{"id":"1","name":"Dr. Ada","status":"ACTIVE"},{"id":"2","name":"Dr. Grace","status":"ACTIVE"}]}}
```

The registered query uses `note @include(if: $withNote)`. Add `"withNote": true`
to include `note` after `status`; the default is false. Excluded fields do not run
their resolvers or appear in the response. The CLI executes registered operations.
The build script enables runtime dispatch independently of Cargo features, so the
same bindings support the optional HTTP server. Each CLI invocation creates a
fresh directory; use the [HTTP server](#http-server) to keep changes between requests.

## 2. Follow a read from schema to backend

| File | What to learn |
| --- | --- |
| [Cargo.toml](Cargo.toml) | Runtime dependencies, build dependency, and optional HTTP features |
| [schema.graphql](schema.graphql) | Query fields, PeoplePage, Person, enum, and mutation input types |
| [operations.graphql](operations.graphql) | Registered queries and mutations with variables and defaults |
| [build.rs](build.rs) | Compile the schema and operations, with dynamic dispatch available for HTTP |
| [src/lib.rs](src/lib.rs) | Application models, loader source, resolver implementations, and CLI execution |
| [src/directory.rs](src/directory.rs) | Tenant-scoped browsing, filters, ID cursors, and page resolvers |
| [src/server.rs](src/server.rs) | Axum state, per-request context/loaders, operation lookup, and response handling |

For the first read, follow `run_cli` → `render` → `people::run` →
`people::execute` → `Api::resolve_people` → `Directory::fetch` in `src/lib.rs`.
`Schema` maps `ModelPerson` to `Loaded<Person>`, a handle that keeps a fetched
record alive so child resolvers can borrow its fields. The ordinary `Person`
record implements no GraphQL traits.

The root resolver queues the requested IDs with `Loader::load_ref` and uses
`gqlift_loader::try_rows` to await them together. The execution driver calls
`Directory::fetch` with the queued keys as a batch. Awaiting each load in a
sequential loop would prevent that coalescing. The driver passes `cx.request` to
the source, which filters records using `request.tenant`; missing or inaccessible
IDs become field errors.

Try an overlapping list of IDs:

```sh
cargo run -p gqlift-example-people -- '{"ids":["1","2","1"],"prefix":""}'
```

The result keeps all three positions in order; the request-local loader fetches
each unique ID once. Then try `'{"ids":["3"]}'`: this record belongs to another
tenant and returns a `missing_record` error. Inspect `Directory::fetch` to replace
the in-memory lookup with your backend's batch read while retaining tenant
filtering.

### Browse without knowing IDs

The registered `PeopleDirectory` query lists the current tenant's people in
lexicographic ID order. Fetch one record and then pass its `endCursor` to the
next request:

```sh
cargo run -p gqlift-example-people -- directory '{"first":1}'
```

```json
{"data":{"directory":{"nodes":[{"id":"1","name":"Ada","status":"ACTIVE"}],"endCursor":"1","hasNextPage":true}}}
```

```sh
cargo run -p gqlift-example-people -- directory '{"first":1,"after":"1"}'
```

```json
{"data":{"directory":{"nodes":[{"id":"2","name":"Grace","status":"ACTIVE"}],"endCursor":"2","hasNextPage":false}}}
```

Filter by a name substring, status, or both:

```sh
cargo run -p gqlift-example-people -- directory '{"search":"gra","status":"ACTIVE"}'
```

`search` compares Unicode-lowercased strings; it does not remove accents. Filters
apply before pagination. The default page size is 20; values outside 1–100
return a `directory_page_size` field error. Omitted or null `after`, `search`,
and `status` mean no cursor or filter. Their explicit `null` defaults in the SDL
give resolvers `Option` arguments, while patch inputs retain three-state `Input`.

The [directory implementation](src/directory.rs) selects IDs under the tenant
scope, then loads selected records together through the request-local loader.
`PeoplePage` is another ordinary model associated through `Schema::ModelPeoplePage`.
ID cursors keep ordering stable when names change. An empty page has a null
`endCursor`. Pages and node reads reflect current state; pagination does not
retain a snapshot across requests. A real backend should perform the filtering,
ordering, and page limit in its database query.

The HTTP server accepts the registered `PeopleDirectory` operation or an arbitrary
selection such as `{ directory(search: "gra") { nodes { id name } hasNextPage } }`.
Each request gets fresh loaders, so subsequent reads see mutations.

## 3. Add writes and patch inputs

Run the registered rename mutation with:

```sh
cargo run -p gqlift-example-people -- rename-person '{"id":"1","name":"Augusta"}'
```

```json
{"data":{"renamePerson":{"id":"1","name":"Augusta","status":"ACTIVE"}}}
```

Set the person's status with a generated enum input:

```sh
cargo run -p gqlift-example-people -- set-person-status '{"id":"1","status":"ARCHIVED"}'
```

```json
{"data":{"setPersonStatus":{"id":"1","name":"Ada","status":"ARCHIVED"}}}
```

Update several fields with one input object:

```sh
cargo run -p gqlift-example-people -- update-person '{"input":{"id":"1","status":"ARCHIVED","note":null}}'
```

```json
{"data":{"updatePerson":{"id":"1","name":"Ada","status":"ARCHIVED","note":null}}}
```

`UpdatePersonInput::builder().id("1").build()` requires its ID at compile time.
Optional patch fields retain `Input::Missing`, `Input::Null`, or `Input::Value`;
omit their setters to leave them missing. Pass the patch to
`update_person::Variables::builder().input(patch).build()`. Bon is supplied through
`gqlift`, so this application has no direct Bon dependency.
The resolver borrows `schema::inputs::values::UpdatePersonInput` through
`cx.args.input`. An omitted patch field leaves its record value unchanged;
explicit null clears `note`. Name and status are required in the stored record,
so explicitly clearing either produces a field error before the write. The resolver
uses `Input::reject_null(|| error)` to convert those fields to `Result<Option<T>, E>`:
omission becomes `None`, a value becomes `Some(value)`, and null constructs the error.

The native binder accepts `schema::enums::PersonStatus::Archived`. The application
stores backend status text, parses it with `str::parse`, and writes typed values
using `as_str()`. Unknown backend values become field errors with the parse cause
retained for diagnostics. No Serde implementation is needed on the model or enum.
Wire names retain the SDL spelling, while Rust variants use UpperCamelCase.
`PersonStatus::ALL` lists every variant; `Display` and `TryFrom<&str>` use the same
exact names.

`renamePerson` updates the tenant's directory record, invalidates its loader key,
and reloads it.
`updatePerson` applies its patch under one directory lock and follows the same
cache invalidation contract. Reads and writes use `cx.loaders.source`, the backend
selected when constructing request context. Ordinary requests clone the shared
`api.directory`; the compound endpoint supplies an isolated transaction directory.
Previously returned records retain their original values and can be encoded
after a write.

## 4. Adapt the resolver contracts

Start with [Cargo.toml](Cargo.toml), [build.rs](build.rs), the
[schema](schema.graphql), and the [registered query](operations.graphql).
The build script writes bindings to Cargo's output directory. Include those
bindings in a `schema` module, as [lib.rs](src/lib.rs) does.

Implement `schema::Schema` to choose request data, loaders, and model types. Implement
`schema::objects::Query`, `schema::objects::Mutation`,
`schema::objects::Person`, and `schema::objects::PeoplePage` on the API type. The native
`Person` record has no GraphQL traits. Here `ModelPerson` is `Loaded<Person>`:
storage retains the loaded handles so child resolvers can borrow record fields
after the backend batch completes. The separate `gqlift-loader` crate supplies
`Loader`, `Loaded`, `Source`, and `try_rows`, which awaits selected loads together
and propagates a failed load.
`Directory` chooses `ResolverError` as its backend error; `LoadError<ResolverError>`
converts into the resolver error at field boundaries. The operation's driver
serves the directory loader.

Application state has three default roles:

| Location | Role in this example | Typical production data |
| --- | --- | --- |
| `Api` / `&self` | Shared `Directory` service | Database pools, HTTP clients, configuration |
| `Schema::Request` / `cx.request` | Authenticated tenant | Identity, tenant, deadlines, transaction or snapshot |
| `cx.loaders` | Request-local `Loader<Directory>` | Batched reads and cached outcomes for the request |

The caller chooses the lifetimes; these roles are conventions. Each fresh loader
source holds a clone of `api.directory`, sharing the backend through its `Arc`
while keeping the read cache local to the request. HTTP application state retains
the API across requests. The CLI constructs it for its single operation. The
[compound mutation guide](../../docs/how-to/transact-mutations.md) shows how the
application supplies a transaction source and commits after successful encoding.

Import the field modules with `use schema::objects::{mutation, person, query};`.
Resolvers receive plain per-field inputs such as
`person::Name<'a, Self>` or `mutation::UpdatePerson<'a, Self>`, with `cx.parent`, `cx.args`,
`cx.request`, and `cx.loaders`. Root fields have `()` parents. Adding arguments
changes `cx.args` without changing the resolver's signature. The `id` resolver
uses `person::fields!(id, note)` to borrow the matching model members;
`name` remains a custom method because it handles arguments. For direct resolver
tests, construct arguments with `person::args::Name::new(...)`.

Generated argument fields show their borrowing types in rustdoc. A scalar text
argument such as the defaulted `prefix` uses `Option<&str>`: omission receives
the default and explicit null becomes `None`. The list argument `ids` is a slice
of `Cow<str>` items. `load_ref(id.as_ref())` looks up each borrowed ID and only
creates an owned string key when needed by the loader.

The CLI uses the one-call request path:

```rust,ignore
let response = people::run(&api, &context, &variables).await?;
```

This validates variables, owns temporary storage, executes, and returns an owned
response with `body`, `status`, and `cache_policy`. Use `run_into` to append JSON
to a reusable output buffer. Input and encoding failures return `gqlift::operation::Error`;
resolver errors appear in the GraphQL response. For reusable storage or direct
response inspection, use the explicit steps:

```rust,ignore
use schema::operations::people;

let inputs = people::decode(&variables)?;
let mut storage = people::Storage::default();
let response = people::execute(
    &api,
    &ResolverContext::new(&request, &loaders),
    &inputs,
    &mut storage,
).await;
response.encode_into(&mut output)?;
```

Keep variables, inputs, context, loaders, and storage alive until encoding ends.
After dropping the response, reuse storage for another execution. Reset retained
models with `storage.reset()` when returning storage to a pool. The loader's cache
belongs to this request and its tenant. Selecting ID `3`, which belongs to another
tenant, returns a `missing_record` field error.

Use `people::bind(people::Variables::builder().ids(ids).build())` for typed native
inputs. Required fields use plain values; nullable and defaulted fields preserve
`Input::Missing`, `Input::Null`, or `Input::Value` until binding applies defaults.
Both binding paths support reusing operation storage.

Generate the API documentation from the workspace root:

```sh
cargo doc -p gqlift-example-people --no-deps
```

Start at `target/doc/gqlift_example_people/schema/operations/people/index.html`.
It documents `run`, `decode`, `bind`, `execute`, `Variables`, `Inputs`, `Storage`, and
`Data`. Resolver signatures are under `schema/objects/`.

## HTTP server

Start the Axum example:

```sh
cargo run -p gqlift-example-people --features server --example server
```

It listens on `127.0.0.1:3000`; set `GQLIFT_ADDR` to change the address. `/graphql`
accepts query-only GET/HEAD and JSON POST requests. The in-memory directory is shared across
requests, so writes remain visible until the server restarts. Each request gets
fresh loader caches. This example supplies the fixed `demo` tenant; applications
should construct the tenant identity from their authentication layer.

This controlled demo explicitly enables name-only requests with the
`RouteOptions` builder's `.allow_registered_names(true)`, attached through an
Axum `Extension`. The adapter requires `query` by default. Send a compiled
operation by its exact GraphQL name, without query text:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"operationName":"People","variables":{"ids":["1","2"],"prefix":""}}'
```

Execute an arbitrary dynamic query with the same resolvers:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"query Names($ids: [ID!]!) { people(ids: $ids) { id name(prefix: \"\") } }","variables":{"ids":["1"]}}'
```

Change a name, then repeat either read to see the updated state:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"operationName":"RenamePerson","variables":{"id":"1","name":"Augusta"}}'
```

When query text is supplied, `operationName` selects within that document.
Supplying `operationName` without `query` is a non-standard registered-operation
extension to GraphQL-over-HTTP; it looks up the registered operation directly.
Unknown registered names fail instead of falling back to a dynamic operation.
Variables may be omitted or null to supply an empty object, and all declared
variables are coerced before resolvers start.

The [generic server layer](../../crates/gqlift-server/README.md) hashes exact query
text and operation selection. On a cache miss it validates the entire document,
normalizes the selected operation and reachable fragments, and dispatches to
precompiled code when they match a registered operation. Otherwise it prepares a
dynamic plan. Identical text subsequently needs hashing and lookup only.
The server keeps up to 1,024 successful entries with insertion-order eviction.
Plans and compiled entries are shared; results, variables, and loader caches are
request-local. Dynamic errors retain submitted document locations. Compiled
errors currently omit locations, even when matched from supplied text.

The HTTP adapter uses borrowed serde_json raw values for the envelope and
variables, then binds through the parser-independent input interface. Response strings use
`json-escape-simd`; numeric values use direct formatting. No serde_json DOM is
built on this HTTP path.

The endpoint uses [`gqlift-axum`](../../crates/gqlift-axum/README.md)'s
`GraphqlRequest` extractor and constructs the application's context and loaders
in an ordinary Axum handler. Applications can obtain request context from Axum
state, custom extractors, and HTTP extensions; field and record authorization
belongs in resolvers. There is no framework authentication model.
Runtime interpretation is enabled explicitly with the resolver builder's
`.runtime_documents(true)` setter. Omitting it keeps an endpoint
limited to exact registered documents even when interpreter support is compiled in.
The name-only request option is independent of this setter.

The example sets `.error_disclosure(ErrorDisclosure::Detailed)` so validation
errors explain mistyped fields and incorrect argument types. For production,
omit this setting to use the default redacted messages.

The example enforces a 64 KiB body limit and a 10-second asynchronous execution
timeout configured by the router's Bon-built `RouteOptions`. Handlers
call `request.execute(...)`; the adapter owns cancellation and timeout errors.
The asynchronous timeout cannot preempt synchronous parsing/preparation.
Interpreter preparation limits are enabled. The shared `RouteOptions` sets
10,000 resolver calls and 100,000 returned list items per execution, plus a
private-only cache floor without granting a lifetime. It supports
`application/graphql-response+json` responses and `application/json` for 2xx
responses. Response content types include `charset=utf-8`. Resolver errors retain
partial data, including `data: null`, and use HTTP 294 with
`application/graphql-response+json` or HTTP 200 with `application/json`. Both use
no-store. Request failures retain non-2xx statuses. These policies apply to the
JSON route. The separate SSE route is described below. APQ, batching, and uploads
are not implemented in this server.

Schema introspection is enabled by default and exposes all schema types, including
unreachable types. Set `.introspection(false)` on the `Compiler` builder in
`build.rs` and rebuild to disable it. It is available through ordinary query documents:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ __schema { queryType { name } } __type(name: \"Person\") { fields { name } } }"}'
```

Introspection and application fields can share a query and use the same document
cache, variable binding, and response encoding.

## GraphQL and fixed endpoints

Follow [Expose compiled operations as REST endpoints](../../docs/how-to/expose-rest-endpoints.md) for one
runnable sequence: read a page, create a person, patch omitted and null fields,
read back through GraphQL, and inspect domain errors and OpenAPI.

The same server serves these routes:

| Route | Method | Operation and result |
| --- | --- | --- |
| `/graphql` | GET, HEAD, POST | Registered or runtime operations in a GraphQL envelope. |
| `/graphql/stream` | POST | GraphQL-over-SSE. |
| `/people` | GET, HEAD | `PeopleDirectory`, projected to its page object. |
| `/people` | POST | `CreatePerson`, projected to a person object, with 201 and a `Location` header. |
| `/people/{id}` | GET, HEAD | `GetPerson`, including its nullable note. |
| `/people/{id}` | PATCH | `PatchPerson`, preserving omitted fields and clearing a null note. |
| `/people/{id}/rename` | POST | `RenamePerson`, retained as a small action endpoint. |
| `/people/{id}/rename-and-set-status` | POST | Two mutation roots in an application-owned transaction. |
| `/openapi.json` | GET, HEAD | OpenAPI 3.1 descriptions of the fixed endpoints. |

[`build.rs`](build.rs) declares each operation's method, response alternatives, path, bindings, and
projection together. The declarations generate constructors such as
`get_person::endpoints::by_id()` and `patch_person::endpoints::patch()`. GET
variables are bound to path/query inputs; unmapped POST/PATCH variables become
same-named JSON body properties. The compiler validates the method, variable
names, path placeholders, and unconditional root projection.

[`src/server/endpoints.rs`](src/server/endpoints.rs) configures one
`EndpointHandler`: its API accessor borrows the shared service, and its context
factory calls `Application::context(parts)` to create request data and fresh
loaders. Ordinary generated endpoints are registered with
`routes.route_with(endpoint, &handler).call()?`. The operation type is inferred;
there is no per-operation execution wrapper or repeated method declaration.
Creation uses the same automatic handler. Its build declaration,
`Response::json(201).location("/people/{id}")`, fills `Location` from the
projected person's returned ID and escapes it as one URI path segment. The
runtime status and required OpenAPI header come from this declaration; the
handler doesn't parse response JSON. The compound mutation uses its own handler
to finalize a transaction after execution and encoding.

The registry attaches the typed endpoint and the same `RouteOptions` used to
produce error metadata. It supplies method filtering and combined `Allow`
headers, and encodes `/openapi.json` once. The two methods on `/people` share
`Allow: GET, HEAD, POST`; `/people/{id}` accepts GET, HEAD, and PATCH.

[`src/server.rs`](src/server.rs) shares the API, execution options, and context
construction with GraphQL and SSE. External authentication middleware can insert
its verified identity into HTTP extensions; request context carries it to the
resolvers and loader source. The local demo uses `Tenant("demo")` as its fallback.
No client header chooses a tenant. Authentication remains in the application's
existing system; the tenant-scoped backend handles record access.

`PatchPerson` supplies nullable variables to `UpdatePersonInput`: missing values
remain missing inside the input object. The resolver leaves omitted values
unchanged, clears an explicit null note, and rejects null name/status before
writing. Creation accepts a caller-supplied tenant-local ID, sets ACTIVE status,
and starts with a null note. Mutations reload affected loader keys before
returning, and subsequent requests see the writes through either transport.

GraphQL preserves partial results and field errors with HTTP 294 for GraphQL
response JSON, or HTTP 200 for legacy JSON. Fixed
endpoints return successful projected JSON or RFC 9457 problems. The example's
shared `EndpointErrorPolicy` maps missing/inaccessible records to 404, duplicate
IDs to 409, and invalid page sizes or person inputs to 422. The same definitions
produce OpenAPI error responses. Generic server errors hide private causes;
`EndpointError::kind()` retains those diagnostics for application logging.

Endpoint constructors are generated only with the example's `server` feature,
which enables its optional `gqlift-openapi` dependency. The CLI continues to use
registered GraphQL operations without an HTTP adapter.

## Subscriptions

Run the in-process registered subscription demo:

```sh
cargo run -p gqlift-example-people -- subscribe
```

It opens `PersonChanged`, renames Ada twice, and prints a GraphQL response after
each write. The source publishes record IDs scoped to the subscribing tenant;
the selected `person` resolves through fresh loaders for each event. These are
change notifications: queued events read the current record when processed,
rather than preserving a snapshot of every intermediate write.

The generated runner owns source polling, event execution, and response encoding:

```rust,ignore
let inputs = person_changed::decode(&variables)?;
let mut subscription = {
    let setup_loaders = Loader::new(api.directory.clone());
    person_changed::run(&api, &request, &inputs, &setup_loaders, || async {
        Ok((
            Request { tenant: request.tenant },
            Loader::new(api.directory.clone()),
        ))
    }).await?
};
while let Some(response) = subscription.next().await? {
    // response.body owns the complete JSON bytes; response.status records field errors.
}
```

Keep inputs, API, and the subscription request alive until the runner is dropped.
Query and mutation `run` can decode temporary inputs internally; a subscription
source can borrow its inputs for its entire lifetime, so callers bind and own
them before `run` to avoid a self-referential runner.
The async factory supplies an owned request value and loader set for each event;
construct fresh loaders there to avoid retaining caches across events. The factory
can refresh authorization asynchronously. Its failure ends the subscription.
The runner encodes before dropping event resources and clears execution storage
while preserving capacity. Previously returned bytes remain independent
of subsequent events. `next` is an inherent method and needs no stream extension
trait. `next` is safe to cancel: dropping its future releases attempt-local resources
and retains any received event. The next call retries that event with fresh
resources before polling the source again. Resolver and context-factory side
effects can therefore run more than once; they should tolerate retries. The
retained event is released after a response or terminal failure. Dropping the
runner unregisters its source, including before the first `next` call.

Source resolvers use generated `subscribe_<field>` methods. Their context exposes
arguments and subscription-lived request state; a separate `setup_loaders`
parameter supports batched setup reads. The setup driver serves those loaders
until the resolver returns. The returned source's lifetime is independent of
setup loaders, so it cannot borrow them. The People resolver registers its listener
before awaiting a tenant-scoped record lookup, so writes during the lookup are
queued. Setup failure or cancellation unregisters the listener through its drop
guard. Setup loaders are dropped before the first event in the demo. Source polling uses ordinary
application services directly, without a persistent loader driver.

Events execute one at a time in source order; the runner does not prefetch. A slow
event delays later events on that subscription. Caller polling controls progress;
the application's source queue controls how many notifications can wait.

The [multiplexing harness](examples/multiplexed.rs) exercises connection ownership:

```sh
cargo run -p gqlift-example-people --example multiplexed
```

It uses channels for decoded socket messages and a bounded writer queue. Each
operation is a boxed `Send + 'static` future owning its variables JSON, request,
and bound inputs. The connection keeps these futures in `FuturesUnordered` and
keeps cancellation handles keyed by operation ID. Cancelling one ID drops its
runner while other operations continue. Generation tokens prevent completion of
an old cancelled operation from removing a newly reused ID. Per-operation sends
wait for output capacity before requesting another event. Connection shutdown
drops all operation futures. This is an in-process ownership harness; WebSocket
framing, protocol initialization, and network I/O remain separate integration work.

Sources return `gqlift::subscription::SourceEvent` items:

- `Event(Ok(value))` executes the event normally.
- `Event(Err(error))` encodes a GraphQL field error; later events may still run.
- `Failed(error)` reports a terminal source failure without encoding an event.
- Stream completion (`None`) ends the subscription normally.

Setup errors return `subscription::Error::Input` or `Source`. Runner `next`
returns `Error::Stream`, `Context`, or `Encoding` on terminal failure, releases
its source immediately, and returns `Ok(None)` on subsequent calls. Each example
listener has a bounded queue. An overflowing listener drains queued notifications
and then reports `subscription_lagged` as a terminal source failure. Applications
choose their own queue and overflow policy. The library starts no background task.

The low-level `subscribe` and `execute_event` entry points remain available for
applications managing resources and encoding themselves. `subscribe` takes setup
loaders after the bound inputs (when present). Its source requires
`futures::StreamExt` for `next`; low-level callers must stop on `Failed` and pass
only the result inside `Event` to `execute_event`.

The JSON POST endpoint rejects subscriptions at selection, before variable
coercion, with `subscription_requires_stream`. Invalid envelope parameter shapes
are rejected first. The separate SSE endpoint serves registered subscriptions and
arbitrary runtime subscription documents when an interpreter and
`.runtime_subscriptions(true)` are configured, as in this example.
Runtime selections can use aliases, fragments, and conditional descendants.
SSE uses `RouteOptions::limits` for single-result queries/mutations and each
subscription event and retry. Use `GraphqlSseRequest::with_limits` to override
those limits for one request.

## Subscriptions over HTTP

Start the server as above, then keep this request open in one terminal:

```sh
curl -N http://127.0.0.1:3000/graphql/stream \
  -H 'Content-Type: application/json' \
  -H 'Accept: text/event-stream' \
  --data '{"operationName":"PersonChanged","variables":{"id":"1"}}'
```

Rename the person from a second terminal:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"operationName":"RenamePerson","variables":{"id":"1","name":"Augusta"}}'
```

The streaming terminal receives a `next` event containing a GraphQL JSON response.
Each event loads the latest record with fresh loader caches. Notifications identify
records; they do not retain historical snapshots. Closing curl unregisters the
listener. A slow listener drains its bounded queue, receives `subscription_lagged`,
and completes. The example sends comment heartbeats every 15 seconds and signals
active streams to complete on Ctrl-C.

For a JavaScript client, use `graphql-sse` with `singleConnection: false` and point
it at `/graphql/stream`. Send the registered subscription document from
`operations.graphql` with `operationName: "PersonChanged"` and variables. Ordinary
query documents and arbitrary subscription selections are accepted too; the
example explicitly enables runtime subscriptions on its resolver.
The name-only extension demonstrated by curl is optional and specific to gqlift.

This is GraphQL-over-SSE distinct-connections POST mode. The example listener uses
HTTP/1.1; deploy behind a streaming-capable HTTP/2 or HTTP/3 proxy for browser clients
with multiple subscriptions. Configure proxy buffering and idle timeouts. The
10-second timeout on `/graphql` does not apply to `/graphql/stream`, including
queries and mutations sent there. Applications choose stream lifetime and
event-work budgets. Reconnection starts a fresh source
and provides no replay. See the
[Axum adapter reference](../../docs/reference/axum.md#server-sent-events) for handler
integration, authentication, heartbeats, and shutdown hooks.

## GraphQL over WebSockets

With the People server running, `/graphql/ws` accepts the
`graphql-transport-ws` protocol. Queries, mutations, and subscriptions share a
connection. With Node.js 22 or later, run the JavaScript client from the
repository root:

```sh
cd examples/people/websocket-client
npm install
npm test
```

The script opens a subscription, reads person `1`, renames them, checks the
subscription event, and disconnects. It prints all three results, followed by:

```text
graphql-ws query, mutation, and subscription passed on one socket.
```

Set `GQLIFT_WS_URL` to use another address. Like the HTTP example, this changes the
in-memory demo directory; restart the server to reset it.

The handler uses the trusted HTTP tenant extension or the fixed demo identity.
Connection parameters are not credentials in this demo. Production applications
must validate origins and authenticate their own HTTP handshake and
initialization parameters. Each event gets a fresh loader cache. Ctrl-C signals
connections to cancel work and close. See the
[WebSocket guide](../../docs/how-to/serve-websockets.md) for
integration and connection limits.

## Try a change

Add `displayName: String!` to `Person` in the SDL and select it in `People`.
Implement the generated `resolve_display_name` method on `Api`, reading
`cx.parent.name`. Rebuild and observe the added response field. Then add an
argument to that field and read it through `cx.args` to see how generated
contexts keep resolver signatures stable.

When moving to a real backend, replace the directory's batch read and write
methods, keep loader caches scoped to each request, and invalidate affected keys
after writes. Construct `Request.tenant` from your application's authentication
layer in the HTTP handler.
