# Wide objects with sparse queries

This opt-in check targets the shape reported in
[async-graphql issue #1842](https://github.com/async-graphql/async-graphql/issues/1842):
a schema object with roughly 1,800 fields, while requests select only a handful.
The issue reports runtime allocation growth with the declared field count.
Compiling and returning correct JSON alone would not check that failure mode.

Run from the repository root with cached dependencies:

```sh
python3 bench/schema-width/run.py
python3 bench/schema-width/run.py --reuse-source --registered-only --fields 1800
```

The first command tests 18, 180, and 1,800 fields with registered and interpreted
execution. The second omits optional interpreted dispatch to isolate registered
compilation. Subsequent commands need `--reuse-source`; the frozen library source
stays at `target/schema-width/source`. The standalone package, default features,
release profile, compiler limits, and
`target/compile-scaling/cargo-cache` remain fixed. Artifacts are never cleaned.
Only one instance runs at a time. `--timeout` defaults to 180 seconds per command.

Each schema has `Query.row: Wide!` and exactly N declared `String!` fields on
`Wide`. Every field has an ordinary async resolver that suspends once. The
registered operations and directly prepared interpreted operations select either
one field or three widely spaced fields:

```graphql
query Few {
  row {
    first: field0
    middle: field900
    last: field1799
  }
}
```

The backing record contains N distinct owned strings behind a shared `Arc`.
Record creation and executor initialization occur outside query measurement.
Schema initialization, runtime preparation, and input binding are reported
separately. This isolates execution overhead from storing a large record or
validating its schema; those costs can naturally scale with N.

One unselected resolver retains a 64 KiB array across an await. The probe checks
its actual future size and verifies that selecting small fields does not allocate
that state. Per-field counters assert that only the selected resolvers run.

The serial executable uses `stats_alloc` over the system allocator and checks
exact response bytes. For every query/path it measures one cold execution and
32 warm executions, including a first pending poll, completion, encoding, and
future/response drop. Cold means fresh model-column storage and encoding buffer,
with the plan and bindings already prepared. Warm storage/buffers are reused.
Warm allocation counts and bytes must remain stable, with no reallocations or
net allocation growth. Allocated bytes include positive reallocation growth;
they are not an RSS or peak-live-memory measurement. Interpretation's reported
outer future size excludes its boxed internals; allocation measurements include
those boxes.

Cargo `--timings` supplies the fixture binary's Rust compile/link duration,
separate from dependencies and the build script. Generation is measured around
`Compiler::compile`, including input/output file access. The first combined build
also warms dependencies, so its full Cargo duration is not comparable with later
warm-dependency builds.

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/schema-width/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
