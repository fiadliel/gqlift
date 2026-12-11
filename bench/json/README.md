# JSON input and writing comparisons

Compare request decoding, variable binding, and response writing on matching
workloads. Run from the repository root; omit `--offline` if dependencies
aren't cached.

These Criterion benchmarks compare JSON implementations using the same workloads.
The input benchmarks measure two tasks separately:

- Decode a request into an owned, typed value.
- Decode a request and bind its variables using either an owned
  `serde_json::Value` or the production borrowed variable decoder.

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

## Token-preserving variable providers

The `json-tokens` benchmark measures parsing a variables object, binding one
variable and dropping the result. It excludes HTTP framing and resolver work.
The providers share the same schema coercion and JSON scalar implementation.

| Provider | Representation |
|---|---|
| Legacy | Previous Serde value decoder, retained as a test oracle |
| Dom | Application-owned `serde_json::Value` |
| Hybrid | Production `JsonVariables` with a single traversal of each requested value |

[Hybrid](../../crates/gqlift-server/src/variables/decode.rs) uses Serde to validate the outer object and capture each
variable as a raw slice. Its cursor walks a requested slice once, borrowing
number tokens and unescaped strings. It decodes escapes directly into owned
strings and uses Rust’s UTF-16 decoder for surrogate pairs. The cursor
requires a validated raw value and limits nesting to 127 containers. It keeps
small objects in a vector and switches to an ordered map after 16 distinct
keys. The initial validation pass is included in the measurements.

The benchmark checks bound values before timing. A real object whose first
key is `$serde_json::private::Number` can become a number when parsed into
the DOM with `arbitrary_precision`. The benchmark excludes that provider
from the marker case when the result differs. A variable provider cannot
recover an object's original shape after that conversion.

Run timing and allocation measurements separately. The allocation test
uses a process-wide counter and prints one warmed-up binding per row.
The following commands reproduce the short comparison run.

```sh
cargo bench -p gqlift-codegen-tests --bench json-tokens -- \
  --warm-up-time 0.25 --measurement-time 0.75 --sample-size 30 --nresamples 5000 --noplot
cargo test --release -p gqlift-codegen-tests --test token_allocations -- --nocapture
```

### Hybrid before escape optimization

The ID and decimal arrays have 100 items. Nested and escaped workloads
have 16 objects each. The numeric and nested
timings varied across short runs, so the three corresponding rows below
use a longer head-to-head run. The other four rows use the short run.
These are local measurements of variable binding. Small differences may
vary with machine load.

```sh
cargo bench -p gqlift-codegen-tests --bench json-tokens -- \
  --warm-up-time 0.5 --measurement-time 2 --sample-size 50 --nresamples 5000 --noplot \
  'tokens/(numeric_ids|decimals|nested)/(Legacy|Hybrid)'
```

| Workload | Legacy µs | Hybrid µs | Legacy allocations | Hybrid allocations |
|---|---:|---:|---:|---:|
| Mixed JSON | 0.755 | 0.712 | 25 | 22 |
| String IDs | 2.949 | 2.838 | 3 | 3 |
| Numeric IDs | 7.943 | 5.849 | 203 | 103 |
| Decimals | 4.526 | 3.214 | 103 | 3 |
| Nested JSON | 10.521 | 9.510 | 438 | 390 |
| Escaped keys and values | 4.902 | 5.204 | 231 | 246 |
| Marker key | 0.254 | 0.234 | 11 | 11 |

Hybrid reduced both time and allocated bytes for numeric arrays. The decimal
case dropped from 5,996 to 4,396 bytes and numeric IDs from 11,496 to 8,296.
This version created a fresh Serde stream for every escaped string.

### Escaped string overhead

The first four controls below bind 16 one-field objects with identical
decoded contents. Each key or value is written literally or with one
Unicode escape. The short escape uses a newline. The pair workload has
two escaped supplementary characters per value. The original workload
also includes a numeric field.

In the control with both keys and values escaped, opening a Serde stream
per string added 31 allocations compared with Legacy. Reusing one scratch
buffer reduced the count from 214 to 183, matching Legacy. That experiment
used hidden Serde JSON reader methods. The production decoder
writes into the final string, eliminating the temporary copy. It reserves
room for one more UTF-8 scalar when a second escape follows. Longer strings
with many escapes can still require reallocations.

| Workload | Hybrid allocations before → after | Legacy allocations | Legacy µs | Hybrid µs after |
|---|---:|---:|---:|---:|
| Plain | 150 → 150 | 150 | 2.939 | 2.793 |
| Escaped keys | 182 → 166 | 167 | 3.119 | 3.029 |
| Escaped values | 182 → 166 | 167 | 3.301 | 3.197 |
| Both | 214 → 182 | 183 | 3.461 | 3.431 |
| Short escape | 182 → 166 | 167 | 3.285 | 3.164 |
| Surrogate pairs | 182 → 166 | 167 | 3.272 | 3.277 |
| Original escaped workload | 246 → 214 | 231 | 4.909 | 4.771 |

These are separate local runs. Treat the close timing differences as
approximate parity. The allocation counts exclude four reallocations per
binding for both providers in the final run. Hybrid now owns escape
decoding logic. Keep the Unicode, malformed surrogate and nested string
regressions alongside it. The measurements above were taken before promotion to production.

```sh
cargo bench -p gqlift-codegen-tests --bench json-tokens -- \
  --warm-up-time 0.4 --measurement-time 1.25 --sample-size 40 --nresamples 5000 --noplot \
  'tokens/escape[^/]*/(Legacy|Hybrid)'
cargo test --release -p gqlift-codegen-tests --test token_allocations -- --nocapture
PROPTEST_CASES=10000 PROPTEST_RNG_SEED=1 cargo test --release -p gqlift-codegen-tests \
  --test numeric_inputs --test input_objects -- hybrid_ nested_presence
```

## Registered GraphQL requests

[json-requests](requests.rs) sends a POST through an in-process Axum router
on a single-threaded Tokio runtime. Each iteration builds the HTTP request
from prebuilt body bytes, resolves the registered document, binds variables,
executes a count resolver and collects the encoded response. Each case checks
the status and complete JSON response before timing. The resolver returns
a small result so response size stays similar across workloads. The benchmark
excludes sockets, concurrency and external services.

Run the production path from the repository root with this command.

```sh
cargo bench -p gqlift -p gqlift-server -p gqlift-codegen-tests -p gqlift-axum \
  --features gqlift-axum/ws --profile release --bench json-requests -- \
  --warm-up-time 0.4 --measurement-time 1.5 --sample-size 50 --nresamples 10000 --noplot
```

For the legacy comparison, build a second copy with only the lookup in
[variables.rs](../../crates/gqlift-server/src/variables.rs) changed from
`decode::decode(raw)` to `serde_json::from_str::<Value<'_>>(raw.get())` and
the unused `mod decode;` declaration removed. Both builds use the same
envelope parser, variable map, coercion, response metadata and HTTP stack.
Use `--no-run` before the argument separator to build each executable, save
each under a separate name and pass `--bench` plus the Criterion options
above when invoking it directly.

### Apple M6, macOS arm64, release

Times are microseconds per request, taking the median of four Criterion
point estimates per build. The paired run order was legacy first, hybrid
first, hybrid first, legacy first. The first legacy run was unusually slow,
especially for decimals. Excluding the first pair leaves the same conclusions.

| Variables | Legacy µs | Hybrid µs | Change in time |
|---|---:|---:|---:|
| One numeric ID | 1.435 | 1.419 | −1.1% |
| 100 numeric IDs near u64::MAX | 11.881 | 9.821 | −17.3% |
| 100 decimal floats | 7.742 | 6.500 | −16.0% |
| 16 input objects with nested float lists | 8.665 | 8.098 | −6.5% |
| 64 strings with newlines and surrogate pairs | 7.456 | 7.409 | −0.6% |
| One ID and 100 unused decimals | 2.849 | 2.833 | −0.6% |

The numeric arrays and nested inputs improved in every pair. Treat the
roughly 1% or smaller differences as inconclusive. The unused array still
undergoes structural validation in both builds. Neither binds its elements.
