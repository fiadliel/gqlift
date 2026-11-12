# Compile benchmarks

Use mise to run the maintained compile benchmarks from the repository root:

```sh
mise run bench-compile
mise run bench-compile-compare
```

Both tasks use one runner, shared fixture handling, and the same metrics format.
They require Python 3.9 or later, the active Rust toolchain, and cached Cargo
dependencies. They run one compiler command at a time.

| Task | Workloads |
| --- | --- |
| `bench-compile` | Query width, operation count, and optional object, nesting, and dependency-chain sizes |
| `bench-compile-compare` | Equivalent object schemas using registered and interpreted Gqlift execution and async-graphql Object and SimpleObject |
| `bench-report` | Saved results from either suite; runs no compiler |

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

## Measurement scenarios

Both suites measure these scenarios. Fixture setup, dependency warmup, and
response validation run outside the measured commands.

| Metric | Measurement |
| --- | --- |
| `generation` | Gqlift generation, including schema and query I/O, validation, formatting, and writing |
| `fresh_check` | Direct `rustc --emit=metadata` with warm dependencies and no incremental cache |
| `fresh_compile` | Direct `rustc --emit=link`, including code generation and linking, with warm dependencies |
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
cache. The defaults are `target/compile-scaling/` and `target/compile-comparison/`.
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

Both suites reject `RUSTC_BOOTSTRAP` and enable Cargo fingerprint logging for all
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

Report one run or recursively report runs from either suite:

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
[compiler build settings](../../docs/reference/compiler.md#development-builds).
For contributor validation, see the
[development guide](../../docs/development/README.md#build-feedback).
