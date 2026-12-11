# Generated-code integration tests

Use this package to check generated resolver contracts and execution behavior.
Its build script generates fixtures into `OUT_DIR`; Cargo compiles and runs
them through registered and interpreted paths. Run from the repository root:

```sh
cargo test -p gqlift-codegen-tests
```

See [test ownership](../../docs/development/testing.md#test-ownership) for where to
add regressions and when to share cases with other suites.

## Compile fixtures

To compile the integration test binaries without running them, add `--no-run`.
The `native_compile` and `schema_module` targets create Cargo fixture packages
and run `cargo check --offline` against the generated files, including cases that
must fail compilation. Cross-crate cases use path dependencies between these
packages. The shared `tests/support/cargo.rs` helper reads Cargo's JSON diagnostics
to check error codes and messages.

Fixture checks use the same Cargo toolchain and dependency versions as the main
workspace. The fixture packages declare separate workspaces, so they don't inherit
the root manifest's patch or profile settings. Their explicit development profile
settings match the root development profile: `debug = "line-tables-only"` and
`split-debuginfo = "unpacked"`. If you change those settings in the root manifest,
update `tests/support/cargo.rs` to match.

The fixtures share a build cache in `tests/compile` within Cargo's target directory,
which avoids the parent Cargo invocation's build lock. Each fixture has stable
package and source paths in `tests/compile/fixtures/<suite>/<case>`, so subsequent
runs reuse both dependency and fixture artifacts. The helper runs one fixture check
at a time and recovers the mutex after a panic so later checks can still run.

The `native_compile` target also checks resolver contracts. Partial APIs execute
queries, mutations, subscription events, wide selections, conditional branches,
and introspection without unrelated resolver implementations. Compile-fail cases
check missing models, methods, selected concrete object traits, and complete
registry/interpreter requirements. They assert diagnostic codes and actionable
object names rather than whole compiler output.

## Run optional checks

Depth stress fixtures are opt-in:

```sh
cargo test -p gqlift-codegen-tests --features depth-tests --test depth --test interpreted_depth
```

The [future-layout](../../bench/future-layout/README.md) and
[scalar-input](../../bench/scalar-inputs/README.md) benchmark targets reuse this
package's fixtures. Their probe sources and measurement instructions live under
`bench/`. User-facing examples live independently under `examples/`.

Telemetry integration scenarios can exercise either backend or both with the same
coverage flags:

```sh
cargo test -p gqlift-codegen-tests --features telemetry-operations,telemetry-phases,telemetry-resolvers,opentelemetry,fastrace --test telemetry
```

The test package enables fastrace recording; application dependencies must likewise
enable fastrace's `enable` feature.

## Property checks against Apollo

`tests/smith.rs` generates operations with the Apollo Smith beta matching
Apollo Compiler. The schema covers abstract types, nested results, nullable
lists, defaults, and argument-controlled failures. The shared strategy mixes
inline and named fragments while preserving dependencies and directives.

Each operation runs with missing variables, uniform Boolean sets, and two
mixed assignments with varied strings. Storage is reused across those sets.

The comparison enforces these contracts:

- Error-free responses match Apollo byte for byte, including order and escaping.
- Variable rejection agrees.
- Resolver errors preserve ordered data and null propagation. Every Apollo
  message/path pair occurs in Gqlift after removing its callback prefix.
- Extra Gqlift errors are allowed only inside an Apollo-nullified subtree.
  Duplicate message/path pairs fail.
- Apollo locations and extensions aren't compared. Gqlift's registered and
  interpreted results still require byte parity apart from interpreted locations.

Over-budget random documents are discarded. Other preparation failures fail
the test.

The build script compiles 32 generated queries (`Smith0` through `Smith31`)
and eight fixed cases from `smith/cases.graphql`. The fixed cases cover fragment
reuse, abstract results, and errors at each null boundary, with independent
expected data and error paths.

| Corpus setting | Value |
| --- | --- |
| ChaCha seed | `[1; 32]`, independent of runtime `PROPTEST_*`. |
| Candidate limits | 4 KiB, 32 root fields, 64 total fields. |
| Attempt limit | 1,024 to fill the corpus. |
| Retained document | `OUT_DIR/smith-operations.graphql`, with operation-scoped fragment names. |

`registered_operations_match_apollo` checks every entry on both Gqlift paths
against Apollo. A compiled query exceeding interpreter limits fails with its
name and limit; it isn't discarded.

Enums, input objects, custom scalars, and mutations remain outside this Smith
fixture; their dedicated integration suites cover those matrices.

The separate numeric input suite constructs raw JSON integer, decimal and
exponent tokens. It checks the [production decoder, owned DOM and legacy oracle](../../bench/json/README.md#token-preserving-variable-providers)
against exact integers and fractions around 2³¹, 2⁵³, 2⁶³ and 2⁶⁴, including fractions that round
to whole numbers in binary floating point.
The custom scalar fixture also checks literals and variables through both
registered and interpreted execution.

The input object property varies omitted, null and supplied values at the
variable, field and nested list item levels. It checks values observed by the
resolver and the paths of errors that prevent execution. A separate property
compares the production decoder with the original generated JSON tree after
compact and pretty-printed serialization. Proptest saves local replay seeds next to the
numeric input and nested input test sources.

The `hybrid_fuzz` tests compare production `JsonVariables` with the previous Serde decoder at
parse time and on each variable lookup. They mutate JSON documents, generate
UTF-16 escapes and numeric fragments, and exercise duplicate keys across the
small-object threshold. Fixed cases pin down malformed syntax, lazy errors
and the nesting limit. To replay a larger run with 100,000 cases per property,
use the following command.

    PROPTEST_CASES=100000 PROPTEST_RNG_SEED=42 cargo test -p gqlift-codegen-tests --profile release --test numeric_inputs hybrid_fuzz

Run the input regression matrix with the following command.

    cargo test -p gqlift-codegen-tests --test numeric_inputs --test custom_scalars --test input_objects -- numeric_ fractional_ nested_presence hybrid_

Run the Smith property test with its default 256 cases, or select a larger reproducible
run using Proptest's environment variables:

```sh
cargo test -p gqlift-codegen-tests --test smith
cargo test -p gqlift-codegen-tests --test smith registered_operations_match_apollo
PROPTEST_CASES=10000 PROPTEST_RNG_SEED=1 PROPTEST_MAX_GLOBAL_REJECTS=10000 \
  cargo test -p gqlift-codegen-tests --test smith -- --nocapture
```

With `--nocapture`, the tests report the generated corpus's fragment counts and,
for each variable set, error-free executions, executions with resolver errors,
and variable rejections. Runtime counts include persisted seed replays; discarded
generator and preparation inputs are excluded. Both runs also report how many
documents had at least one error-free execution.

Generator misses and over-budget documents count against Proptest's global
rejection limit (1,024 by default), independently of the requested case count.
Increase `PROPTEST_MAX_GLOBAL_REJECTS` for larger runs if needed. Initialization
errors and unsupported fixture input types fail the property and can be shrunk.

Proptest shrinks failing inputs and saves replay seeds in
`tests/smith.proptest-regressions`, which is ignored and retained locally for
replay. Promote useful failures into focused GraphQL regression cases so they
remain readable independently of Smith's generator.

Fixture-specific resolvers and native API checks stay in their scenario files.
`tests/support/execution.rs` shares registered/interpreted dispatch through the
generated execution bridges, and `tests/support/response.rs` shares encoding and
byte-exact parity assertions. Named `rstest` cases cover coercion tables and
transport variants so each case can be run independently. Keep parity loops when
the assertion needs to compare both responses or their side effects.
`tests/response_parity.rs` tests the comparison helper once. The input failure
matrix in `tests/inputs.rs` owns checks shared by direct decoding, the execution
wrapper, and interpreted decoding; avoid repeating that matrix in separate tests.

`tests/subscriptions.rs` owns the shared subscription schema and resolver fixtures.
Its modules under `tests/subscriptions/` separate low-level execution, the event
runner, dynamic dispatch, fixed-endpoint streaming, and timeouts. They remain one
Cargo test target, so the generated schema is compiled once for these scenarios.
