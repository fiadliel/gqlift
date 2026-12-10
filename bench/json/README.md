# JSON input and writing comparisons

Compare request decoding, variable binding, and response writing on matching
workloads. Run from the repository root; omit `--offline` if dependencies
aren't cached.

These Criterion benchmarks compare JSON implementations using the same workloads.
The input benchmarks measure two tasks separately:

- Decode a request into an owned, typed value.
- Decode a request and bind its variables using Sonic lazy values,
  `serde_json::Value`, or borrowed raw JSON values.

The writer benchmarks compare response encoding and reuse output buffers.

Run both benchmark targets:

```sh
cargo bench -p gqlift-server --bench json-writing --offline
cargo bench -p gqlift-server --bench json-input --offline
```

The input benchmarks time parsing, variable binding where applicable, and dropping
the results. They exclude fixture setup and checks that the implementations
produce equivalent output. The writer benchmarks time buffer clearing and
encoding. They allocate buffer capacity before timing. These benchmarks measure
JSON processing, not server throughput.

Criterion controls warmup, iteration counts, sampling, and statistical comparisons.
Criterion saves results in `target/criterion/` and an HTML report at
`target/criterion/report/index.html`. Each workload reports throughput in bytes
per second and elapsed time. Criterion measures each implementation separately.
If results are close, repeat the benchmarks on an idle machine before drawing
conclusions.

To run a specific workload, pass a filter after `--`:

```sh
cargo bench -p gqlift-server --bench json-writing --offline -- 'json-writing/tiny'
```

To check every case without collecting timing samples, add `-- --test`:

```sh
cargo bench -p gqlift-server --bench json-input --offline -- --test
```

To compare revisions, follow these steps:

1. Save a baseline for the first revision:

   ```sh
   cargo bench -p gqlift-server --bench json-writing --offline -- --save-baseline before
   ```

2. Switch to the changed revision and compare it with the saved baseline:

   ```sh
   cargo bench -p gqlift-server --bench json-writing --offline -- --baseline before
   ```

Keep the compiler, profile, target, flags, and cache settings the same for both runs.

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/json/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
