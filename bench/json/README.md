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

## Token-preserving variable providers

The `json-tokens` benchmark measures parsing a variables object, binding one
variable and dropping the result. It excludes HTTP framing and resolver work.
The providers share the same schema coercion and JSON scalar implementation.

| Provider | Representation |
|---|---|
| Current | Server `JsonVariables` with the existing Serde visitor |
| Dom | Application-owned `serde_json::Value` |
| RawTokens | Prototype using borrowed `serde_json::value::RawValue` children |
| SonicTokens | Prototype using `sonic_rs::LazyValue` children |
| Hybrid | Borrowed raw variables with a single traversal of each requested value |

RawTokens and SonicTokens in [providers.rs](providers.rs) use public parser APIs to
extract one container level at a time. They preserve key order and use the
last value for duplicate keys. Child containers incur additional scans.
The parser supplies complete numeric tokens to Gqlift, which applies the
destination type's rules at binding time. All three prototypes are test-only.

[Hybrid](hybrid.rs) uses Serde to validate the outer object and capture each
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

### Initial comparison on Apple M6, release profile

Each cell gives Criterion's point estimate in microseconds followed by
allocation calls. Reallocations are reported separately by the test and
excluded from the counts below. The ID and decimal arrays have 100 items.
Nested and escaped workloads have 16 objects each.

| Workload | Current | Dom | RawTokens | SonicTokens |
|---|---:|---:|---:|---:|
| Mixed JSON | 0.773 / 25 | 0.870 / 36 | 0.985 / 27 | 1.121 / 27 |
| String IDs | 3.034 / 3 | 2.826 / 105 | 4.244 / 5 | 4.922 / 5 |
| Numeric IDs | 7.763 / 203 | 10.527 / 305 | 6.398 / 105 | 6.749 / 105 |
| Decimals | 4.437 / 103 | 5.906 / 205 | 3.950 / 5 | 5.216 / 5 |
| Nested JSON | 10.383 / 438 | 12.251 / 599 | 14.154 / 489 | 16.962 / 504 |
| Escaped keys and values | 4.837 / 231 | 5.159 / 280 | 6.980 / 280 | 9.105 / 296 |
| Marker key | 0.249 / 11 | excluded | 0.301 / 14 | 0.320 / 14 |

RawTokens reduced allocation calls for numeric arrays, although the decimal
array still allocated 6,460 bytes versus 5,996 for Current. String arrays,
nested objects and escaped text favored the existing borrowed decoder over
either of those prototypes.

### Hybrid before escape optimization

The full short comparison now includes Hybrid. The numeric and nested
timings varied across short runs, so the three corresponding rows below
use a longer head-to-head run. The other four rows use the short run.
These are local measurements of variable binding. Small differences may
vary with machine load.

```sh
cargo bench -p gqlift-codegen-tests --bench json-tokens -- \
  --warm-up-time 0.5 --measurement-time 2 --sample-size 50 --nresamples 5000 --noplot \
  'tokens/(numeric_ids|decimals|nested)/(Current|Hybrid)'
```

| Workload | Current µs | Hybrid µs | Current allocations | Hybrid allocations |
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
per string added 31 allocations compared with Current. Reusing one scratch
buffer reduced the count from 214 to 183, matching Current. That experiment
used hidden Serde JSON reader methods. The retained prototype instead
writes into the final string, eliminating the temporary copy. It reserves
room for one more UTF-8 scalar when a second escape follows. Longer strings
with many escapes can still require reallocations.

| Workload | Hybrid allocations before → after | Current allocations | Current µs | Hybrid µs after |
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
regressions alongside it. This experiment leaves production decoding unchanged.

```sh
cargo bench -p gqlift-codegen-tests --bench json-tokens -- \
  --warm-up-time 0.4 --measurement-time 1.25 --sample-size 40 --nresamples 5000 --noplot \
  'tokens/escape[^/]*/(Current|Hybrid)'
cargo test --release -p gqlift-codegen-tests --test token_allocations -- --nocapture
PROPTEST_CASES=10000 PROPTEST_RNG_SEED=1 cargo test --release -p gqlift-codegen-tests \
  --test numeric_inputs --test input_objects -- hybrid_ nested_presence
```
