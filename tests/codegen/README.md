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

The [mutation property](tests/support/mutation_fuzz.rs) runs `WriteSequence`
through both registered and interpreted execution. A serial model predicts
resolver order, writes, final database state, loader batches, budget usage,
response data and error paths. The two responses must also match byte for
byte after removing interpreted error locations. Cancellation cases drop
execution while a child resolver is waiting and check that earlier writes
persist, later writes never start and no response bytes escape. Completed
mutations run again with the exact encoded size and one byte less to verify
that encoding overflow preserves the writes and discards partial output.

The default test samples cases and shrinks failures. To check all 115,200
combinations of flags, list lengths, failure modes and limits for this operation,
run the exhaustive test.

    cargo test -p gqlift-codegen-tests --profile release --test mutations all_serial_writes -- --ignored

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

The [transport input matrix](tests/transport_inputs.rs) sends the same raw JSON
through GraphQL POST, a REST JSON body and MCP `tools/call` over Axum.
It checks resolver calls and responses for one generated operation. GraphQL
allows singleton lists, numeric IDs and unused variables. REST and MCP require
arrays and string IDs and reject unknown arguments.

The marker cases check that keys matching serde_json's private number and
raw-value markers remain ordinary object fields, even inside arrays. All
three transports must preserve these objects in JSON scalars and reject
them as integer inputs before execution.

    cargo test -p gqlift-codegen-tests --test transport_inputs

The [REST differential tests](tests/support/rest_fuzz.rs) compare indexed
bodies with whole-document validation followed by `JsonVariables` capture.
They check parse diagnostics, object shape, names, and decoded values for
generated objects and mutated byte strings. Fixed tests cover the nesting
limit, including overwritten values.

    PROPTEST_CASES=100000 PROPTEST_RNG_SEED=42 cargo test -p gqlift-codegen-tests --profile release --test transport_inputs rest_fuzz

The [REST binding properties](../../crates/gqlift-openapi/src/binding/binding_fuzz.rs)
compare linear and indexed endpoints with a reference binder that scans the
original pairs. Both paths use the same schema coercer. The tests compare
values, list order, accurate and stale index hints, error precedence, and raw and HTTP
diagnostics. Each case runs with borrowed pairs and a JSON object, then with
compact strings and an indexed body.

    PROPTEST_CASES=100000 PROPTEST_RNG_SEED=44 cargo test -p gqlift-openapi --profile release --lib binding_fuzz::

The [MCP differential test](tests/support/mcp_fuzz.rs) sends each generated
request twice. It changes an ignored key into a duplicate of a later
protocol field, keeping the key length and JSON error positions unchanged.
For well-formed requests the duplicate forces the last-key-wins map parser.
The test compares the dispatch outcome, full JSON body (including ID and
error details), and recorded resolver calls with and without routing headers.
Malformed inputs can take the same rejection path on both sides.

    PROPTEST_CASES=100000 PROPTEST_RNG_SEED=43 cargo test -p gqlift-codegen-tests --profile release --test transport_inputs mcp_fuzz

Run the allocation probe alone because it uses process-wide counters.

    cargo test --release -p gqlift-codegen-tests --test transport_inputs transport_allocations -- --ignored --exact --nocapture

The probe measures one warmed request per case from Axum dispatch through
response collection. Request construction is excluded. The resolver records
and echoes its arguments, so the counts include that work. These are allocation
calls, with reallocations reported separately by the probe. The comparison
uses the owned JSON decoder and then indexed REST bodies and borrowed
MCP arguments with the same release build configuration.

| Input | GraphQL | REST before → after | MCP before → after |
|---|---:|---:|---:|
| One integer | 31 | 47 → 46 | 90 → 75 |
| 100 string IDs | 35 | 149 → 48 | 193 → 78 |
| 16 nested JSON objects | 388 | 577 → 448 | 621 → 479 |

The REST index owns field names. Compared with the first borrowed version,
the integer and ID cases each cost one extra allocation.
Combining MCP envelope and parameter parsing and borrowing tool names
saved eight allocations per request over the first borrowed implementation.
GraphQL already used borrowed variables. REST and MCP still validate the
entire JSON document before binding, including fields that the resolver
never reads. The probe measures allocation counts only.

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

The [subscription lifecycle property](tests/subscriptions/lifecycle_fuzz.rs)
replays the same cancellation schedule through registered and interpreted
`Events` subscriptions. It checks that retries use fresh resources without
polling the source again, compares encoded events and error paths, and checks
cleanup after exhaustion, context rejection or terminal source failure.
It varies resolver limits and replays schedules at each engine's exact byte
boundary for a selected event and one byte below it. A separate `Matrix`
test covers list limits below, at and above the event length.
To replay a larger run, use the following command.

    PROPTEST_CASES=100000 PROPTEST_RNG_SEED=52 cargo test -p gqlift-codegen-tests --profile release --test subscriptions lifecycle_fuzz
