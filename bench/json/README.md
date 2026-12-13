# JSON input, escaping and response encoding

Run these Criterion targets from the repository root. Omit `--offline` if
dependencies are missing from the local cache.

| Target | What it measures |
| --- | --- |
| `json-input` | Request decoding with and without variable binding, including dropping the results |
| `json-escaping` | Interchangeable string escaping implementations in a fixed, synthetic traversal |
| `response-encoding` | Runtime writers for integer cells, scalar columns, flat and nested lists, object rows, structured custom scalars and error extensions |

```sh
cargo bench -p gqlift-server --bench json-input --offline
cargo bench -p gqlift-server --bench json-escaping --offline
cargo bench -p gqlift-server --bench response-encoding --offline
```

Use `response-encoding` to evaluate changes to the runtime. It prepares completed
values and checks their JSON before timing. Each iteration clears a reusable
buffer and encodes the result. The bounded list has exactly enough space for its
encoded bytes. The two nested list cases encode identical values through typed
and normalized scalar columns. Resolver execution and HTTP handling are outside
the timed region.

Use `json-escaping` to compare string libraries. Its traversal writes JSON directly
and bypasses the runtime encoder.

Criterion controls warmup, iteration counts, sampling, and statistical comparisons.
Criterion saves results in `target/criterion/` and an HTML report at
`target/criterion/report/index.html`. Each workload reports throughput in bytes
per second and elapsed time. Criterion measures each implementation separately.
If results are close, repeat the benchmarks on an idle machine before drawing
conclusions.

To run a specific workload, pass a filter after `--`:

```sh
cargo bench -p gqlift-server --bench response-encoding --offline -- 'response-encoding/object_rows'
```

Check the fixtures without collecting timing samples with `-- --test`.

```sh
cargo bench -p gqlift-server --bench json-escaping --bench response-encoding --offline -- --test
```

To compare revisions, follow these steps:

1. Save a baseline for the first revision:

   ```sh
   cargo bench -p gqlift-server --bench response-encoding --offline -- --save-baseline before
   ```

2. Switch to the changed revision and compare it with the saved baseline:

   ```sh
   cargo bench -p gqlift-server --bench response-encoding --offline -- --baseline before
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

## REST and MCP request latency

[transport-requests](transports.rs) shares the [transport fixture](../../tests/codegen/tests/support/transport.rs)
with the [allocation probe](../../tests/codegen/README.md). It uses the normal
allocator and a single-threaded Tokio runtime. Each timed iteration dispatches
one in-process Axum POST and collects the response body. The resolver records
and echoes its arguments. Request construction, clearing the previous
observation, network I/O and client-side JSON parsing are outside the timer.
Before timing, the benchmark checks the status and the echoed value against
the resolver observation and the other transports.

```sh
cargo bench --workspace --profile release --features gqlift-axum/ws \
  --bench transport-requests --locked -- \
  --warm-up-time 0.35 --measurement-time 1.25 --sample-size 50 --nresamples 10000 --noplot
```

The baseline used the marker-safe owned JSON decoder for REST and MCP.
The first borrowed build read MCP envelope fields in separate passes. GraphQL used
the same borrowed decoder in both builds. To compare revisions, build an
executable for each with the same benchmark and fixture, using separate
target directories for separate checkouts. Run the executables with
`--bench` and the Criterion options above.

### Apple M6, macOS arm64, release

Each entry is the median of four Criterion time estimates, in microseconds
per request. The owned build ran first in pairs 1 and 4, the borrowed build
first in pairs 2 and 3. Positive changes mean more time per request.

| Transport | Input | Baseline µs | First borrowed build µs | Time change |
|---|---|---:|---:|---:|
| REST | One integer | 1.645 | 1.656 | +0.7% |
| REST | 100 string IDs | 7.639 | 8.147 | +6.7% |
| REST | 16 nested objects | 13.049 | 12.365 | −5.2% |
| MCP | One integer | 2.407 | 2.866 | +19.1% |
| MCP | 100 string IDs | 11.906 | 14.276 | +19.9% |
| MCP | 16 nested objects | 15.964 | 16.830 | +5.4% |
| GraphQL | One integer | 1.376 | 1.377 | +0.04% |
| GraphQL | 100 string IDs | 7.704 | 7.692 | −0.2% |
| GraphQL | 16 nested objects | 11.439 | 11.297 | −1.2% |

MCP took longer in every pair despite fewer allocations. The nested MCP
increase varied from 4.5% to 16.6%. REST consistently took less time on
nested objects and more on the ID list. The small REST difference changed
sign between runs. The benchmark does not isolate parser costs or measure
tail latency under load.

### Combined MCP parsing

The dispatcher now reads the envelope, parameters, and argument map
together after validating the full document. A separate comparison used
the same settings with the filter `transport/(small|ids|nested)/Mcp$`.
The separate-pass build ran first in pairs 1 and 4. Each column reports
the median of four estimates from this comparison.

| Input | Separate passes µs | Combined µs | Time change |
|---|---:|---:|---:|
| One integer | 2.797 | 2.437 | −12.9% |
| 100 string IDs | 14.213 | 12.416 | −12.6% |
| 16 nested objects | 16.464 | 15.022 | −8.8% |

All three inputs took less time in every pair. These requests use ordinary
tool names and unique envelope and parameter keys. Duplicate protocol
fields and unexpected shapes can require a second parse to preserve the
last value and the order of protocol errors. That path was not timed.

### Indexed REST bodies

The REST extractor records field offsets during validation. Binding uses
these ranges to decode each requested argument. This first index used a
delimiter count to decide when to recheck the full document. The scaling
comparison below measures the subsequent switch to depth tracking.

The table gives median times in microseconds across six rounds on the
same machine. Each version ran first twice. The owned decoder was only
measured on the three original fixtures. The change column compares the
indexed version with the previous borrowed version.

| Input | Owned µs | Borrowed µs | Indexed µs | Time change |
|---|---:|---:|---:|---:|
| One integer | 1.672 | 1.699 | 1.674 | −1.5% |
| 100 string IDs | 7.598 | 8.207 | 7.410 | −9.7% |
| 16 nested objects | 13.062 | 12.460 | 11.792 | −5.4% |
| Four small fields | — | 2.461 | 2.387 | −3.0% |
| Four fields including 100 IDs | — | 8.519 | 7.731 | −9.3% |
| 100 escaped IDs | — | 11.885 | 10.487 | −11.8% |

The ID list took 8.1% to 10.7% less time in every round. The integer
case was noisy, with one round taking 11.1% more time. The benchmark
uses valid bodies and excludes the cost of diagnosing malformed input.

```sh
cargo bench --workspace --profile release --features gqlift-axum/ws \
  --bench transport-requests --locked -- \
  --warm-up-time 0.25 --measurement-time 0.95 --sample-size 50 \
  --nresamples 10000 --noplot 'transport/.*/Rest$'
```

### REST binding width

[rest-width](rest_width.rs) measures `Endpoint::bind` and strict variable
coercion for 1, 8, 32 and 128 required integer parameters. Each case supplies
all values, either as an indexed JSON body or as query pairs in reverse
declaration order. Endpoint registration, JSON indexing, HTTP dispatch,
resolvers and response encoding are outside the timer.

```sh
cargo bench --workspace --profile release --features gqlift-axum/ws \
  --bench transport-requests --locked -- \
  --warm-up-time 0.15 --measurement-time 0.45 --sample-size 20 --noplot 'rest-width/'
```

### REST scaling and the nesting guard

[REST scaling](rest_scaling.rs) measures validation plus raw field capture
(`previous`), validation plus indexing (`index`), and the complete in-process
Axum POST (`request`). Only the POST includes argument decoding and echoing
the result. The first two measurements exclude HTTP dispatch. The index
measurement includes cloning the reference-counted byte buffer.

```sh
cargo bench --workspace --profile release --features gqlift-axum/ws \
  --bench transport-requests --locked -- \
  --warm-up-time 0.13 --measurement-time 0.44 --sample-size 30 \
  --nresamples 10000 --noplot 'rest-scale/'
```

The old index counted opening delimiters, including those inside strings.
The root object, an array and 126 flat objects reached its threshold of
128 and triggered another validation pass. The current index tracks maximum
container depth during validation, including overwritten fields. It still
checks the entire document on errors and at the nesting boundary, where
Serde may expose arbitrary-precision numbers as maps.

The ID and text pairs replace one letter with `[` inside a string, keeping
byte length and nesting constant. The text fixture has only the root object
outside the string. The table shows median times in microseconds across
four paired rounds, with each build running first twice. Both versions use
indexed bodies. The old columns use delimiter counting, and the new columns
use depth tracking. The separate `previous` benchmark measures the earlier
extractor without indexing.

| Fixture | Old index | New index | Old POST | New POST | POST change |
|---|---:|---:|---:|---:|---:|
| 125 objects | 4.72 | 4.10 | 48.79 | 47.62 | −2.4% |
| 126 objects | 8.65 | 4.12 | 52.68 | 47.96 | −8.9% |
| 200 objects | 13.38 | 6.56 | 81.27 | 74.23 | −8.7% |
| 1,000 objects | 64.45 | 32.52 | 392.15 | 358.13 | −8.7% |
| 10,000 objects | 642.27 | 325.27 | 3919.95 | 3587.55 | −8.5% |
| 4,096 IDs, 125 brackets | 31.35 | 30.88 | 212.95 | 225.95 | +6.1% |
| 4,096 IDs, 126 brackets | 61.61 | 30.84 | 243.58 | 225.71 | −7.3% |
| 256 KiB text, 126 brackets | 18.32 | 15.17 | 101.42 | 99.44 | −1.9% |
| 256 KiB text, 127 brackets | 30.51 | 15.08 | 115.09 | 98.55 | −14.4% |

The 125-bracket POST slowdown did not repeat in four additional paired
rounds limited to `rest-scale/ids-.*/request$` with 0.25 s warm-up, 0.95 s
measurement and 50 samples. Median time went from 212.49 to 212.51 µs
for 125 brackets and from 243.03 to 212.75 µs for 126. Both comparisons
show that crossing the old threshold no longer adds a full validation pass.

### REST path and query allocations

The `rest-parameters/` cases send an in-process Axum GET with one path
parameter and zero, three or seven query pairs. The largest case includes
interleaved list entries. Timing starts after request construction and ends
after collecting the response body. Run the allocation probes separately
from other tests because the allocator counts are process-wide.

```sh
cargo bench --workspace --profile release --features gqlift-axum/ws \
  --bench transport-requests --locked -- \
  --warm-up-time 0.15 --measurement-time 0.6 --sample-size 30 --noplot 'rest-parameters/'
cargo test --workspace --profile release --features gqlift-axum/ws --locked \
  --test contracts --test transport_inputs -- --ignored --nocapture --test-threads=1 \
  rest_parameter_allocations repeated_scalar_allocations
```

The duplicate probe measures binding of already extracted pairs. It checks
that increasing the number of copies of an invalid scalar from 2 to 4,096
does not increase storage. Axum extraction still retains all decoded pairs
for custom handlers. Repeated list values retain their original order.

### MCP tool width

[mcp-width](mcp_width.rs) registers the same integer declarations as the REST
width benchmark, with a constant empty object response. Each case supplies
all arguments in reverse declaration order. Registration and request
construction are outside the timer.

- `direct` calls the registry with pre-parsed `JsonVariables`.
- `rpc` also validates and decodes the JSON-RPC request and builds the response.
- `duplicate` adds an earlier invalid `arguments` field. The last occurrence
  must win and produce the same successful response.

The `transport` cases below exercise in-process Axum dispatch with a real
generated resolver and response serialization.

```sh
cargo bench --workspace --profile release --features gqlift-axum/ws \
  --bench transport-requests --locked -- \
  --warm-up-time 0.15 --measurement-time 0.45 --sample-size 30 \
  --nresamples 10000 --noplot 'mcp-width/|transport/(small|ids|nested)/Mcp'
```

### MCP response encoding

The `mcp-output/` cases send a fixed one-argument request and return 1, 128
or 1,024 rows of prebuilt JSON. Both paths include dispatch, copying the
tool output into the executor buffer and encoding the JSON-RPC response.
`value` serializes the result of `handle_jsonrpc_with_metadata`. `rows` uses
`encode_jsonrpc_with_metadata` directly. Before timing, the benchmark checks
that both responses decode to the same value and retain the original text.

```sh
cargo bench --workspace --profile release --features gqlift-axum/ws \
  --bench transport-requests --locked -- \
  --warm-up-time 0.15 --measurement-time 0.45 --sample-size 30 \
  --nresamples 10000 --noplot 'mcp-output/|transport/(small|ids|nested)/Mcp'
```

### GraphQL envelope validation

The `graphql_fuzz` tests compare POST decoding, normalized GET parameters
and WebSocket subscribe frames with a full JSON parse. They compare the
original raw variable tokens after duplicate key resolution. Invalid JSON
in a GET parameter is a parameter error (422). Invalid JSON in an HTTP
document is a syntax error (400), including when a field type is also wrong.
WebSocket validation counts the outer frame toward the nesting limit and
rejects invalid messages with close code 4400.

```sh
PROPTEST_CASES=100000 PROPTEST_RNG_SEED=47 \
  cargo test --workspace --profile release --features gqlift-axum/ws --locked \
  --test transport_inputs graphql_fuzz
cargo bench --workspace --profile release --features gqlift-axum/ws --locked \
  --bench transport-requests -- --warm-up-time 0.15 --measurement-time 0.45 \
  --sample-size 30 --nresamples 10000 --noplot 'transport/(small|ids|nested|four|escaped)/Graphql'
```

The HTTP benchmark covers POST. On the local release build the extra checks
added about 1–5% to latency across these cases, with unchanged allocation
counts for small, IDs and nested requests. A full validation pass on every
document added 8–17% and allocated 48 extra times for the nested case.

### REST route allocations

`rest_route_allocations` measures a small POST through progressively more
layers using the same operation, endpoint method, resolver and response.
The intermediate routes model the original registration layers with a typed
handler. The probe finishes by running the current `EndpointRouter::route_with`
adapter. The table also includes the original adapter measurement for comparison.

```sh
cargo test --workspace --profile release --features gqlift-axum/ws --locked \
  --test transport_inputs allocations -- --ignored --nocapture --test-threads=1
```

| Configuration | Allocations | Change |
| --- | ---: | ---: |
| Plain Axum POST | 29 | |
| Method routing helper | 33 | +4 |
| Add endpoint extension | 38 | +5 |
| Add route options extension | 45 | +7 |
| Original registered route with erased handler | 46 | +1 |
| Combined registration handler | 34 | −12 |

Both `route` and `route_with` now install the three extensions in one handler
before extraction. For small POST requests, allocated bytes fell from 9,815
to 8,711 and latency fell from 1.61 µs to 1.48 µs. The GET parameter cases
also saved 12 allocations each and took 6–8% less time.

These are local measurements of whole requests, including Axum service
wrapping and extension storage. The differences include interactions
between layers. They do not isolate the cost of cloning each value.
