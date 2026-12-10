# Benchmarks

Choose the probe that answers your question: compile time, execution cost,
allocations, or HTTP behavior. Run commands from the repository root with the
listed dependencies installed. Mise provides these entry points:

| Task | Purpose |
| --- | --- |
| `mise run bench-compile` | Compile scaling and independent edits |
| `mise run bench-compile-compare` | Equivalent-schema compile comparisons |
| `mise run bench-report -- PATH` | Saved compile benchmark metrics |
| `mise run bench-json` | Criterion JSON benchmarks |
| `mise run bench-futures` | Criterion benchmarks for generated futures |
| `mise run bench-compare` | GraphQL HTTP comparisons |
| `mise run bench-rest` | REST HTTP comparisons |

Pass benchmark options after `--`. For example,
`mise run bench-compile -- --samples 1` selects one sample per case.

The benchmarks for JSON and generated futures use Criterion to collect samples,
compare results with saved baselines, and generate reports in `target/criterion/`.
Their READMEs describe how to run each benchmark and what it measures. Allocation
probes and standalone comparison and profiling tools use separate result formats.

- [HTTP harness](http/README.md): managed servers, cache policies, loader diagnostics,
  load models, and comparisons with other engines.
- [Compile-time harness](compile/README.md): schema size, query width, nesting,
  and rebuild costs.
- [Equivalent-schema compile comparison](compile/COMPARISON.md): Gqlift registered
  and interpreted execution versus async-graphql Object and SimpleObject.
- [Wide-schema probe](schema-width/README.md): sparse selections from large objects.
- [Field guards](guards/README.md): request policies, annotations, and build costs.
- [JSON probes](json/README.md): variable decoding and response writing.
- [Scalar inputs](scalar-inputs/README.md): binding allocations and codec parses.
- [Input objects](input-objects/README.md): typed conversion and variable binding.
- [Future layout](future-layout/README.md): generated future sizes and execution costs.

Compare matching workloads, preparation and cache policies, loader behavior, compiler
settings, and CPU budgets. Freeze binaries before timing; rotate their order and
match process arguments. Record commands, source and binary hashes, environment,
raw samples, and response checks. Run measurements on an otherwise idle machine.

Keep benchmark tools and current instructions here. Store dated measurements,
investigation logs, and discarded prototypes in
[`../gqlift-development-notes`](../../gqlift-development-notes/README.md), alongside
this checkout. The library, tests, and maintained benchmark runs are independent
of that archive.
See the [archived compile tools](../../gqlift-development-notes/bench/compile/tools/README.md)
for replay instructions.
