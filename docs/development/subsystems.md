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
- **Checked plan boundary (`Plan::new`):** Alternative parser adapters can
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
  shape-independent admission (`prepare`) from a single `async move` future per
  shape (and synchronous `resolve_ready` for meta-fields without allocating an
  async state machine), passes `Rows<T>` (`One` / `Many`) into one
  `publish_rows` path per shape, and uses function-pointer hooks to bound
  monomorphization. `dynamic::Storage` holds one typed model-column slot per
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
  Unlike the registered path's inline joins, dynamic execution boxes field
  futures and allocates plan-shaped work trees, while reusing the exact same
  `loading::drive`, `loading::rows_unpin`, `execution::join_fields`, input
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

Every reached selection passes through `execution::admit_selection` in a fixed
order:

1. **Zero parent rows:** Skip argument errors, authorization, and budget
   charging.
2. **Argument errors:** Report the `InputError` as a `ResolverError` before
   running authorization and without charging resolver calls.
3. **Authorization and budget admission:** Run the field guard while charging
   row 0 against the `ExecutionBudget` (`max_resolver_calls`,
   `max_list_items`). On denial, charge remaining reached rows so denial
   accounting matches normal execution.
4. **Budget exhaustion:** When a limit is exceeded, `ExecutionBudget` records a
   single `execution_limit` error, sets an atomic stop flag, wakes the
   enclosing `QueryBoundary` or mutation-root `Boundary`, and drops pending
   work. Queries discard partial data; mutations preserve earlier completed
   roots where nullability permits; subscriptions get a fresh budget per event
   attempt and leave the source open.

Generated operations pass `Option<&ExecutionBudget>` through a single execution
path rather than monomorphizing separate budgeted and unbudgeted future trees.
That trades a small `Counted` enum wrapper per async field for ~30% faster
compile/incremental builds and smaller binaries; unbudgeted queries and serial
mutation roots still avoid `Boundary` boxing and skip budget atomics and locks.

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

MCP tool registration uses `OperationSchema::for_tool` to generate both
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

