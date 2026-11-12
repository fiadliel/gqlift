# Development guide

These documents are for contributors. Library users should start with the
[documentation index](../README.md) and the
[getting-started tutorial](../tutorials/getting-started.md).

## Documentation structure

- [Architecture](architecture.md) records the implemented engine and regression
  contracts. Keep it current when behavior changes.
- [Loader architecture](loader.md) explains `gqlift-loader` internals: the
  cooperative driver loop, waker sharing, cache generations, and misuse checks.
- [Working notes](../../../gqlift-development-notes/docs/development/notes/README.md)
  contain provisional designs, experiment logs, and scratchpad material. They are
  disposable and do not define library behavior.

Keep user tutorials, how-to guides, reference, and explanation in the
corresponding directories under `docs/`. Follow the
[documentation guide](documentation.md) for structure, style, and validation.
Use example READMEs for source-specific details and rustdoc for public APIs.
Put implementation decisions and contributor workflows here. Put investigation
history, dated benchmark results, and tentative plans in the sibling
`../gqlift-development-notes` checkout. Promote accepted decisions into the
architecture or tests; keep runnable tools and current instructions in `bench/`.

## Build feedback

Choose the smallest package, target, and feature set that covers your change.
Keep that scope, toolchain, profile, `RUSTFLAGS`, and target directory stable
while iterating. Preserve incremental artifacts; use Cargo fingerprint diagnostics
to explain unexpected recompilation before changing settings or cleaning.
Use `cargo check` for type feedback, `cargo test --no-run` for compile-only test
feedback, and name filters to run affected behavior. Run the workspace suite
when you need integration coverage.

The workspace uses these development settings, also inherited by tests:

```toml
[profile.dev]
debug = "line-tables-only"
split-debuginfo = "unpacked"

[profile.full-debug]
inherits = "dev"
debug = "full"
```

Cargo 1.102 (current nightly) defaults to `debug = "line-tables-only"` in the
dev profile after [Cargo #17518](https://github.com/rust-lang/cargo/pull/17518).
We keep the explicit setting for consistent behavior on our minimum Rust 1.100
toolchain. The change leaves `split-debuginfo` platform-specific; `unpacked` was
already the macOS default in our measurements.

The default preserves file and line information for backtraces. Select
`full-debug` when you need local variables and parameters in a debugger:

```sh
cargo test -p gqlift-build --lib
cargo test -p gqlift-build --lib --profile full-debug --no-run
```

The second command builds a debuggable test executable under `target/full-debug`.
The first build of a different profile creates its own artifacts; compare edit
times only after establishing that profile's cache. Normal builds retain Cargo's
unoptimized, incremental development defaults. Release settings are unchanged.
Applications using Gqlift must put these profiles in their own workspace-root
manifest; dependency profile settings do not propagate. See the
[compiler reference](../reference/compiler.md#development-builds).

Applications serving only registered operations can keep the default
`Compiler::runtime_dispatch(false)`. Enable runtime dispatch when you need to
execute interpreted documents.

For large schemas, enable `Compiler::split_files(true)` to help rustc reuse its
incremental cache for unchanged generated files. Use `Compiler::schema_module(path)`
to put schema contracts, registered operations, operation contracts, or dynamic
dispatch in library crates, separate from application models and resolvers.
Cargo can reuse those compiled libraries across application edits. Schema
contract changes can still require recompiling dependent crates. See the
[source layout guidance](../reference/compiler.md#generated-source-layout) and
[CI configuration](../reference/compiler.md#ci-configuration).

See the [compile harness](../../bench/compile/README.md) for reproduction tools.
Dated comparisons, compiler investigations, and rejected layout prototypes live
in the sibling [development archive](../../../gqlift-development-notes/README.md).

## Generator walkthrough

Generator names distinguish schema concepts, runtime policies, and emitted Rust.
`output::ParentCardinality` describes single or repeated parent rows. In
`dispatch`, `ResolverGroup` groups invocations that share an output shape,
`DispatchContext` supplies schema inputs, and `ColumnCode` holds enum variants
and match arms. The `parents`, `fields`, `subscriptions`, and `resolvers` modules
return their own `Generated` structures, which `DispatchParts` collects for
`emit::generate`. Runtime `output::Shape` defines publication, completion, and
encoding policy. See the [execution vocabulary](architecture.md#execution-vocabulary)
for the boundaries between those phases.

Start with `codegen::generate` in
[`codegen.rs`](../../crates/gqlift-build/src/codegen.rs), which coordinates schema
policies, operation preparation, object contracts, and operation emission. Apollo
has already validated the schema and executable document at this boundary.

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
their entries. Use the [generated-source snapshots](#generated-source-snapshots)
to check that a generator refactor preserves emitted Rust.

## Tests

### Test ownership

Put the detailed regression matrix in the suite that owns the behavior. Add
focused integration checks where another layer wires that behavior into an
application or transport.

| Suite | Owns |
| --- | --- |
| [Generated-code integration](../../tests/codegen/README.md) | Typed binding and coercion matrices, native/wire and registered/interpreted parity, generated resolver contracts, and response metadata. |
| [Server tests](../../crates/gqlift-server/tests) | Operation lookup, normalization, cache policy, whole-document validation, and shared HTTP request/response policy. |
| [Adapter tests](../../crates/gqlift-axum/tests) | HTTP extraction, route wiring, negotiation, response framing, and cancellation through the framework adapter. |
| [Examples](../../examples/README.md) and [benchmarks](../../bench/README.md) | Application state, domain errors, expected payloads, and benchmark measurement integrity. |
| [External OpenAPI tests](../../tests/openapi/README.md) | Independent schema validation and generator-specific client types, serialization, and decoding. |

Core runtime, loader, and generator unit tests own their local algorithms and
validation rules. Generated-code integration tests verify those rules through
the compiled public API. Preserve cases that exercise distinct execution paths,
ownership constraints, or cancellation stages, and independent client consumers.

Use named parameter cases when inputs and expected results are the only
differences. Share repeated setup or assertions through small helpers, keeping
scenario-specific expectations visible in each test.

Share declaration data when separate API boundaries enforce the same rules.
For example, the [HTTP response cases](../../tests/support/http_response_cases.rs)
supply status lists and invalid response declarations to build-time and runtime
endpoint tests. Each boundary retains its own construction and error assertions;
response metadata and atomic-registration checks stay with the tests that own
those behaviors.

### Running tests

Run the normal workspace suite with either command:

```sh
cargo nextest run --workspace
cargo test --workspace
```

The `test` and `test:workspace` mise tasks both run workspace Nextest tests.
Depth stress tests are opt-in. Their generated fixtures are omitted from default
builds; enable the integration-test package's feature to compile and run both execution paths:

```sh
cargo test -p gqlift-codegen-tests --features depth-tests --test depth --test interpreted_depth
cargo test -p gqlift-build registered_generation_preserves_apollos_depth_boundary -- --ignored
```

The HTTP benchmark fixture tests require their server features:

```sh
cargo test -p gqlift-bench-http --features server,async-graphql-server --lib
```

They cover registered-name and document dispatch through HTTP, variable binding,
persistent writes with request-local loader caches, media handling, and body limits.
The server crate also has JSON input/writer comparison probes documented in its
[benchmark guide](../../bench/json/README.md).
The opt-in [input-object comparison](../../bench/input-objects/README.md) measures
infallible versus fallible typed conversion, native binding, and JSON-variable
binding, with timing and allocation instrumentation in separate executables.
Generated-code integration tests live in [`tests/codegen`](../../tests/codegen/README.md),
a dedicated workspace package whose build script compiles regression schemas.
Cargo compiles and executes the generated API as part of the test suite.
The future-size regression is a normal integration test in that package. It
generates 1-, 50-, and 100-field queries and mutations unconditionally
and requires no optional features or `--all-targets`. The generated
input fixture in `tests/codegen/tests/inputs.rs` covers variable coercion,
argument ownership, and request-versus-field error behavior in the same suite.
It also compares registered and interpreted execution and exercises runtime-only
query shapes. `tests/codegen/tests/abstracts.rs` compares mixed union/interface
lists, overlapping fragments, concrete columns, and loader batches on both paths.
The directive fixture compares registered and interpreted inclusion, conditional
merging, response order, fragment visitation, abstract rows, skipped loader work,
error locations, empty objects, and serial mutation writes. The HTTP fixture also
compiles a conditional registered query.
The enum fixture checks typed native variables, JSON input, defaults, list
wrappers, exact wire names, mutation results, and binding failures on both paths.
The input-object fixture adds native/wire parity, nested defaults and paths,
recursive types with and without text, object literals containing variables, and
patch mutation semantics. Native compile checks invoke rustc on generated
contracts using existing library artifacts, checking required builders and plain
required fields without a nested Cargo build. The generator unit tests also cover
generation with runtime dispatch disabled.
The introspection fixture checks full-schema metadata against Apollo's independent
executor, including unreachable and built-in types, descriptions, wrappers,
defaults, directives, and deprecations. It compares registered-only, registered,
and interpreted responses, and checks mixed selections and input validation. The
People server exercises introspection through HTTP and the document plan cache.
Nested abstract responses use Insta JSON snapshots. After an intentional response
change, run the affected test with `INSTA_UPDATE=always` and review its `.snap`
diffs. Column layout, resolver counts, batches, byte parity, and textual field
ordering remain explicit assertions; JSON value snapshots do not check map order.

The [People application](../../examples/people/README.md) uses only public resolver
and operation APIs. The independent HTTP fixture in `bench/http/servers/rust`
retains coverage of native and JSON binding, defaults, output ordering, request
context, and storage reuse. The future-size regression calls
the grouped operation entry points against the existing size budget.
Use `cargo doc --workspace --no-deps` to review the generated API; the People
application's public `schema` module is included in that output.

### Owning projection fixture

The [owning projection fixture](../../tests/codegen/tests/owning_projections.rs)
checks explicit `fields!` expressions across indexed and composed projections,
multiple parent origins, locked collections, unions, and fallible conversions
on both execution paths. Its adapters are test-only; their type erasure,
`'static` bounds, and `cloned()` method do not define a public model-handle API.
See the fixture's source comments for the adapter design and
[loader architecture](loader.md#loadedv-and-projectedv-t) for the shipped handles.

### Generated-source snapshots

`gqlift-build`'s `generated_source` integration test uses Insta to snapshot formatted
Rust from small, deterministic schemas. It covers nested and conditional columns,
serial mutations, subscription events, and both sides of the 32/33-field boundaries
for wide root helpers and flat field tasks, plus helper reuse across operations
with different column indices. These snapshots complement the
compiled execution fixtures; they do not replace their behavior checks.

Run or update just these snapshots with:

```sh
cargo test -p gqlift-build --test generated_source
INSTA_UPDATE=always cargo test -p gqlift-build --test generated_source
```

Review the `.snap` diff when generated output intentionally changes. Generator-only
refactors should preserve these snapshots.

## External OpenAPI conformance

Run `mise run test:openapi` to lint the live document, generate and typecheck a
TypeScript client, and validate requests and responses against a deterministic
HTTP fixture. The Node and Python tools are pinned separately from the Rust
workspace. The external suites need a localhost listener and are opt-in; ordinary
workspace tests do not install those tools or start servers. See the
[OpenAPI harness](../../tests/openapi/README.md) for focused runs and extending
coverage.

## Optional performance probe

For end-to-end HTTP measurements and comparisons with other servers, use the
[zrk HTTP harness](../../bench/http/README.md). It supports local managed People
servers, externally managed targets, and generators on other Rex hosts.

The test and timing probe share a resolver fixture and generated operations.
To measure current future and output sizes and execution costs:

```sh
cargo bench -p gqlift-codegen-tests --bench tuple-probe --offline
```

To check sizes and encoded output without collecting timing samples, add `-- --test`.
The Criterion benchmark compares resolvers that return immediately with resolvers
that suspend once. Timed runs include future construction, execution, and response
destruction. Encoding cases reuse a buffer allocated before timing. Criterion
manages warmup and sampling and saves results and HTML reports in `target/criterion/`.
To compare revisions, save a baseline with `-- --save-baseline before`, then run
the changed revision with `-- --baseline before`.
These scalar workloads do not measure HTTP throughput or application latency.
Record the compiler, target, profile, and cache state alongside measurements.

## Documentation and implementation conventions

Use bon for builders and SNAFU with context selectors for errors. Retain causes
in the error chain instead of interpolating them into outer Display messages.
Use standard rustdoc on public APIs, including error and panic contracts where
applicable. Follow Google's developer documentation style: active voice, sentence
case headings, direct instructions, and exact API names.
