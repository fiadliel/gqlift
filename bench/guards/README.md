# Field guard execution costs

This standalone probe compares disabled field authorization, a synchronous
request permission check, and a typed schema-annotation check. Every variant
verifies response bytes and resolver counts. The schema and features match
between variants; only `.authorize_field(...)` and its implementation change.

The committed lockfile pins dependencies. Telemetry features match the
execution-budget probe; resolver instrumentation is not selected.

From the repository root, build and freeze each variant before timing:

```sh
mkdir -p target/guard-probes
cargo build --manifest-path bench/guards/Cargo.toml --profile release --offline --locked --target-dir target/compile-scaling/cargo-cache
cp target/compile-scaling/cargo-cache/release/gqlift-guard-probe target/guard-probes/gqlift-guard-disabled
cargo build --manifest-path bench/guards/Cargo.toml --features guard --profile release --offline --locked --target-dir target/compile-scaling/cargo-cache
cp target/compile-scaling/cargo-cache/release/gqlift-guard-probe target/guard-probes/gqlift-guard-request
cargo build --manifest-path bench/guards/Cargo.toml --features annotations --profile release --offline --locked --target-dir target/compile-scaling/cargo-cache
cp target/compile-scaling/cargo-cache/release/gqlift-guard-probe target/guard-probes/gqlift-guard-annotations
python3 bench/guards/measure.py --disabled target/guard-probes/gqlift-guard-disabled --request target/guard-probes/gqlift-guard-request --annotations target/guard-probes/gqlift-guard-annotations --output target/guard-probes/gqlift-guard-measurements.json
```

The runner matches `argv[0]`, rotates/reverses variant order across six rounds,
and uses 50 ms warmup plus 200 ms samples. No builds run during measurement.
Compiled and interpreted paths each run with ordinary execution and with a fresh
operation budget. Resolvers either return immediately or suspend once. Inputs,
plans, storage capacity, and response buffers are reused. Timings include
execution and encoding, exclude preparation and first-use annotation cache
initialization, and contain no backend I/O.

Control has 2 reached fields; wide has 49; conditional reaches 25 of 49 selected
fields; deep has 24 fields over 12 object levels. The annotation guard protects
`Node.value`; the other fields have empty directive views. The request-only guard
checks every reached field. The wide case is 48 aliased child selections on one
parent, not 48 parent rows. Checking once per selection would still run the check
48 times there; these results do not isolate overhead from repeated parent rows.

## Costs and interpretation

Authorization is opt-in and affects generated source, compile/link costs, and
execution. Measure representative schemas and query shapes. Disabled generation
emits no guard calls. Registered-only generation needs descriptors only for
fields selected by registered operations; runtime dispatch covers reachable fields.

Guards use the same executor layout heuristic as unguarded operations. Nested
compiled execution can check each row; selection tasks and interpreted execution
reuse a decision across rows. Keep policies cheap and repeatable, with logging
and other execution side effects outside the predicate. See the
[field-guard contract](../../docs/how-to/authorize-fields.md).

To prepare a schema-width build comparison, run each step separately:

```sh
python3 bench/guards/compile.py prepare --fields 18 180 1800
python3 bench/guards/compile.py select --fields 1800 --guards off
python3 bench/guards/compile.py build --label disabled
python3 bench/guards/compile.py select --fields 1800 --guards on
python3 bench/guards/compile.py build --label enabled
```

The probe freezes source hashes and retains build logs under
`target/guard-schema-width/`. Use a fresh `--experiment-root` to measure changed
sources. Build all variants before timing; never compile during runtime samples.

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/guards/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
