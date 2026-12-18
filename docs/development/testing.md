# Test a code change

Choose the suite that owns the behavior you changed. Run commands from the
repository root, keeping the package and feature scope stable while you work.

## Test ownership

Put the detailed regression matrix in the suite that owns the behavior. Add
focused integration checks where another layer wires that behavior into an
application or transport.

| Suite | Owns |
| --- | --- |
| [Public API snapshots](#public-api-snapshots) | Changes to exported Rust items and signatures across the library crates. |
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

## Feature combinations

Run `mise run test:features` after changing feature flags, optional dependencies,
or conditional compilation. Mise supplies a pinned version of `cargo-hack`.
The task checks `gqlift`, `gqlift-server`, `gqlift-axum`, `gqlift-openapi`,
and `gqlift-mcp` separately so another workspace member cannot mask a missing
dependency. It covers minimal builds, each feature alone, every pair, and all
features together. Intermediate combinations of three or more features can
still need targeted checks.

The task then runs the generated consumer's interpreter on/off tests and
the telemetry suite with both tracing backends and all three tracing levels.

## Public API snapshots

Run `mise run test:api` before merging a public Rust API change. The task
requires a nightly Rust toolchain (`rustup toolchain install nightly`).
Mise supplies the pinned `cargo-public-api` tool. The check builds rustdoc JSON
for all libraries under `crates/` together with all features enabled, then
prints a unified diff and exits unsuccessfully if the API changed.

For intentional changes, run `mise run api:update`, review the diff under
[`tests/public-api/snapshots`](../../tests/public-api/snapshots), and commit
the updated snapshots alongside the change. Rerun `mise run test:api` to verify.

Snapshots include derived implementations and omit blanket and auto-trait
implementations. For traits re-exported at the crate root, snapshots list
anonymous imports as `TraitName as _` and show the methods at the root.
They cover the documented surface for the host target.
Keep caller tests for feature-specific availability, methods on types reached
through private modules, and generated schema APIs. If a toolchain update
changes the output, review that diff separately from application changes.

## Running tests

For integration coverage across the workspace, use either command:

```sh
cargo nextest run --workspace
cargo test --workspace
```

The `mise run test` task runs the [documentation doctests](test-documentation.md)
before the workspace Nextest tests. Nextest alone skips doctests.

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

The HTTP fixture covers operation dispatch, binding, persistent writes,
media handling, and body limits. For detailed coverage, use the owning suite:

- [Generated-code tests](../../tests/codegen/README.md): Resolver contracts,
  binding, execution parity, introspection, snapshots, and compile failures.
- [OpenAPI tests](../../tests/openapi/README.md): Independent validators and
  generated clients.
- [Documentation tests](test-documentation.md): Published snippets and tutorial
  checkpoints.

For nested abstract responses, review Insta JSON snapshots after an intentional
change. Keep explicit assertions for field order, resolver counts, loader
batches, and byte parity; JSON value snapshots don't verify map order.

## Owning projection fixture

The [owning projection fixture](../../tests/codegen/tests/owning_projections.rs)
checks explicit `fields!` expressions across indexed and composed projections,
multiple parent origins, locked collections, unions, and fallible conversions
on both execution paths. Its adapters are test-only; their type erasure,
`'static` bounds, and `cloned()` method do not define a public model-handle API.
See the fixture's source comments for the adapter design and
[loader architecture](loader.md#loadedv-and-projectedv-t) for the shipped handles.

## Generated-source snapshots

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

