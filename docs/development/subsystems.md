# Execution modes and shared subsystems

Look up how queries, mutations, subscriptions, and the interpreter use the
shared engine. This page also covers errors, authorization, telemetry, and
fixed endpoints.

## Execution modes

Queries, mutations, subscriptions, and dynamic documents all run on the same
columnar engine, differing only in how roots are scheduled and how selections
are represented.

### Mutations

Mutations execute top-level root fields **serially**, while each root's own
descendant subtree executes **concurrently** with the normal scheduler:

1. Root 0 resolves its mutation field, publishes its model column, resolves all
   descendants concurrently, and runs completion (or takes the clean fast path)
   before Root 1 begins.
2. If Root 0 fails in a nullable position, its error is recorded and Root 1
   still runs. If Root 0 fails in a non-nullable position and propagates to the
   operation root, remaining roots are skipped and their columns stay aborted.
3. One loader driver serves the entire mutation across all serial roots.
   Applications manage cache freshness explicitly via `Loader::invalidate`,
   which retires a key's generation through a shared reference without
   corrupting already-polled consumers or in-flight batches (batches record a
   generation cutoff).
4. Conditional mutations take disjoint model-column borrows from one-use slots
   as roots are reached in the bound selection order.

Serial root execution does not create a database transaction or roll back
completed writes on failure or cancellation; applications own transaction
boundaries. Mutation payloads may return the `Query` root type (represented as
model `()`) to read updated state through existing query resolvers.

### Subscriptions

Subscriptions separate **source setup** from **per-event execution**:

1. **Setup:** A source resolver opens an application-owned stream using
   subscription-lived request state, arguments, and setup-scoped loaders. Setup
   loaders are driven only until setup completes and are then dropped—the
   returned source cannot borrow them.
2. **Event loop:** A shared runtime runner in `wiring::subscription` polls the
   source sequentially (no runner prefetch, no spawned background tasks). For
   each `SourceEvent::Event`, a caller-supplied resource factory creates fresh
   per-event request state and loaders, feeds the root payload into ordinary
   publication, descendant execution, completion, and JSON encoding, and
   returns owned bytes.
3. **Cancellation and retries:** A `DropGuard` resets model storage after every
   event (on success, failure, or cancellation) while preserving capacity. If a
   caller cancels `next()`, the runner releases attempt-local resources but
   retains the received event; the next call retries it with fresh resources
   before polling the source again. Composite event payloads use `Arc<Model>`
   (and dedicated shared-parent variants on dynamic dispatch) so retries never
   require application models to implement `Clone`.
4. **Terminal errors:** `SourceEvent::Event` carries an ordinary field result,
   so field errors do not terminate the stream. `SourceEvent::Failed`, context
   factory errors, and encoding errors release the source immediately and are
   reported once.

Over HTTP, the optional `gqlift-axum/sse` feature serves GraphQL-over-SSE
distinct-connections POST requests by polling the owned execution future
alongside a zero-capacity channel (one sender slot) with no spawned tasks,
supporting Axum keep-alives and explicit shutdown signals.

### Dynamic (interpreted) execution

The `gqlift/interpreter` feature is published through Cargo build metadata
under the versioned `gqlift_0_1` links key. `gqlift-build::Compiler` infers
runtime dispatch from `DEP_GQLIFT_0_1_INTERPRETER`; `gqlift-server` uses the
same capability to enable its parser integration. Cargo tracks changes to
dependency metadata, so consumers don't add `rerun-if-env-changed` for this
Cargo-provided variable. Keep the metadata key and its consumers aligned when
changing the runtime compatibility version. Server acceptance remains an
explicit policy: `runtime_documents` and `runtime_subscriptions` default to
`false`, independently of this capability metadata.

Inferred dispatch generates schema-wide `dynamic` metadata and typed dispatch
independently of registered operations. `gqlift::interpreter` validates the
generated SDL once and prepare arbitrary runtime queries, mutations, and
subscriptions into reusable `dynamic::Plan` values.

Key structural properties of the dynamic path:

- **Preparation limits (`interpreter::Limits`):** Before execution, the
  interpreter bounds document bytes (before copying), lexer tokens, expanded
  selections, selection depth (via an iterative walk that counts aliases,
  skipped fields, and repeated fragment expansions without materializing a
  tree), and concrete plan entries. Exceeding a limit returns `LimitExceeded`
  (HTTP 422 `query_limit`) before any resolver runs.
- **Checked plan boundary (`Plan::builder`):** Alternative parser adapters can
  construct a `Plan` through its validated constructor, which verifies field
  IDs, owners, output shapes, argument counts, variable references, unique
  response keys per concrete owner, acyclic tree structure, and schema
  identity.
- **Typed dispatch without `Any`:** Validated field IDs map to exhaustively
  matched typed route enums separated by output shape and ready/async kind.
  `Parents<'a, A>`, `Destination<'a, A>`, and `Storage<A>` hold concrete Rust
  model types—never `Box<dyn Any>`—while `Column<'a>` is model-erased (no
  `<A: Schema>` parameter): all scalar shapes share one
  `Column::Scalar(ScalarColumn<'a>)` variant, and composite columns deduplicate
  by response topology (`Object_N(usize, Column<'a, ResponseShape>)` /
  `Abstract_N(Column<'a, ResponseShape>)`).
- **Compact row dispatch and dynamic scheduling:** `RowBatch` separates
  admission (`prepare`) from resolution. The generated adapter constructs the
  selected resolver's future for each admitted parent in order before polling
  any row. Groups of up to 24 fields with the same output shape use an enum
  to store their futures. Singletons store their futures directly. If the
  group's future type exceeds 512 bytes, the adapter boxes only the selected
  resolver's future per row, avoiding space for large unselected variants.
  Fields with asynchronous guards also use boxed row futures.
  Multi-row selections pin their slots in a single slice. The initial slot
  reservation accounts for the first admitted row and the remaining resolver
  budget. Results are published in parent order through `Rows<T>` (`One` /
  `Many`). Meta-fields use synchronous `resolve_ready`.
  `dynamic::Storage` holds one typed model-column slot per
  potential plan selection, with empty slots for leaves. Matching slots retain
  capacity across executions, including inactive selections. A request-bound
  position map routes disjoint borrows into execution order using one
  `iter_mut` traversal, without schema-wide iterator captures. Initialization
  and reset follow plan size rather than the number of schema output types.
  Abstract-column payloads are boxed so their concrete-column fanout does not
  inflate every slot. Empty leaf slots still occupy a full enum slot, so wide
  leaf-heavy plans can use more column-storage memory than the former per-type
  layout. Parent tags borrow whole abstract stores, and typed argument payloads
  are boxed, so wide abstract types and large input objects do not enlarge
  every selection's parent tag and argument slot. Concrete parents pass through
  an owner check unchanged; abstract stores project through per-type helpers,
  avoiding one combined match over all parent and owner pairs.
  Dynamic execution boxes field futures and allocates plan-shaped work
  trees. It uses the same [loader driver](loader.md) as registered execution.
  It joins movable futures with `gqlift_loader::rows_unpin` and uses
  `execution::join_fields` for multi-row fields. Both paths share input
  coercion, shape publication, completion, and JSON encoding.

## Cross-cutting subsystems

### Errors and diagnostics

Gqlift separates request-level errors from execution-level field errors and
never leaks private backend causes to clients:

- **`ResolverError`:** Wraps an immutable `Arc` payload containing a public
  message, a format-neutral `ExtensionValue` map (where `extensions.code` is
  the single source of truth for error codes), and an optional private backend
  cause (`source()`). Constructed via Bon builders or SNAFU selectors. Cloning
  shares the `Arc` without copying, so one cached loader failure can appear
  under multiple aliases or list indices cheaply.
- **`FieldError`:** Produced during completion by attaching a response `path`
  and optional `locations` to a `ResolverError`. Interpreted plans retain
  merged occurrence locations counted in Unicode scalar values (converting from
  Apollo's byte columns); registered responses omit locations because no client
  source document is available.
- **`LoadError<E>` (`gqlift-loader`):** Keeps the loader crate independent of
  GraphQL types by distinguishing shared backend errors, missing records,
  driver cancellation (`driver_cancelled`), and wiring misuse
  (`loader_misuse`, such as sharing one loader across two concurrent drivers).
- **`InputError`:** Reports variable and argument coercion failures with nested
  paths and optional structured codec causes. Variable failures abort before
  execution; argument failures convert into `ResolverError` during field
  admission.

### Input types, enums, and custom scalars

- **Registered field arguments:** Operation validation checks variable type
  compatibility. When a present, non-null variable supplies the whole argument,
  [binding](../../crates/gqlift/src/wiring/input/binding.rs) reuses its coerced
  value without walking it again. Directives and selection conditions read
  variables first. The generator counts field argument references, including
  those in lists and objects, and marks the final use in binding order. That
  use moves the value from its slot. Earlier references clone it.
  Omitted and null variables still go through
  argument defaults and nullability checks. List and object expressions that
  contain variables undergo full argument coercion.
- **Enums:** Generate `Copy` Rust enums under `enums` with `ALL`, `as_str`,
  `Display`, `FromStr`, and `TryFrom<&str>`. Coercion follows the GraphQL spec
  by accepting enum symbols and transport strings while rejecting quoted
  GraphQL string literals.
- **Input objects and `OneOf`:** Generate native structs (with Bon builders)
  under `inputs` and validated structs under `inputs::values`. A strongly
  connected components (SCC) pass over singular input-object fields identifies
  recursive cycles and inserts `Box` only on cyclic edges (lists already break
  cycles via `Vec`). Lifetime parameters are emitted only when text is
  reachable in the type graph. Static descriptors break recursive constant
  evaluation via function pointers. `OneOf` input objects generate native and
  validated enums requiring exactly one non-null supplied key.
  [Object coercion](../../crates/gqlift/src/wiring/input/coercion/object.rs)
  reuses complete inputs in declaration order. For up to 16 declared fields,
  a stack index aligns reordered or sparse values. Wider objects and invalid
  names use an ordered map so duplicate keys fail first and the smallest
  unknown key is reported after declared fields have been checked. All three
  paths apply defaults and coerce one field at a time in declaration order,
  stopping at the first field error.
- **Custom scalars:** Registered via `Compiler::builder().scalar(name, codec)`
  implementing `gqlift::scalar::Scalar`. The wire representation supports text,
  64-bit signed/unsigned integers, finite floats, Booleans, and recursive lists
  and ordered objects (including nested nulls) as one opaque leaf. Optional
  schema metadata for OpenAPI lives in the separate `contract::ScalarContract`
  trait.

### Authorization guards, execution budgets, and response policy

For selections that use `execution::admit_selection`, the order matters.

1. With zero parent rows, skip argument errors, authorization, and charging.
2. Report argument errors before running the guard or charging a resolver call.
3. Charge the first row against `max_resolver_calls` before calling the
   guard. If the guard denies access, charge the remaining reached rows
   until the budget stops. List checks charge `max_list_items` when a
   resolver returns a list.
4. On exhaustion, the execution boundary drops pending work. Queries
   discard partial data. Mutations preserve earlier completed roots where
   nullability permits. GraphQL subscriptions start each event attempt with
   a fresh budget, so a failed event can be followed by a successful one.

The generated execution path accepts an optional `ExecutionBudget`.
The encoder checks `max_response_bytes` as it writes. For the scope of
each limit, see [execution budgets and timeouts](../reference/http.md#execution-budgets-and-timeouts)
and [MCP tool result budgets](../reference/mcp.md#tool-result-budgets).

Each execution's `Storage` also owns a `ResponsePolicy` accumulator (reset on
every attempt) that guards and resolvers can constrain. Completed `Response`
and `operation::ExecutionResult` values carry an immutable snapshot of the
final policy; mutations, subscriptions, and failed responses prohibit caching.

### Introspection and schema directives

- **Introspection:** `gqlift-build` emits a flat, indexed immutable metadata
  graph covering the full validated schema (including unreachable and built-in
  types), plus a sorted type-name index for binary-search `__type` lookups.
  Introspection reuses the normal publication, completion, and encoding paths
  without adding application model or resolver requirements. You can disable it
  at build time (`Compiler::builder().introspection(false)`) or gate it per
  request via `Schema::allow_introspection(&self, request)` (denials return
  HTTP 403 without data).
- **Custom schema directives:** Applied directives on schema elements are
  decoded once into a process-wide lazy cache (`directives` metadata) using the
  same input coercion and scalar codecs. Annotated elements own one-time typed
  views; unannotated coordinates share a single empty view. Resolver contexts
  borrow these views on both execution paths.

### Optional telemetry

Telemetry separates **what is instrumented** (`telemetry-operations`,
`telemetry-phases`, `telemetry-resolvers`) from **where spans go**
(`opentelemetry`, `fastrace`). Applications select which resolver coordinates
to instrument at build time; unselected coordinates emit no wrapper. Both
backends share span names, attributes, error classifications, and cancellation
handling through a poll-scoped `in_span` helper whose guards never cross
`.await` points (safe across thread moves). `telemetry::with_options` installs
per-request options and resolver span budgets for all enabled backends.

### Fixed-operation REST endpoints and OpenAPI 3.1/3.2

Both `gqlift-build` and `gqlift-openapi` translate variable types to
[`binding::Shape`](../../crates/gqlift-http-contract/src/binding.rs).
`binding::resolve` applies explicit bindings, infers path parameters and
assigns remaining variables to body properties in declaration order. The
runtime then checks custom scalar text codecs, which require application code.

MCP tool registration uses `OperationSchema::builder` to generate both
schemas from the operation contract. For flat arguments, the same
`ObjectInput` guides schema generation, decoding and error paths.
Both registration methods share the registry insertion logic.

Fixed subscriptions use `contract::Subscribe` to bind strict HTTP inputs and run
the existing subscription lifecycle with direct per-event endpoint encoding.
`SubscriptionEvent::Ready` follows source establishment, before source polling;
`Data` contains one successful JSON value, optionally projected at the root.
Owned event failures remain available to endpoint error policies and terminate
the stream without partial GraphQL data. Ordinary GraphQL subscriptions retain
their envelope encoding and nonterminal field-error behavior.

`ResponseBody::Stream(StreamFormat)` declares complete event results. The HTTP
contract supports subscription GET/POST over SSE and rejects finite responses
or per-event status policies.

Streaming upgrades OpenAPI to 3.2.0. `itemSchema` describes parsed SSE envelopes,
and `contentSchema` describes string-encoded JSON. Terminal `problem` events
share schemas with the execution error policy, including when HTTP errors use
status-only formatting.

The body owns execution without a spawned task. Setup finishes before headers;
body consumption gates events, and disconnect cancels the runner. Route options
bound setup and event work; the application owns total stream lifetime.

With `Compiler::operation_contracts(true)`, Gqlift exposes precompiled
operations as typed HTTP endpoints without altering normal GraphQL execution:

- **Contracts and root projection:** Each eligible operation emits a static
  `CONTRACT` and `ResponseFields` implementation. Root projection validates an
  unconditional root response key once and writes its value directly through
  the shared field encoder, rejecting request errors, null roots, or any field
  errors before writing.
- **Strict HTTP decoding (`decode_endpoint`):** Shares variable descriptors and
  scalar caches with GraphQL `decode`, but enforces JSON arrays at list
  boundaries (disabling GraphQL singleton-to-list coercion for client inputs)
  and rejects undeclared variable keys.
- **Shared HTTP method policy (`gqlift-http-contract`):** `GET`/`HEAD` execute
  queries, `POST` executes queries or mutations, and `PUT`/`PATCH`/`DELETE`
  execute mutations. `gqlift-openapi` owns OpenAPI 3.1 document composition and
  typed `Endpoint<Op>` parameter bindings (path, query, and body), while
  `gqlift-axum` provides `EndpointRouter::route_with` and `EndpointHandler`
  (implementing Axum's handler trait directly and erasing per-operation route
  futures internally so registering many endpoints does not multiply Axum
  handler monomorphizations).

