# Equivalent-schema compile comparison

This experiment compares gqlift with published async-graphql **7.2.1**, prompted
by [async-graphql issue #1846](https://github.com/async-graphql/async-graphql/issues/1846).
It does not benchmark that issue's optimized fork or reproduce its workload.

Run from the repository root:

```sh
mise run bench-compile-compare
```

The default matrix has 10, 50, and 100 distinct objects plus Query, with three
samples per engine and size. For a smaller first run:

```sh
mise run bench-compile-compare -- --counts 1 10 --samples 1
```

Subsequent runs must use `--reuse-source`. This retains the exact source snapshot
and stable Cargo cache. To measure a different checkout, use another checkout's
experiment directory. No Cargo artifacts are cleaned. The harness uses the
active toolchain, host target, dev profile, default compiler limits, and one
foreground Cargo command at a time. It rejects compiler/profile overrides that
would make direct rustc measurements differ from Cargo builds. Run only one
instance, on an otherwise idle machine.

Each object exposes `id: ID!`, `label(prefix: String! = "prefix"): String!`,
`score: Int!`, `active: Boolean!`, `rating: Float!`, `status: Status!`, and
`tags: [String!]!`. One query selects every field of every object. The label
resolver suspends once, validates its argument, then borrows its parent's text.
The four engines use these APIs:

| Engine | Implementation | Query handling |
| --- | --- | --- |
| `registered` | gqlift, default features | One generated operation; no runtime schema dispatch |
| `interpreted` | gqlift, `interpreter` feature | Generated runtime dispatch; no registered operations |
| `object` | async-graphql `#[Object]` on Query and each object | Runtime query |
| `simple` | async-graphql `SimpleObject`, with `ComplexObject` for label | Runtime query |

Async-graphql disables optional/default Cargo features; it uses its normal
statically derived executor. Gqlift's introspection setting stays at its default:
interpreted generation includes it, while registered generation includes it only
when an operation selects it. Async-graphql retains its normal introspection
support. These are matching application schemas and outputs, with different
execution capabilities and generated code. SimpleObject also uses ordinary
stored fields where Object uses methods; their Rust representations differ.

The Python driver compares every executed response with the same independently
constructed expected JSON. For both async-graphql variants it also exports SDL
and compares every object field, argument, default, nullability, list type, and
enum value with the gqlift input schema. The SDL comparison supports the flat
grammar used by this fixture, rather than arbitrary GraphQL documents.

Measurements separate these costs:

| Stage | Boundary |
| --- | --- |
| Generation | Gqlift build-script compiler call, including schema/query file I/O, validation, generation, formatting, and writing. Last baseline generation per sample. |
| Fresh check | `cargo check` with `--profile dev-fresh` (`incremental = false`) on a build-script-free crate with warm dependencies. |
| Fresh compile | `cargo build` with `--profile dev-fresh` (`incremental = false`) on a build-script-free crate, including frontend work, monomorphization, code generation, and linking. |
| No-op | Complete Cargo build with unchanged inputs. |
| Resolver edit | Complete incremental Cargo build changing just Object0.label from borrowed to owned text, preserving its response. |
| Argument edit | Complete incremental Cargo build adding optional `suffix: String` to Object0.label, preserving its response. |
| Query edit | Rename the first root selection using an alias, preserving its value. Registered gqlift regenerates/recompiles; runtime engines read the new document without recompiling Rust. |

Fresh check/compile exclude dependency compilation and gqlift's build script
(Cargo invocation overhead is included equally for every engine); async-graphql
macro expansion is included. Read generation alongside fresh compilation when
assessing total application costs. These are **warm dependency measurements**,
not cold builds of either library's dependency graph.
They do not measure server startup, runtime performance, LLVM IR size, guarded
fields, Relay connections, large operation registries, or deep type chains.

Dependencies are primed separately for each fixed package/feature scope. Each
case then establishes a baseline incremental cache. Baseline builds inherit
previous cases and are retained but excluded from comparisons. Every edit starts
from restored baseline sources and a successful restore build; the cache is
reused throughout. Case and edit orders shuffle with recorded deterministic
seeds. Measured builds with dependency rebuilds or Cargo lock waits are excluded.
Cargo fingerprint diagnostics are retained for unexpected rebuilds.

Raw logs, generated Rust, schemas, queries, expected JSON, commands, dependency
warmups, lockfile, source hashes, per-stage verification, and timing samples live
under `target/compile-comparison/<run>`. `metrics.json` uses the common compile
benchmark format, with named metrics, units, raw observations, median, minimum,
maximum, and successful sample counts. Use
`mise run bench-report -- RUN_DIRECTORY` to read it. Each command has a
configurable 240-second timeout;
timeouts and failed cases produce a nonzero exit and remain visible in the
manifest. The final fixture is archived too. The frozen gqlift sources stay at
`target/compile-comparison/source` and are identified by content hashes.

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/compile/COMPARISON.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
