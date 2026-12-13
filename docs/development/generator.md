# Follow a field through the generator

Use this source tour when changing generated resolver contracts or execution
code. Run commands from the repository root.

Generator names distinguish schema concepts, runtime policies, and emitted Rust.
`output::ParentCardinality` describes single or repeated parent rows. In
`dispatch`, `ResolverGroup` groups invocations that share an output shape,
`DispatchContext` supplies schema inputs, and `ColumnCode` holds enum variants
and match arms. The `parents`, `fields`, `subscriptions`, and `resolvers` modules
return their own `Generated` structures, which `DispatchParts` collects for
`emit::generate`. Runtime `output::Shape` defines publication, completion, and
encoding policy. See the [execution vocabulary](architecture.md#execution-vocabulary)
for the boundaries between those phases.

File-based builds and in-memory generation share
[`generation::Options`](../../crates/gqlift-build/src/generation.rs). Cargo builds
infer runtime dispatch from dependency metadata unless you override it.
In-memory generation leaves runtime dispatch off by default.

After Apollo validates the sources, [schema analysis](../../crates/gqlift-build/src/codegen/analysis.rs)
checks field policies, computes reachable types and fingerprints the schema for
operation shards. [`codegen::generate`](../../crates/gqlift-build/src/codegen.rs)
coordinates that analysis, prepares operations and assembles the generated modules.

To follow a field, use `Read` from the
[`generated_source` fixture](../../crates/gqlift-build/tests/generated_source.rs):

```graphql
query Read($include: Boolean!) {
  value
  item { id child @include(if: $include) { id } }
  items { id name }
}
```

The fixture declares `Query.items: [Item!]!` and
`Item.name(prefix: String = ""): String`. Follow `name` under `items`:

1. **Collect the selection.** `plan::prepare` calls `selection::collect` in
   [`selection.rs`](../../crates/gqlift-build/src/codegen/selection.rs).
   The shared [frontend collector](../../crates/gqlift-frontend/src/collect.rs)
   expands fragments, merges response keys, and retains inclusion conditions and
   occurrence order. Build-time lowering gives `name` an operation-local index, links
   it to the composite `items` selection, and preserves its argument definitions.
   Its scalar output repeats across the parent list's rows. Resolver
   classification records the application resolver and its instrumentation and
   lookahead policies during this collection.
2. **Finish operation policy.** [Planning](../../crates/gqlift-build/src/codegen/plan.rs)
   selects query roots, nested or flat field tasks, and authorization placement.
   This query uses nested tasks. The condition on `child` makes the whole
   operation use optional column slots, including the always-selected `name`.
   `conditional` describes that representation; occurrence guards determine which
   fields are actually included.
3. **Emit the application contract.** The
   [object emitter](../../crates/gqlift-build/src/codegen/objects.rs) produces the
   `Item` resolver trait, the `name` field context, argument views and buffers, and
   the registered resolver helper. These describe the schema field independently
   of each selected occurrence. The
   [input emitter](../../crates/gqlift-build/src/codegen/inputs.rs) also emits the
   operation's variable binding, selected-field order, and argument preparation;
   omitting `prefix` here uses its schema default.
4. **Emit execution and the response.** The
   [operation emitter](../../crates/gqlift-build/src/codegen/operation.rs) emits
   storage for the `items` models and response columns for its scalar children.
   `execution` in `codegen.rs` publishes the parent models before constructing
   child work. The [invocation builder](../../crates/gqlift-build/src/codegen/invocation.rs)
   emits a `name` resolver call for each parent row. Each future carries its
   completed-column layout, so joins, destructuring, and response types agree.
   The [response emitter](../../crates/gqlift-build/src/codegen/response.rs)
   generates completion and encoding traversal through the runtime's output
   policies. The formatted Rust is recorded in the fixture's
   [snapshot](../../crates/gqlift-build/tests/snapshots/generated_source__nested_conditional_query_mutation_and_subscription.snap).

When making a change, start at the boundary responsible for it:

| Change | Start here |
| --- | --- |
| Fragment merging, aliases, inclusion, or response order | Frontend `collect.rs`; build-specific field lowering is in `selection.rs::collect`. |
| Output cardinality or parent borrowing | [`selection.rs`](../../crates/gqlift-build/src/codegen/selection.rs) and [`output.rs`](../../crates/gqlift-build/src/codegen/output.rs). |
| Resolver classification or authorization placement | [`resolution.rs`](../../crates/gqlift-build/src/codegen/resolution.rs), `plan.rs`, and [`guards.rs`](../../crates/gqlift-build/src/codegen/guards.rs). |
| Resolver traits, field contexts, or argument contracts | `objects.rs` and `inputs.rs`. |
| Operation storage, response views, or execution entry points | `operation.rs`; query/mutation module wrappers are in [`operations.rs`](../../crates/gqlift-build/src/codegen/operations.rs), subscription wrappers in [`subscriptions.rs`](../../crates/gqlift-build/src/codegen/subscriptions.rs). |
| Future composition or tuple layout | `codegen.rs::execution`, [`columns.rs`](../../crates/gqlift-build/src/codegen/columns.rs), [`flat.rs`](../../crates/gqlift-build/src/codegen/flat.rs), and [`subtrees.rs`](../../crates/gqlift-build/src/codegen/subtrees.rs). |
| Completion or encoding traversal | [`response.rs`](../../crates/gqlift-build/src/codegen/response.rs); shared algorithms live in [`wiring/output.rs`](../../crates/gqlift/src/wiring/output.rs). |

`plan::Layout` chooses nested or flat tasks. `columns::Layout` describes the
completed-column tree produced by those tasks; it supplies patterns, tuple types,
and field traversal.

Preserve the emission order in `codegen::generate`. Object contexts register
directives before operation emission. Operations intern shared leaf and response
helpers in document order; pending object modules attach their leaf helpers
afterward. Directive generation finishes after all field contexts have registered
their entries. Use the [generated-source snapshots](testing.md#generated-source-snapshots)
to check that a generator refactor preserves emitted Rust.

