# Generated-code integration tests

This unpublished workspace package owns the generator's regression schemas,
resolver fixtures, snapshots, and compile checks. Its build script generates
Rust into Cargo's `OUT_DIR`; Cargo then compiles those files as part of the
integration tests. Tests execute both registered and interpreted operations and
compare their responses. They run in the normal workspace suite:

```sh
cargo test -p gqlift-codegen-tests
```

See [test ownership](../../docs/development/README.md#test-ownership) for where to
add regressions and when to share cases with other suites.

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

`tests/smith.rs` uses the Apollo Smith beta matching Apollo Compiler to generate
operations against `smith.graphql`. The fixture includes interfaces, a union,
nested abstract results, nullable lists and items, argument defaults, and
argument-controlled resolver failures. The shared strategy alternates typed
fragments in postorder: half stay inline and half become named definitions,
retaining nested dependencies and leaving inclusion directives on the spreads.
The compiled corpus must contain both forms.
Operations within the interpreter's default preparation limits are compared with
Apollo's separate executor using missing variables, all-false Booleans with null
strings, all-true Booleans with escaped strings, and two complementary mixed
Boolean assignments with escaped and empty strings. Mixed values alternate
among Boolean declarations independently of string variables. The uniform sets
remain as baseline and boundary cases alongside the mixed sets.
Over-budget documents are rejected as property-test inputs; other preparation
failures fail the test. Error-free responses must match byte for byte, including
field order and escaping; variable rejection must agree. On resolver errors,
ordered response data and null propagation must match, and every Apollo error
message/path must occur in Gqlift's response, after removing Apollo's
`resolver error: ` callback prefix. Apollo cancels siblings when a
non-null error discards their parent; additional Gqlift errors are allowed only
within an Apollo-nullified subtree. Duplicate path/message pairs always fail.
Locations and extensions are not compared
against Apollo. Registered and interpreted Gqlift responses still require exact
byte parity apart from interpreted error locations. Storage is reused across
variable sets.

The build script also uses the shared strategy to compile 32 registered queries,
named `Smith0` through `Smith31`, plus the eight fixed operations in
`smith/cases.graphql`. Those cases guarantee reused and transitive fragments,
deeper abstract results, and errors at nullable fields, nullable list items,
non-null list items, nullable parents, and the response root. Explicit expected
data and required error-path assertions guard those null boundaries independently
of Apollo. One fragment is also reused at two depths under opposing directives.
A fixed ChaCha seed (`[1; 32]`) makes the generated corpus
independent of runtime `PROPTEST_*` settings. Candidates are limited to 4 KiB,
32 root fields, and 64 total fields to bound compilation work; generation must
fill the corpus within 1,024 attempts. The generated document is retained as
`smith-operations.graphql` in `OUT_DIR`, including all fragment definitions with
names scoped to their operation. `registered_operations_match_apollo`
executes every registered entry directly and compares both Gqlift execution paths
with Apollo using the same variable sets and response checks. A compiled query
exceeding interpreter preparation limits fails with its operation name and
specific limit; it is not treated as a discarded random input.

Enums, input objects, custom scalars, and mutations remain outside this Smith
fixture; their dedicated integration suites cover those matrices.

Run the property test with its default 256 cases, or select a larger reproducible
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
