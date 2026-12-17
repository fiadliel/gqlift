# Choose and run benchmark servers

Run commands from the repository root with Python 3.9 or later and zrk 3.0.0.
Use this guide for prepared binaries, People, users/posts, and external targets.

## Separate builds and preserved binaries

Build the comparison servers before measurement:

```sh
cargo build -p gqlift-bench-http --features server,async-graphql-server,juniper-server \
  --release --bin server --bin async-graphql-server --bin users-posts-server
python3 bench/http/servers/build.py
```

Then pass `--no-build` to each measurement to start, check, measure, and stop
the selected server.

For a before/after comparison, copy the executable after each build and select
it directly; there is no need to replace anything under `target/release`:

```sh
python3 bench/http/run.py run --start-users-posts registered --no-build \
  --server-binary target/http-artifacts/before/users-posts-server \
  --server-metadata 'parent a9cee272; release; server,async-graphql-server' \
  --closed --connections 32 --warmup 3s --duration 10s --repeats 3
```

`--server-binary` works with managed Rust and external targets. For Node it
selects `server.mjs`; retain its adjacent `node_modules` and relative SDL layout.
For .NET, select the DLL and retain its adjacent published dependencies. For
Caliban or graphql-java, select the assembled JAR. A binary hash identifies the
selected file.
The working-copy revision is recorded as harness provenance;
use `--server-metadata` to record that executable's sources and build settings.
For a server started separately, pass `--url` and the appropriate `--workload`.

## Local People server

The Rust servers and their controlled datasets live in
[`servers/rust`](servers/rust/README.md), independently of the user examples.

```sh
python3 bench/http/run.py run --start-people --output target/http-bench/people-document
python3 bench/http/run.py report target/http-bench
```

Managed Rust runs use one build configuration: `gqlift-bench-http`, features
`server,async-graphql-server`, release profile, and the server binaries.
The command above checks JSON, warms up for five seconds, then runs three
30-second samples at 1,000 requests/second with 32 connections.

| Setting | Behavior |
| --- | --- |
| `--no-build` | Reuses the binary after the first build. |
| Default managed URL | A free localhost port, recorded in the manifest. |
| `--url` | Selects a fixed port; an occupied port fails. |
| Existing-server URL | Uses the supplied address, or `http://127.0.0.1:3000/graphql`. |
| `--server-threads 1` | Uses current-thread Tokio; this is the managed default. |
| `--server-threads N` | Selects a larger server worker pool. |
| `--threads` | Configures the generator independently. |

Servers stop on success, failure, or interruption. Managed runs expect Cargo's
default `target` directory. Keep the toolchain, profile, flags, and cache fixed.

On Linux, `--server-cpu N` restricts the server and its child threads to one
allowed logical CPU using OS affinity. The generator stays outside that
restriction. macOS does not offer the same strict affinity API: the one-thread
executor is a useful local configuration, but background timer threads mean it
is not a process-wide CPU quota. Linux affinity applies to native loader timer
threads too. The manifest records execution threads and affinity separately.

Use the patched sibling binary explicitly when available:

```sh
python3 bench/http/run.py run --start-people --no-build \
  --zrk ../zrk/zig-out/bin/zrk --closed --connections 8
```

## async-graphql comparison

The optional `async-graphql-server` binary pins async-graphql 7.2.1 with default
features disabled. It implements the People schema, including mutations, using
the same `Directory`, tenant identity, request-local `gqlift_loader::Loader`,
batch driver, Axum HTTP/1 transport, body limit, execution timeout, response
headers, and media negotiation as the Gqlift benchmark fixture. Serialization and GraphQL
input/output handling use each engine's own implementation. Benchmark fixtures
check identical response JSON before and after measurement.

```sh
# Ordinary async-graphql parsing, validation, and execution on every request.
python3 bench/http/run.py run --start-async-graphql \
  --zrk ../zrk/zig-out/bin/zrk --closed --connections 8 \
  --warmup 3s --duration 10s --repeats 2 \
  --workload bench/http/workloads/dynamic.json \
  --output target/http-bench/async-graphql-normal

# Bounded parsed-document cache; validation still runs on every request.
python3 bench/http/run.py run --start-async-graphql --no-build \
  --async-graphql-cache parsed \
  --zrk ../zrk/zig-out/bin/zrk --closed --connections 8 \
  --warmup 3s --duration 10s --repeats 2 \
  --workload bench/http/workloads/dynamic.json \
  --output target/http-bench/async-graphql-parsed

# Same query, load model, and build configuration against Gqlift.
python3 bench/http/run.py run --start-people --no-build \
  --zrk ../zrk/zig-out/bin/zrk --closed --connections 8 \
  --warmup 3s --duration 10s --repeats 2 \
  --workload bench/http/workloads/dynamic.json \
  --output target/http-bench/gqlift-dynamic
```

The parsed cache holds 1,024 exact-text documents with insertion-order eviction.
It uses async-graphql's public
[`Request::set_parsed_query`](https://docs.rs/async-graphql/7.2.1/async_graphql/struct.Request.html#method.set_parsed_query)
API and clones the cached AST into each request. async-graphql continues to run
its validation and operation selection; this is a parsed-document cache, not a
Gqlift-style validated execution-plan cache. No response data is cached. Tests
warm a document, mutate data, repeat the document, and supply invalid variables
to check that neither results nor variable validation are reused.

Use `document.json` or `dynamic.json` for both engines. `registered.json` uses a
Gqlift operation-name extension and is rejected by the async-graphql runner.
The default async-graphql cache policy is `none`; the manifest and report retain
the selected policy. Labels also identify the loader and its batching delay.

## Loader comparisons

The default async-graphql target uses Gqlift's loader to keep backend scheduling
constant while comparing engines. `--async-graphql-loader native` selects
async-graphql's own `DataLoader`, with a fresh `HashMapCache` per request over the
same workload backend. It uses Tokio to spawn batch tasks. In the People
workload, both loaders call `Directory::fetch` and retain records with `Arc`
handles. Native mutation invalidation clears that request's record cache;
Gqlift invalidates the affected key.

`mise run bench-compare` includes `uncached-async-graphql-native-1000us` and
`cached-async-graphql-native-1000us` alongside the shared-loader baselines.
The users/posts workload has two dependent source waves, so the 1 ms window
applies to the posts batch and then the titles batch. The actual elapsed wait
also depends on timer resolution and scheduling. Each variant must return the
same data, two source batches, and ten unique keys per source.

To run the cached native variant on its own:

```sh
python3 bench/http/run.py run --start-users-posts async-graphql \
  --async-graphql-cache parsed --async-graphql-loader native --loader-delay-us 1000 \
  --closed --connections 32 --server-threads 1 \
  --warmup 3s --duration 10s --repeats 3
```

Gqlift's loader flushes pending loads when execution yields; it has no timed
batching window. This fixture makes sibling loads ready together and uses
sources that yield once, so it favors that scheduling policy. Comparing the
shared and native loaders measures both loader implementation and scheduling.
To examine the configured delay within the native loader, repeat the command
with `--loader-delay-us 0`. Keep the cache policy and load settings fixed.

Juniper also has a `--juniper-loader dataloader` mode. It uses
[`dataloader` 0.18.0](https://docs.rs/dataloader/0.18.0/dataloader/), the crate
used in the [Juniper Book's DataLoader guide](https://graphql-rust.github.io/juniper/advanced/dataloader.html).
Both sources use cached loaders created per request, the Tokio runtime, and
the crate's default yield count of 10. The maximum batch size retains the
crate's default of 200. This is scheduler yielding, not a millisecond delay.
The book's example uses 100 yields; pass `--juniper-yield-count 100` to reproduce
that setting.
Juniper executes normally in this mode, without the Gqlift driver adapter.
Both modes use the same schema, resolvers, source functions, and row types.
The report and manifest record the selected loader and coalescing settings.

```sh
python3 bench/http/run.py run --start-users-posts juniper --juniper-loader dataloader \
  --closed --connections 32 --server-threads 1 \
  --warmup 3s --duration 10s --repeats 3
```

`mise run bench-compare` includes `uncached-juniper-dataloader-10yields`
alongside the existing Juniper/Gqlift-loader target. `--juniper-loader gqlift`
remains the default for standalone Juniper runs. Both modes parse and validate
every request and must pass the same payload and source-counter checks.

The native loader's default batching delay is 1,000 microseconds. Use
`--loader-delay-us 0` to test zero delay explicitly. This changes coalescing
opportunities: it can fragment batches, particularly with multiple executor
threads. A lower delay is not automatically the same backend workload.

`loader-fanout.json` selects 64 unique people through four overlapping root
aliases: 256 logical record demands for 64 unique keys. Run it with
`--people-rows 64`. IDs 1 and 2 keep their demo values, ID 3 remains another
tenant's record, and IDs 4 through 65 are deterministic benchmark records.
This exercises list fanout, simultaneous loads, and request-local memoization;
it is still a synthetic, single-level workload with an immediately ready backend.

```sh
python3 bench/http/run.py run --start-async-graphql --no-build \
  --async-graphql-cache parsed --async-graphql-loader native \
  --loader-delay-us 1000 --people-rows 64 --server-threads 1 \
  --workload bench/http/workloads/loader-fanout.json \
  --zrk ../zrk/zig-out/bin/zrk --closed --connections 8 \
  --warmup 3s --duration 10s --repeats 2 --audit-loaders
```

Repeat with zero delay, with `--async-graphql-loader gqlift` (omit the delay
flag), and with `--start-people` (omit async-graphql options). Keep the query,
dataset, document cache setting, runtime configuration, and load mode fixed.

`--audit-loaders` collects ten separate diagnostic requests before warmup and
after each timed measurement. They report backend call counts, total/unique
keys, and batch sizes. Only these requests enable counters and return a
`benchmarkLoader` response extension; zrk never sends the diagnostics header.
Normal requests have no per-key metrics collection, counter updates, or audit
serialization. There is a disabled-instrumentation branch per backend call.
Audits perturb scheduling and run outside sustained load, so use them to detect
fragmentation rather than treating their exact batching or latency as a measured
property of the uninstrumented throughput runs.

For a representative application test, the next fixture should add dependent
loader waves (for example posts, authors, comments, then comment authors),
variable list sizes, overlapping keys, and controlled asynchronous backend
latency. Track engine/cache policy and native-loader policy as distinct settings.

## External GraphQL servers

These managed targets all expose a real HTTP/1 `POST /execute` port. The runner
and zrk interact only through that port, just as they do with the Rust targets.
They implement the same users/posts SDL and use `users-posts-small.json` without
changing its request or expected response. Each request constructs fresh rows,
uses request-local memoization, and executes two dependent asynchronous sources.
Source counters remain in timed responses. Preflight and post-measurement checks
require the same data, two source batches, and ten unique keys per source.

Install the pinned runtimes with mise and build the servers:

```sh
mise install
mise run bench-servers
```

Tool versions live in `mise.toml`. Lockfiles pin Node, Go, and .NET dependencies;
Scala and Java sources pin direct Maven dependencies. The build helper uses the
mise JVM, disables the Scala compilation server, and keeps artifacts under
`target/http-servers/`.

Scala CLI packages both JVM adapters, including the shared SDL. External
builds finish before measurement and don't require Rust.

After changing the SDL, regenerate the checked-in gqlgen executor with
`mise run bench-gqlgen-generate`, then rebuild.

| Target | Engine version | Default preparation policy | Request-local loading |
| --- | --- | --- | --- |
| `grafast` | 1.2.0 | Validated document cache and Grafast operation plans | Native `loadMany`/`loadOne` steps |
| `mercurius-jit` | 16.12.1 | Mercurius document cache, `jit: 1` | DataLoader 2.2.3, default scheduling |
| `graphql-js` | 16.15.0 | Parse and validate every request | Same DataLoader and resolvers as Mercurius |
| `graphql-yoga` | 6.1.1 | Native parser and validation caches | DataLoader 2.2.3, same resolvers as GraphQL.js |
| `hotchocolate` | 16.7.7 | Native document and prepared operation caches | Native GreenDonut loaders and execution scopes |
| `caliban` | 3.2.1 | Parse and validate every request | Native ZQuery data sources, batched execution |
| `graphql-java` | 26.2 | Parse and validate every request; optional 1,024-entry validated document cache | Native java-dataloader 6.0.0, default engine dispatch |
| `gqlgen` | 0.17.98 | Validated document cache and generated executor | dataloadgen 0.0.10, 1,000 us batching window |

The Node targets share Fastify 5.12.8 and a thin route around each engine's
execution API. gqlgen uses Go's `net/http` and its normal operation-context and
execution APIs. Yoga uses its Fastify integration. Hot Chocolate runs on Kestrel
and executes through its native request executor. Caliban uses the JDK HTTP
server with virtual request threads and the Caliban interpreter on ZIO. GraphQL
input coercion, execution, and response encoding remain engine-specific. Each
source yields once per batch: `setImmediate` in Node, `runtime.Gosched` in Go,
`Task.Yield` in .NET, and `ZIO.yieldNow` in Caliban. This simulates asynchronous
work without backend latency.

graphql-java also uses the JDK HTTP server with virtual request threads, Jackson
2.23.0 for JSON, and `AsyncExecutionStrategy` with native DataLoader dispatch.
Execution starts on a fixed compute pool sized by `--server-threads`; each source
batch queues its completion on that pool, providing an asynchronous boundary
without a timer or backend latency. HTTP handlers wait outside the compute pool.
This direct engine adapter fits the existing thin-adapter comparisons; DGS would
instead add a Spring application framework to the comparison.

Grafast uses actual plan resolvers and native batch steps, rather than running
ordinary graphql-js resolvers through a fallback. Mercurius uses its actual
GraphQL JIT path after the first requests. No target caches response data.

For a comparison with warm document caches in the Node and Go targets:

```sh
for engine in grafast mercurius-jit graphql-js graphql-yoga gqlgen; do
  python3 bench/http/run.py run --start-external "$engine" --no-build \
    --external-cache prepared --server-threads 1 \
    --closed --connections 32 --warmup 3s --duration 10s --repeats 3 \
    --output "target/http-bench/external-$engine-prepared"
done
python3 bench/http/run.py report target/http-bench
```

Omit `--no-build` to install/build the selected target automatically. Managed
targets choose a free port automatically; use
`--url http://127.0.0.1:3001/execute` to request a fixed port. Existing-server
and remote generator modes work with these targets too.

`--external-cache prepared` enables each engine's bounded preparation cache:

| Engine | Cached work |
| --- | --- |
| graphql-js | Up to 1,024 validated documents. |
| Grafast | Validated documents and reusable operation plans. |
| Mercurius | A 1,024-entry cache retaining JIT compilation. |
| gqlgen | A 1,024-entry LRU. |
| Yoga | Parsed documents and validation results in 1,024-entry caches. |
| Hot Chocolate | Native 1,024-entry document and operation caches. |
| graphql-java | Parsed and validated documents through a synchronized insertion-order `PreparsedDocumentProvider` cache. |

These policies remove different preparation work from steady-state measurements.
They don't cache response data. graphql-java still selects operations, binds
variables, and executes fresh resolvers and loaders.

Compare with `--start-users-posts prepared` at identical load settings.
Registered execution has its own preparation label.

`--external-cache none` includes parsing/validation on every request for
graphql-js, graphql-yoga, Grafast, gqlgen, Caliban, and graphql-java; Grafast also
replans. Compare those with
`--start-users-posts unprepared` and ordinary async-graphql. Mercurius JIT
and Hot Chocolate require retained caches, so `none` is rejected for both.
Caliban supports only `none`; `prepared` is rejected. Preflight
requests warm the caches and trigger Mercurius compilation even with no timed
warmup. For clustered Node targets, each worker executes and verifies the workload
twice before listening. The runner waits for all workers before HTTP validation
and measurement.

### Processor budgets

`--server-threads` sets a runtime processor budget:

| Runtime | Setting |
| --- | --- |
| Node | One single-threaded worker process per thread, sharing the port through `node:cluster`. |
| Go | `GOMAXPROCS`, limiting simultaneous execution. |
| .NET | `DOTNET_PROCESSOR_COUNT`. |
| JVM | `-XX:ActiveProcessorCount`, affecting compute pools and other defaults. |

These aren't strict OS-thread limits. JVM HTTP handlers use virtual threads,
and runtime helper threads differ. On Linux, `--server-cpu` restricts the whole
process to one allowed logical CPU.

Record CPU budgets, loader timers, and preparation policies with results.

gqlgen's loader delay can be changed with `--external-loader-delay-us`, including
zero as a separate diagnostic. Zero can fragment batches and fail the fixture's
expected counters. A timer-based loader's latency is part of its result; it does
not establish an engine execution-speed difference. Node's DataLoader uses its
default post-promise scheduling, while Grafast batches through its execution plan.

Hot Chocolate uses a 250 µs batch settling time by default. Settling requires a
batch to receive no new keys for that period before it becomes eligible for
dispatch. To disable the timed quiet period, use `--hotchocolate-settle-us 0`.
Zero still requires the batch to be observed unchanged between two scheduler
evaluations. The maximum batch wait remains 50,000 µs in both configurations.
The server reports both values, and the runner verifies that the requested
settling value reached the server before measuring it.

For a controlled diagnostic, build once and run each setting separately with
the same cache, workload, runtime budget, and warmup:

```sh
python3 bench/http/servers/build.py --server hotchocolate
for settle in 250 0; do
  python3 bench/http/run.py run --start-external hotchocolate --no-build \
    --hotchocolate-settle-us "$settle" --external-cache prepared \
    --closed --connections 32 --server-threads 1 \
    --warmup 5s --warmup-rounds 12 --duration 10s --repeats 3
done
python3 bench/http/servers/check.py --server hotchocolate --hotchocolate-settle-us 0
```

The standard comparison retains 250 µs. A zero-settling run must pass the same
payload and batch-count checks; its production suitability depends on how
requests arrive and the cost of backend calls.

The manifest and report retain engine/cache/loader policy, runtime and package
versions, execution threads, affinity, source hashes, build and launch commands,
warmup duration and round count, and the actual preflight response. Use the
same offered rate for latency comparisons, and alternate target order for throughput measurements. These are
thin benchmark adapters over one synthetic workload, not rankings of complete
production server stacks.

Adapter checks (in addition to the Python harness tests below):

```sh
mise exec -- npm --prefix bench/http/servers/node test
python3 bench/http/servers/check.py  # Built external servers; real HTTP checks.
python3 bench/http/servers/check.py --server graphql-java --cache none
python3 bench/http/servers/check.py --server graphql-java --cache prepared
cd bench/http/servers/gqlgen
GOMODCACHE="$PWD/../../../../target/http-servers/go-mod" \
GOCACHE="$PWD/../../../../target/http-servers/go-build" \
GOTOOLCHAIN=local mise exec -- go test -mod=readonly ./...
```

Implementation references: [Grafast batch steps](https://grafast.org/grafast/standard-steps/loadMany/),
[Mercurius JIT options](https://github.com/mercurius-js/mercurius/blob/v16.12.1/docs/api/options.md),
[gqlgen configuration](https://gqlgen.com/config/),
[Yoga parsing and validation caches](https://the-guild.dev/graphql/yoga-server/docs/features/parsing-and-validation-caching),
[Hot Chocolate DataLoader](https://chillicream.com/docs/hotchocolate/fetching-data/dataloader),
[Caliban query optimization](https://ghostdogpr.github.io/caliban/docs/optimization.html),
[graphql-java batching](https://www.graphql-java.com/documentation/batching/),
and [graphql-java document caching](https://www.graphql-java.com/documentation/execution/).

Run just the Java comparison (defaults to uncached, with JVM warmup):

```sh
python3 bench/http/run.py run --start-external graphql-java \
  --closed --connections 32 --warmup 5s --warmup-rounds 12 --duration 10s --repeats 3
python3 bench/http/run.py run --start-external graphql-java --no-build \
  --external-cache prepared --closed --connections 32 \
  --warmup 5s --warmup-rounds 12 --duration 10s --repeats 3
```

## Workloads and other servers

| Fixture | People execution path | Cross-server use |
| --- | --- | --- |
| `workloads/registered.json` | Compiled lookup by operation name, no query document | Requires equivalent operation registration |
| `workloads/document.json` | Cached document lookup, then compiled execution | Ordinary GraphQL request; document is registered in Gqlift |
| `workloads/dynamic.json` | Cached interpreted execution; differs from registered documents | Ordinary GraphQL request |

All three return the same two people and fields. The dynamic document omits the
registered query's conditional `note` selection and has different variable
definitions, so it cannot match the registered operation. Warmup and response
checks populate the document cache: these are steady-state measurements, not
preparation-miss measurements. Changing variables does not force cache misses.
The People server's document cache currently holds 1,024 entries.

For an existing server, supply its URL and a fixture for its schema/data:

```sh
python3 bench/http/run.py run \
  --url http://127.0.0.1:4000/graphql --label other-server \
  --workload bench/http/workloads/dynamic.json \
  --server-metadata 'revision abc123; 4 worker threads; warm document cache' \
  --output target/http-bench/other-dynamic
```

A fixture contains `request` (the GraphQL JSON envelope) and `expected` (the exact
successful GraphQL JSON value). Object key order is ignored; list order matters.
HTTP redirects are rejected, and the runner contacts the URL directly without
environment proxy settings. Custom authentication headers are not supported yet.

Expected JSON is checked before and after every measurement. zrk gates HTTP and
transport errors during load, but it does not inspect every GraphQL response
body. A transient GraphQL error returned with HTTP 200 can therefore escape
these checks. Use deterministic read workloads and inspect server error telemetry
when making performance claims. No response cache should bypass execution.

