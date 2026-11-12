# Engine architecture

This document explains how Gqlift works from build time to HTTP response, why
the engine uses columnar storage and cooperative batching, and what performance
and correctness contracts it maintains. It is written for contributors and
engineers learning the internals for the first time.

For library usage and tutorials, see the [documentation index](../README.md).
For build commands, tests, and a file-by-file code-generator walkthrough, see
the [development guide](README.md).

## Design goals and mental model

Most GraphQL servers work by walking a tree at runtime: for each node in the
response, they box a resolver future, allocate a generic value map, and pass
that tree to a JSON serializer. That model is simple, but it pays for heap
allocations, dynamic dispatch, and data copying on every field and every list
element.

Gqlift takes a different approach built on four ideas:

1. **Generate wiring at build time; keep algorithms in libraries.**
   `gqlift-build` validates your GraphQL SDL and optional registered operations
   at build time, then generates concrete Rust traits, storage types, and
   execution joins. Coercion, scheduling, null propagation, and JSON encoding
   stay in the `gqlift` runtime crate.
2. **Keep application models independent of GraphQL.** Your domain structs
   implement no GraphQL traits. Instead, your API type implements generated
   object resolver traits and maps each GraphQL object to an ordinary Rust
   model type.
3. **Store data in columns, not trees.** Models and field results live in flat
   per-field vectors rather than nested object maps. Descendant resolvers borrow
   slices of parent models directly, and responses borrow strings from those
   models until JSON encoding finishes.
4. **Share one engine across compiled and dynamic queries.** Precompiled
   (*registered*) operations run with zero runtime parser or compiler
   dependencies. Ad-hoc (*interpreted*) queries use the optional `interpreter`
   feature to build a runtime plan. Both paths call the same application
   resolvers and share the same coercion, loader driver, completion, and
   encoding code.

The entire workspace enforces `#![forbid(unsafe_code)]`. Performance is treated
as a measurement task that tracks allocation calls, retained memory, future
layout, execution time, generated source size, binary size, and compilation
time independently.

### Execution vocabulary

The engine uses four terms for processing a field's output:

| Phase | Responsibility |
| --- | --- |
| Resolve | Obtain an application value or resolver error. |
| Publish | Normalize scalar values, store models, and record response topology for descendant execution and response traversal. |
| Complete | Collect field errors and apply GraphQL null propagation through the recorded response topology. |
| Encode | Write the completed response directly to JSON bytes. |

An output **shape** describes scalar or object leaves, list nesting, and
nullability. Its runtime policy governs publication, completion, and encoding.
**Parent cardinality** describes whether a field receives a single parent or
multiple parent rows; repetition can come from those rows as well as from a
list in the field's own output.

### Workspace crates

Gqlift splits build-time code generation, core execution, data loading, and
HTTP transport into focused crates:

| Crate | Responsibility |
| --- | --- |
| `gqlift-frontend` | Shared GraphQL analysis over Apollo Compiler documents: field collection, fragment expansion, directive conditions, concrete type discovery, and operation normalization. |
| `gqlift-build` | Build-time SDL and operation validation plus Rust code generation. Depends on `gqlift-frontend` and Apollo Compiler, not on `gqlift`. |
| `gqlift` | Core runtime: input coercion, output shapes, completion, errors, execution budgets, telemetry macros, direct JSON encoding, and the optional `interpreter` feature. Default features have no dependency on Apollo Compiler or `gqlift-frontend`. |
| `gqlift-loader` | Standalone request-local batching, caching, and cooperative operation driver (`Serve`, `Loader`, `drive_with`, `rows`). Has no dependency on GraphQL types. |
| `gqlift-server` | Operation resolution, normalized document matching, bounded SHA-256 plan cache, and framework-independent HTTP/SSE policy. |
| `gqlift-axum` | Axum extractors, JSON POST/GET handlers, optional GraphQL-over-SSE (`sse`), and fixed-endpoint routing. |
| `gqlift-openapi` | Fixed-operation REST endpoint execution, root projection, strict HTTP parameter binding, and OpenAPI 3.1/3.2 document generation. |
| `gqlift-http-contract` | Shared HTTP method, header, status, and path-template validation used by both `gqlift-build` and `gqlift-openapi`. |

### Three places for application state

Every resolver receives an explicit, copyable field context
(`objects::<object>::<Field><'a, Self>`) that separates state by lifetime:

- **`&self` (the API value):** Long-lived shared services such as database
  pools, HTTP clients, and configuration.
- **`cx.request` (`Schema::Request`):** Per-request identity, tenant,
  transaction, deadline, or optional request allocator.
- **`cx.loaders` (`Schema::Loaders`):** Per-request batched read caches.

`ResolverContext<C, L>` bundles request state and loaders in one owner (or
borrows them via `ResolverContext<&C, &L>`). Execution borrows `&context` and
passes a small `Copy` view into each field context without cloning request
state or caches. `ResolverContext` implements `Default` only when both `C` and
`L` implement `Default`, without imposing `Default` on schema contracts.

## Step-by-step: from schema to JSON bytes

To see how the pieces fit together, follow a single query through every stage
of the system:

```graphql
query GetPeople($ids: [ID!]!) {
  people(ids: $ids) {
    id
    name
    company {
      name
    }
  }
}
```

```text
Build time                                Request time
──────────                                ────────────
schema.graphql ──┐                        HTTP request / native call
                 ▼                                   │
operations.graphql ──► gqlift-build                  ▼
                       (collect → plan → emit)  1. Resolve operation (registry or plan cache)
                             │                       │
                             ▼                       ▼
                       Generated Rust           2. Coerce variables & bind arguments (Inputs)
                       (Schema, objects::*,          │
                        operations::*,               ▼
                        optional dynamic)       3. Drive resolvers & batch loaders (Storage)
                                                     │
                                                     ▼
                                                4. Complete & propagate nulls (if !clean)
                                                     │
                                                     ▼
                                                5. Encode JSON directly to caller Vec<u8>
```

### Step 1: Build-time compilation (`gqlift-build`)

At build time, `gqlift-build` validates your schema SDL and registered
operations using Apollo Compiler. Code generation runs through a three-stage
pipeline:

1. **Collect:** `gqlift-frontend` expands named and inline fragments, merges
   compatible occurrences by response key, and records `@include`/`@skip`
   conditions and occurrence order. `gqlift-build` lowers each selected field
   into a concrete output representation—scalar cell, scalar column, singular
   object, or object column—distinguishing repetition from list output and
   repetition inherited from parent rows. It assigns stable operation-local
   field indices, links children to parents, and classifies each resolver's
   source, telemetry, and lookahead policies.
2. **Plan:** Planning chooses root scheduling (concurrent roots for queries,
   serial roots for mutations, source setup plus event execution for
   subscriptions), decides whether to emit nested futures or flat field tasks,
   and determines authorization guard placement.
3. **Emit:** Emitters produce Rust token streams with `quote` and
   `proc-macro2`, parse them into a syntax tree, and format them with
   `prettyplease`:
   - A shared `Schema` trait holding associated types (`Request`, `Loaders`,
     and `Model<Object>`).
   - One trait per concrete object under `objects` (with `resolve_<field>`
     methods) and an automatic `Resolvers` marker trait for applications that
     implement all reachable object traits.
   - One snake-case module per registered operation under `operations`,
     exposing `Variables`, `Inputs`, `Storage`, `Data`, `bind`, `decode`,
     `execute`, `run` (owned bytes), and `run_into` (caller-owned buffer).
   - Optional schema-wide `dynamic` dispatch (when `.runtime_dispatch(true)` is
     enabled) and optional fixed-endpoint `CONTRACT` metadata (when
     `.operation_contracts(true)` is enabled).

For the `GetPeople` example, `gqlift-build` emits `objects::Query`,
`objects::Person`, `objects::Company`, and `operations::get_people`. The
operation function bounds `Self` only by `Schema` and the object traits that
`GetPeople` actually reaches. Built-in `__typename` and introspection fields
add no object-trait bounds.

#### Atomic output publishing and crate sharding

Both single-file and split-file (`Compiler::split_files(true)`) generation use
the same publisher with a per-output lock and a `<output>.parts` ownership
manifest. Before replacing any file, the publisher records the union of
previous and next part names and staging directories. Unchanged files keep
their existing timestamps (preserving Cargo incremental compilation), changed
parts swap in atomically, obsolete owned parts are removed, and the manifest
commits last. Unknown files and symlinks are never silently deleted.

For very large schemas or operation sets, `Compiler::schema_module(path)`
splits code generation across multiple Cargo crates: a shared *schema-core*
crate compiles the schema traits, objects, inputs, enums, scalars, and
directives once, while independent *shard* crates emit subsets of registered
operations, fixed-endpoint contracts, or `dynamic` dispatch referencing that
schema module. Each shard compiles in parallel across separate `rustc`
processes and carries a build-time schema-fingerprint assertion so mismatched
shards fail to compile.

### Step 2: Request reception and operation resolution

When a request arrives over HTTP (`gqlift-axum` and `gqlift-server`):

1. **Decode the envelope:** The HTTP layer parses the JSON POST body (or GET
   query parameters) into a borrowed envelope and negotiates media types
   (`application/graphql-response+json` or `application/json`). Variable
   payloads stay as borrowed raw JSON slices until binding requests each
   declared variable.
2. **Resolve the operation:** `gqlift_server::Resolver<schema::Definition>`
   maps the request to either a compiled `registered::Operation` or a
   `dynamic::Plan`:
   - **Exact registered document text** matches immediately and bypasses
     parsing, preparation limits, and the plan cache—even when the interpreter
     is enabled.
   - **Registered operation names** (when explicitly enabled via
     `allow_registered_names`) resolve directly from the registry without query
     text or an interpreter.
   - **Unregistered query text** is rejected unless the application enabled all
     three of `.runtime_dispatch(true)`, the `interpreter` Cargo feature, and
     `.runtime_documents(true)`. When enabled, the resolver looks up
     `(SHA-256(document), operation_name)` in a bounded local cache. On a miss,
     it enforces `interpreter::Limits`, validates the full document, normalizes
     the selected operation and reachable fragments, and checks whether the
     normalized text matches a compiled operation. If it matches, execution
     uses compiled dispatch; otherwise the interpreter builds a `dynamic::Plan`
     and caches the resolution.

The plan cache stores only successful structural resolutions—never variables,
authorization decisions, loader state, or response data. Preparation and
execution run outside the cache mutex.

### Step 3: Variable coercion and argument binding

Before any resolver runs, `decode` (for wire JSON) or `bind` (for typed native
`Variables` structs) validates every declared variable and prepares field
arguments:

- **Variable errors stop the request early.** Missing required variables,
  out-of-range integers, non-finite floats, unknown enum symbols, or custom
  scalar failures return an `InputError` with the variable name, nested input
  field path, and list indices. Unknown wire variable keys are ignored on
  ordinary GraphQL endpoints.
- **Arguments bind into request-owned `Inputs`.** Each selected field gets a
  typed argument slot in `Inputs`. Scalar text borrows directly from the raw
  JSON input when unescaped; coerced lists and integer-to-ID conversions
  materialize owned buffers inside `Inputs`. Keeping `Inputs` separate from
  reusable model `Storage` guarantees that request-lifetime borrows never
  survive across storage resets.
- **Argument errors stay on the field.** Following the GraphQL specification,
  an argument coercion error (such as a bad variable value inside an argument
  expression) does not abort the whole request. It is stored in that field's
  argument slot and turned into a `FieldError` only if parent rows actually
  reach that field.
- **Conditional selection resolves during binding.** For operations with
  `@include` or `@skip`, binding evaluates all condition variables (using
  non-null Boolean coercion), picks the first included occurrence of each
  response key, and computes each parent group's response order. Skipped
  subtrees never construct resolver futures.

For `GetPeople`, binding validates `$ids: [ID!]!`, borrows or materializes the
ID list into `Inputs`, and hands a borrowed slice to `Query::resolve_people`.

### Step 4: Execution and cooperative batching

`execute` borrows `&mut Storage` exclusively, splits it into disjoint mutable
destinations (one per selected object field), and hands a lazy operation
factory to `gqlift_loader::drive_with`:

1. **Lazy construction:** `drive_with` constructs the operation future inside
   the driver's own async state machine so a wide unpolled future is never
   copied on the stack during initialization.
2. **Root execution:** `Query::resolve_people` runs and returns
   `Result<Vec<Person>, ResolverError>`.
3. **Publication and freezing:** The engine clears `Storage.people` (keeping
   its heap capacity), moves the returned `Person` models into that contiguous
   `Vec<Person>`, records the list range in a request-local `Column`, and
   freezes `Storage.people` into a shared slice `&[Person]`.
4. **Concurrent descendant scheduling:** Now that `&[Person]` is frozen, the
   children of `people` (`id`, `name`, and `company`) all become runnable at
   once and are joined concurrently:
   - `id` and `name` iterate over `&[Person]` and return borrowed
     `Cow::Borrowed(&cx.parent.name)` strings into their respective
     `ScalarColumn`s.
   - `company` runs for every `Person` in `&[Person]` concurrently via
     `loading::rows`. Each resolver calls `cx.loaders.companies.load(person.company_id)`.
5. **Batched loading:** When every runnable resolver is waiting on a loader,
   `drive_with` polls the loader set's `Serve` future. All queued company IDs
   across all `Person` rows—and across any other concurrent subtrees sharing
   the same loader—coalesce into one `Source::fetch` batch. When the batch
   publishes results, `Progress::published()` increments a revision counter and
   the driver immediately re-polls the operation.
6. **Next level:** Once all `company` calls finish, `Storage.companies` fills
   with the returned `Company` models, freezes into `&[Company]`, and unblocks
   `company.name`.

Notice what does *not* happen: there is no operation-wide depth barrier. If
`GetPeople` also selected an unrelated root field `stats`, `stats` and its
entire subtree progress independently of `people`, while still sharing loader
batches whenever their demands are ready during the same driver poll.

### Step 5: Completion and null propagation

During publication, every `Column` and `ScalarColumn` records a `clean: bool`
flag. A column is clean if it saw no resolver errors, no scalar normalization
failures (such as `NaN` floats), and no `Null` in a non-nullable position.

- **Fast path (no errors):** Generated code combines column flags with
  non-short-circuit `clean &= ...;` statements. When every column is clean,
  `Data::take_errors` skips `Completion` completely—allocating no path stack
  and touching no fields.
- **Error path:** When any column is dirty, `Completion` walks the response in
  deterministic selection and list order. It pushes field keys and list indices
  onto a single reusable traversal stack, snapshots the path into a
  `FieldError` only when recording an error, and propagates required-field
  failures upward until a `Nullable` or `SemanticNonNull` wrapper catches them
  (turning that node into `Node::Null`) or until propagation nulls the root
  `"data"` field. Sibling fields still complete so all errors are collected
  deterministically. `@semanticNonNull` fields use `SemanticNonNull<S>` so
  application resolvers return non-null Rust values (and OpenAPI schemas can
  treat them as non-null) while GraphQL execution still treats the field as a
  nullable error boundary.

### Step 6: Direct JSON encoding

With completion done, `encode_into` walks the completed columns in selection
order and appends UTF-8 JSON bytes directly to a caller-owned `Vec<u8>`:

- String values and response keys use SIMD escaping (`json-escape-simd`).
- Integers use `itoa`; floats use `zmij`.
- Borrowed `Cow::Borrowed(&str)` values point straight into frozen `Storage`
  models, `Inputs`, or `Request` data—no intermediate `serde_json::Value` tree
  is ever built.
- If errors exist, `"errors"` is written with each error's public `message`,
  nonempty `locations` (interpreted path only), `path`, and nonempty
  `extensions`. Private backend `source()` chains are never serialized.

When the response drops, borrows end. `Storage` keeps its allocated model
vectors (and their capacity) until the next `execute` clears them or the caller
explicitly resets or drops `Storage`.

## Why columnar data?

Understanding Gqlift's columnar layout is the key to understanding the rest of
the engine. Consider `GetPeople` returning three `Person` records where person
0 works at Acme, person 1 has `company: null`, and person 2's `company`
resolver returned an error:

```text
Persistent Storage (reused across requests; cleared on next execute)
────────────────────────────────────────────────────────────────────
Storage.people:    [ Person(0), Person(1), Person(2) ]     (Vec<Person>)
Storage.companies: [ Company(0) ]                          (Vec<Company>)

Request-local Columns (created per execution; borrow from Storage & Inputs)
───────────────────────────────────────────────────────────────────────────
people   Column:        rows: [ List(0..3) ]
                        items: [ Value(RowId(0)), Value(RowId(1)), Value(RowId(2)) ]

people.id   ScalarCol:  rows: [ Value("1"), Value("2"), Value("3") ]
people.name ScalarCol:  rows: [ Value("Ada"), Value("Grace"), Value("Linus") ]

people.company Column:  rows: [ Value(RowId(0)), Null, Error(err) ]
                                       │
                                       ▼ (indexes into Storage.companies & child rows)
company.name ScalarCol: rows: [ Value("Acme") ]
```

Every `Column<'a, S>` stores two flat vectors:

- `rows: Vec<Node<S::Leaf>>`: one entry per parent row (`Node::Value`,
  `Node::List(Range<usize>)`, `Node::Null`, or `Node::Error`).
- `items: Vec<Node<S::Leaf>>`: a flat arena for list elements, supporting
  arbitrarily nested lists (`[[Item]]`) with `Range<usize>` spans instead of
  nested `Vec<Vec<...>>` allocations.

Scalar fields with at most one parent (root scalars and scalars under a
singular object) skip `Vec` allocation altogether and use an inline
`ScalarCell<'a>`.

For interfaces and unions, an `Abstract` destination holds one reusable
`Vec<ConcreteModel>` per concrete member type. Publication records an
`ObjectRow { object: usize, index: usize }` tag for each leaf. Descendant
fields for each concrete type borrow only that concrete type's dense slice,
`__typename` reads the concrete identity directly, and completion visits only
the fields applicable to that concrete type.

### Why this layout matters

1. **Zero-copy borrowing across levels.** Once an object column finishes
   resolving, its `Vec<Model>` freezes into `&[Model]`. Every descendant
   resolver borrows directly from that slice and can return
   `Cow::Borrowed(&cx.parent.name)`. Those references remain valid all the way
   through completion and JSON encoding.
2. **Safe capacity reuse without lifetime leaks.** `Storage` owns plain
   `Vec<Model>` buffers with no request lifetime parameter. Clearing them at
   the start of the next execution keeps their heap capacity warm. Request-local
   `Column`s hold all request-lifetime borrows (`'a`) and drop when encoding
   finishes, so the Rust borrow checker statically prevents stale references
   from surviving across requests.
3. **Contiguous iteration and natural batching.** Because all parent models at
   a given selection live in one dense slice, child resolvers iterate linearly
   in memory and enqueue all their loader keys together before the driver
   flushes batches.
4. **Resilient addressing under nulls and errors.** `RowId(usize)` and
   `ObjectRow` decouple response positions from dense storage. In the diagram
   above, `people[1]` is `Null` and `people[2]` is `Error`, yet `Storage.companies`
   stays densely packed and any later valid row still points to its exact index.
   Completion never relies on fragile cursors that drift when an earlier
   subtree fails.
5. **Model-erased response traversal.** After publication, `Column::into_response`
   and `Column::into_scalar_response` strip publication-only `Model` and `Codec`
   type parameters (`Object<M>` → `Object<()>`, `Scalar<C>` → `ScalarLayout`)
   without copying or reallocating `rows` or `items`. Completion and encoding
   routines therefore stay independent of application model types, which lets
   `gqlift-build` share them across operations and reduces monomorphization.

### Tradeoff: per-selection parent barrier

Each selected object field waits for all of its own parent rows to resolve
before publishing and freezing its `Vec<Model>` for its children. This barrier
applies only to that selection's own descendants—never to sibling scalars or
unrelated object subtrees. When parent rows share a batched backend fetch, the
batch already imposes the same wait; keeping publication contiguous preserves
simple slice borrowing and predictable memory reuse.

## Performance techniques and why they exist

Every major optimization in Gqlift targets a specific bottleneck measured in
allocation, future-size, throughput, or compile-time benchmarks.

### Bounded future layout and zero-boxed registered joins

**Problem:** Boxing every resolver future (`Vec<Pin<Box<dyn Future>>>`) adds
heap allocations and dynamic dispatch per field. Conversely, naively nesting
async blocks or large tuples in generated Rust causes exponential future sizes
and hits `rustc` recursion and type-inference limits on wide or deep queries.

**Techniques:**

- **Balanced binary joins:** Generated operations combine sibling futures in a
  balanced tree of `join` combinators rather than a linear chain or a `Vec` of
  boxed futures.
- **Lazy construction in `drive_with`:** Passing a small closure `|| op_future`
  into `drive_with` avoids storing a second unpolled copy of a wide future in
  the driver's initial generator state.
- **Wide root chunking (> 32 root fields):** Parallel queries with more than 32
  root fields split into named balanced helper functions with explicit output
  types and `Send` bounds. This keeps the exact same inline future layout and
  polling order while bounding compiler type inference inside each chunk.
- **Nested vs. flat task layout:** Shallow, narrow subtrees borrow parent
  slices directly inside nested async blocks (`Layout::Nested`). When a
  selection exceeds depth 16 (depth 10 for built-in introspection types) or an
  object group has more than 32 children, planning switches to `Layout::Flat`.
  Flat layout joins a balanced tree of named field tasks that communicate parent
  slices through an inline `ParentRows<'a, M>` cell (`OnceLock<&'a [M]>` +
  `AtomicWaker`—no heap-allocated channel). Rust future nesting stays bounded
  independently of GraphQL depth, allowing registered generation to support
  Apollo's full accepted depth of 128 without raising Rust recursion limits.
- **Shared helpers across operations:**
  - Argument-bearing fields share one private resolver helper per schema field
    across aliases and operations.
  - Flat scalar-cell tasks with a parent share typed execution adapters in
    their object module; conditional adapters specialize on a constant field
    index and check inclusion when polled (computing a boolean upfront
    regressed conditional throughput).
  - Completion and encoding functions are deduplicated across operations when
    their typed signatures and traversal bodies match.

### No-waker loader fast path and bounded `loading::rows`

**Problem:** In `futures_util::future::join_all`, collections larger than 30
futures switch from linear scanning to a per-future waker queue. For 100
concurrent DataLoader demands, plain `join_all` allocates 100 individual wakers
plus the pending queue (101 allocations).

**Techniques:**

- **Driver-bound waker sharing:** `gqlift-loader` binds each `Loader` to the
  active operation driver (`DriverId`). When a load future is polled with the
  driver's own task waker, it stores *no* per-key waker at all—because the
  driver automatically re-polls the operation whenever `Progress::published()`
  advances the revision. Queuing 100 pending demands allocates once (for the
  pending key vector) instead of 101 times.
- **Cold foreign-waker fallback:** If a consumer is polled with a different
  waker (for example, from a spawned task or a wake-filtering combinator), it
  falls back to registering a waiter so correctness never depends on executor
  waker stability.
- **Bounded scanning groups (`loading::rows`):** For unboxed `!Unpin` futures,
  `loading::rows` splits lists into groups of 16—staying below `join_all`'s
  30-future cutoff—so every row shares the driver's waker while preserving row
  order. On the interpreted path, `loading::rows_unpin` scans sibling subtrees
  and roots in a single `Vec<MaybeDone<F>>` with zero group overhead, while
  multi-row dynamic field resolution uses `execution::join_fields` over a
  single `Vec<FieldSlot<F, T>>` with shared budget accounting.
- **Bounded yield loop:** `drive_with` runs up to 32 poll/flush iterations per
  poll before yielding via `cx.waker().wake_by_ref()`, preventing long chains
  of immediately ready batches from starving other tasks on the executor.

For a deeper walkthrough of `gqlift-loader`'s state machine, cache generations,
pending queue, and lifecycle checks, see [Loader architecture](loader.md).

### Clean-column fast path to skip completion

**Problem:** Running `Completion` walks every field and list item while
maintaining a path vector, even when a response has zero errors.

**Technique:** Publication tracks `clean: bool` on every `Column` and
`ScalarColumn` (and `ScalarCell::is_clean` inspects its single node and static
`ScalarLayout` directly without growing the cell). Because guards, argument
decoding, execution budgets, scalar normalization, and response-policy tracking
all run before or during publication, completion has no side effects when
everything succeeded.

Four sites check cleanliness before constructing `Completion`:

- Registered query and subscription `Data::take_errors`
- Registered serial mutation roots
- Dynamic `Data::take_errors`
- Dynamic serial mutation roots

Generated code combines flags with non-short-circuit `clean &= ...;` statements
to avoid branch chains and keep O(1) AST depth on wide operations. Debug builds
verify the invariant on the fast path by running completion into a scratch
buffer and asserting it produces no errors and `root_null == false`.

### Zero-overhead optional features

- **Telemetry macros:** Feature-gated macros in `gqlift` expand directly to the
  inner expression when disabled or when no backend is enabled, preserving
  exact concrete future types without relying on release optimizations.
  Unselected resolver coordinates emit no wrapper at all.
- **Optional request allocators:** Applications that want a custom request
  allocator store a `Sync` allocator in `Schema::Request` (`cx.request`) and
  return arena-borrowed `Cow<'a, str>` scalars. The engine carries no allocator
  type parameter and does not depend on `std::alloc::Allocator`.

### Single-parse custom scalar caching and direct JSON I/O

- **Typed scalar binding columns:** During input binding, each custom scalar
  codec gets a schema-generated typed column. Variable validation parses each
  wire scalar once and stores a binding-local numeric reference; argument
  coercion reuses that reference instead of reparsing. The first value per
  codec lives inline; additional values spill into a growable typed `Vec`. This
  requires no `Any`, no downcasts, and no per-value boxing, and preserves input
  borrows for lifetime-indexed codecs.
- **Direct JSON writing:** Encoding appends directly to `&mut Vec<u8>` using
  `json-escape-simd`, `itoa`, and `zmij`. Error serialization is infallible and
  never requires `serde::Serialize` on application types or extension values.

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

Enabling `Compiler::runtime_dispatch(true)` generates schema-wide `dynamic`
metadata and typed dispatch independently of registered operations. Enabling
the `gqlift/interpreter` feature lets `gqlift::interpreter` validate the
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

Fixed subscriptions use `contract::Subscribe` to bind strict HTTP inputs and run
the existing subscription lifecycle with direct per-event endpoint encoding.
`SubscriptionEvent::Ready` follows source establishment, before source polling;
`Data` contains one successful JSON value, optionally projected at the root.
Owned event failures remain available to endpoint error policies and terminate
the stream without partial GraphQL data. Ordinary GraphQL subscriptions retain
their envelope encoding and nonterminal field-error behavior.

`ResponseBody::Stream(StreamFormat)` declares a sequence of complete results.
The shared HTTP contract accepts subscription GET/POST, rejects finite responses
and per-event HTTP status policies, and currently implements only SSE. A streaming
registration upgrades its OpenAPI document to 3.2.0 and describes parsed SSE
envelopes through `itemSchema`, using `contentSchema` for string-encoded JSON.
Terminal `problem` events use schemas derived from the execution error policy's
problem definitions and code enums, including when HTTP errors use status-only
formatting. The `problem` name avoids EventSource's built-in `error` event.
The Axum body owns the execution future and a bounded rendezvous channel; no task
is spawned. Setup finishes before headers, body consumption gates further event
execution, and dropping the body cancels the runner. Setup timeout and per-event
execution limits reuse route options; stream lifetime remains application-owned.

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

## Regression contracts

Gqlift guards its layout, allocation, and parity guarantees with automated
tests in the workspace suite:

- **Future-size budgets (`tests/codegen/tests/future_sizes.rs`):** Checks
  generated 1-, 50-, and 100-field queries and mutations with both ready and
  suspending resolvers. Every 100-field query stays under 7,168 bytes (and
  serial mutations under 6,144 bytes in debug / 5,120 bytes in release), and
  per-field growth above the one-field baseline stays within 2× response-size
  growth for queries and 1.25× for serial mutations.
- **Loader allocation budget (`crates/gqlift-loader`):** Asserts that queuing
  100 pending demands under a driver task waker performs one allocation (for
  pending keys) rather than 101 allocations.
- **Staggered-subtree batching:** Verifies that concurrent ready subtrees share
  one batch (`[1, 2]` + `[2, 3]` → `[1, 2, 3]`), while delayed subtrees reuse
  cached keys from earlier batches.
- **Depth boundaries:** Opt-in depth tests exercise registered and interpreted
  queries and mutations at depths up to 128 (Apollo's accepted limit) and
  confirm rejection at 129.
- **Registered vs. interpreted parity:** Integration fixtures assert exact
  response byte parity, field order, resolver call counts, loader batches, and
  error behavior (modulo optional interpreted source locations) across scalars,
  lists, inputs, enums, custom scalars, unions/interfaces, conditional
  directives, mutations, subscriptions, and introspection.
- **Generated-source snapshots (`gqlift-build`):** Insta snapshots lock down
  emitted Rust across nested, conditional, wide (> 32 fields), flat, mutation,
  and subscription layouts.

For commands to run these suites and benchmarks, see the
[development guide](README.md#tests).
