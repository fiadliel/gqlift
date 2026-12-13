# Storage and execution costs

Understand how column storage and future layout affect borrowing, allocation,
and execution. Start with the [execution flow](execution.md) for phase boundaries.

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

### Sharing loader wakeups across rows

The driver polls the operation again after a batch publishes. A load can
skip registering a waiter when the active operation's driver ID and waker
both match. A separate consumer needs its own notification even if its waker
matches the one the loader cached before the driver moved to another task.

Generated resolvers use `gqlift::wiring::rows`, which reexports
`gqlift_loader::rows`. It scans groups of up to 16 futures so the children
can share the caller's waker. Interpreted execution uses
`gqlift_loader::rows_unpin` for movable sibling and root futures and
`execution::join_fields` for multi-row field execution with a shared budget.

The [loader regression checks](regressions.md#loader-lifecycle) inspect
waiter registrations. Total allocations also depend on the collector,
cache, queue, and batch sizes. See [Loader architecture](loader.md) for
how the driver handles task migration, invalidation, and cancellation.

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

