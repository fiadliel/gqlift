# Compile benchmarks

Use mise to run the maintained compile benchmarks from the repository root:

```sh
mise run bench-compile
mise run bench-compile-compare
mise run bench-compile-incremental
```

All three tasks use one runner, shared fixture handling, and the same metrics format.
They require Python 3.9 or later, the active Rust toolchain, and cached Cargo
dependencies. They run one compiler command at a time.

| Task | Workloads |
| --- | --- |
| `bench-compile` | Query width, operation count, and optional object, nesting, and dependency-chain sizes |
| `bench-compile-compare` | Equivalent object schemas using registered and interpreted Gqlift execution and async-graphql Object and SimpleObject |
| `bench-compile-incremental` | Independent edits to a multi-operation schema using the compiler's default split layout |
| `bench-report` | Saved results from any suite without running a compiler |

The default scaling run selects query widths 1, 10, and 100 and an operation
count of 10, with three samples per case. To select a larger matrix, pass
`--widths 1 10 50 100 200 --operation-counts 10 50 100`.

For a small first run, pass task arguments after `--`:

```sh
mise run bench-compile -- --widths 1 10 --operation-counts 1 --samples 1
mise run bench-compile-compare -- --counts 1 --engines registered --samples 1
```

To measure independent edits to schemas with multiple objects and nested fields:

```sh
mise run bench-compile -- --reuse-source --isolated-edits --object-counts 10 50 --nested-widths 50 200
```

The [comparison workload](COMPARISON.md) describes the engine APIs and the checks
that ensure their schemas and responses match.

## Incremental regression checks

The incremental suite builds a Cargo dev fixture with interpreter support and
one registered query per object. It defaults to 12 objects and three samples.
Use at least two objects so every edit has an unrelated query to check.

```sh
mise run bench-compile-incremental -- --count 12 --samples 1
mise run bench-compile-incremental -- --reuse-source --count 12 --samples 3
mise run bench-report -- target/compile-incremental
```

Each sample starts with a no-op build. The runner restores and verifies the
baseline before each edit, then times Cargo and checks every registered response
outside the timed interval. Edit order is seeded by sample number.

| Metric | Edit |
| --- | --- |
| `resolver_edit` | Return an owned label instead of borrowing it |
| `field_addition` | Add an unselected rank field and its resolver to Object0 |
| `nested_alias_edit` | Alias Object0.label to caption in Q0 |
| `selection_edit` | Remove Object0.active from Q0, changing a shared response shape |

`generated_files_changed` counts added, removed, modified, and timestamp-only
changes to the entry file and compiler-owned Rust parts. The manifest lists
their paths per edit. A no-op or resolver edit must leave all generated files
untouched. Changes to unrelated query or object context files fail the run
and exclude the affected timing. Compare timings on the same host. The suite
enforces file reuse and response correctness without machine-specific time limits.

## Scaling and comparison measurements

Both suites measure these scenarios. Fixture setup, dependency warmup, and
response validation run outside the measured commands.

| Metric | Measurement |
| --- | --- |
| `generation` | Gqlift generation, including schema and query I/O, validation, formatting, and writing |
| `fresh_check` | `cargo check --profile dev-fresh` (`incremental = false`) with warm dependencies and no build script |
| `fresh_compile` | `cargo build --profile dev-fresh` (`incremental = false`), including code generation and linking, with warm dependencies |
| `noop_build` | A Cargo build with unchanged inputs |
| `resolver_edit` | An incremental Cargo build after changing a resolver while preserving its response |
| `schema_edit` | An incremental Cargo build after adding an optional field argument |
| `query_edit` | An incremental Cargo build after changing a selection alias; runtime engines read the new query without recompiling Rust |
| `generated_source_size` | Generated Rust size in bytes |

Every edit starts from baseline sources and their restored incremental artifacts.
The runner shuffles case and edit order with recorded seeds. With `--isolated-edits`,
the scaling suite also measures schema comments and unused types without changing
compiler configuration. Schema edits above `--schema-max-width` are explicitly
skipped. Async-graphql macro expansion is part of its check and compile timings;
it has no separate generation metric.

## Sources and caches

Each suite creates a source snapshot, stable fixture paths, and a persistent Cargo
cache. The defaults are `target/compile-scaling/`, `target/compile-comparison/`, and `target/compile-incremental/`.
Subsequent runs require `--reuse-source`; the runner never replaces an existing
snapshot or cleans compiler artifacts. To measure a changed library checkout,
select a new `--experiment-dir`.

The snapshot's `content_sha256` identifies the copied file contents, including
the restricted workspace manifest. Its optional `base_revision` provides VCS
context: the parent revision for Jujutsu or `HEAD` for Git. It doesn't identify
uncommitted source edits. Missing VCS tools or failed revision queries are recorded
as `vcs_error` and don't prevent source capture. Reused snapshots with older
metadata expose their revision as `last_snapshot_revision`; content hashes remain
the source identity.

Keep the package, features, toolchain, profile, target, flags, and cache settings
fixed within an experiment. These measurements use the host development profile
and warm dependencies. The runner rejects compiler and profile overrides that
would make direct `rustc` measurements differ from Cargo builds. Run only one
experiment at a time on an idle machine.

All suites reject `RUSTC_BOOTSTRAP` and enable Cargo fingerprint logging for all
builds, including ordinary scaling runs. Fingerprint details can make stderr logs
larger, but help explain unexpected rebuilds without rerunning the compiler.

## Results

Every invocation creates a separate directory with two result files:

- `manifest.json` retains commands, raw stage results, output checks, source and
  binary hashes, compiler settings, and log paths.
- `metrics.json` contains the versioned common format: run status, host and source
  information, named metrics with units and workload dimensions, raw observations,
  and median, minimum, and maximum values for valid samples.

Source and query fixtures, expected JSON, generated Rust, Cargo lockfiles, and
stdout and stderr logs are retained alongside the results. Failed commands,
timeouts, dependency rebuilds, lock waits, and incorrect responses produce a
nonzero exit. Failed or unverified timings never enter the reported statistics.
If the baseline build is contaminated, the runner skips the direct `rustc` stages
and marks the case as failed.
Partial results remain available after failures or interruption.

Report one run or recursively report runs from any suite:

```sh
mise run bench-report -- target/compile-scaling target/compile-comparison
```

Reports show valid sample counts, failures, and explicit skips. They don't merge
runs or compare workloads with different settings. The report command validates
the metrics format and calculates statistics from the raw samples. An incomplete
or failed run also gives the report command a nonzero exit status.

## Historical investigations

Compiler profiles, editor experiments, prototype comparisons, and the standalone
operation-contract experiment are in the sibling
[development archive](../../../gqlift-development-notes/bench/compile/tools/README.md).
Its instructions explain how to replay the scripts against a selected Gqlift
checkout. The operation-contract schema and Rust fixture remain in `contracts/`
because normal codegen tests generate and compile them.

For build configuration advice, see the
[compiler build settings](../../docs/how-to/speed-up-builds.md).
For contributor validation, see the
[development guide](../../docs/development/README.md#build-feedback).
