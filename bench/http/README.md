# HTTP load tests

Use Python 3.9+ and zrk **3.0.0**. No Python packages are required. Run commands
from the repository root. The runner checks the zrk version before starting.

## One-command comparison

```sh
mise run bench-compare
```

Builds the release Rust servers once and compares Gqlift, async-graphql, and
Juniper 0.18.0 on the same users/posts workload. The uncached group parses and
validates every request. The baseline async-graphql entries share Gqlift's
request-local loader. Both cache groups also include an async-graphql native
loader variant with an explicit 1 ms batching window, labeled
`async-graphql-native-1000us`. The cached group includes Gqlift's prepared
execution and async-graphql's parsed document cache; async-graphql still validates
each request. Juniper appears only in the
uncached group, with both Gqlift and DataLoader loader variants. Its Gqlift-loader
adapter drains executor queue self-wakes before flushing
loads so Juniper's polling budget does not fragment a dependency wave.
Each target uses one executor thread, 32 connections, a three-second warmup,
and three ten-second closed-loop measurements. The runner checks responses
and stops servers automatically.

To include GraphQL.js, graphql-yoga, Grafast, Mercurius JIT, gqlgen,
Hot Chocolate, Caliban, and graphql-java:

```sh
mise run bench-compare --all
```

This also installs and builds the pinned external adapters before timing.
Results have separate `uncached-` and `cached-` labels. Mercurius JIT and
Hot Chocolate appear only in the cached group; Caliban appears only in the
uncached group. Cached execution uses each engine's own preparation and loader
scheduling. These are HTTP adapter comparisons on a synthetic workload.
Gqlift's registered execution is available through the detailed runner below.

JVM and .NET targets receive **12 five-second warmup rounds** before measurement.
Increase these with `--jit-warmup 10s --jit-warmup-rounds 20`. The other targets
use `--warmup 3s --warmup-rounds 1` by default. Each round has its own artifacts,
is validated separately, and is excluded from reported measurements. A failed
round stops that target. Fixed warmup durations do not prove JIT convergence;
inspect the warmup summaries and increase the budget when throughput is still
changing.

Every invocation saves logs and measurements in a new timestamped directory
under `target/http-bench/` and reports only that invocation. Builds reuse stable
caches. Add `--no-build` to skip builds when the binaries already match your
checkout. For custom load settings, use the detailed runner below.

Select a patched load generator with
`mise run bench-compare --all --zrk target/http-servers/zrk-patched`.

## REST versus direct Axum

```sh
mise run bench-rest
```

This builds `rest-server` once and compares Gqlift's generated OpenAPI endpoint
with ordinary Axum `Path`/`Query`/`Json` handlers for GET and POST. Both modes use
the same binary, immutable in-memory records, backend lookup, greeting function,
request inputs, and successful JSON response. The response is constructed and
encoded on every request; it includes nullable text, escaping, and Unicode.
There is no database, loader, authentication, response cache, TLS, or compression.
Gqlift uses `EndpointRouter`, strict bindings, generated execution, and root
projection. Axum uses Serde inputs/output. Error response formats differ and
are not timed; focused tests check successful results, defaults, missing records,
and common invalid inputs. This is a different workload from users/posts.

Defaults match the GraphQL comparison: 32 connections, two generator threads,
one server executor thread, three-second warmup, and three ten-second closed-loop
measurements per implementation/method. GET runs Gqlift then Axum; POST reverses
that order. Use `--rate 10000` for fixed-rate open-loop measurements (latency from
scheduled send), `--method GET` to focus one method, and `--no-build` to reuse the
binary. All other load settings and `--zrk` can be overridden:

```sh
mise run bench-rest --zrk target/http-servers/zrk-patched
mise run bench-rest --no-build --rate 10000 --duration 30s
```

Measurements include cumulative **server CPU time per completed request**:
`proc_pid_rusage` on macOS and `/proc/PID/stat` on Linux. User plus system CPU
includes every server thread and excludes the generator and separate warmup.
Counters immediately bracket the timed generator invocation, so small generator
startup/drain costs are included. This is process CPU accounting, not smoothed
`ps` utilization, wall-clock latency, or a strict CPU quota. macOS has no affinity
setting here. Linux CPU counters have clock-tick resolution.

Raw summaries, CPU deltas, exact response checks, manifests, executable hashes,
build/source provenance, and the CSV/JSON report are saved under a fresh
`target/http-bench/rest-*` directory. Compare matching methods and load settings;
use several rates and repeat in separate server processes for capacity claims.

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

Managed runs build only `gqlift-bench-http`, features
`server,async-graphql-server`, release profile, binaries `server` and
`async-graphql-server` and `users-posts-server`. They use one configuration for comparisons. The command
above starts a fresh Gqlift server, checks the expected JSON, runs a separate
five-second warmup, then measures three 30-second runs at 1,000 requests/second
over 32 connections. It stops its server even when a run fails or is interrupted.
Use `--no-build` with `--start-people` to reuse the release binary after the first
build. Keep the compiler, target, profile, flags, and cache fixed across comparisons.
Managed runs choose a free localhost port by default and record the selected URL
in the manifest and load-generator commands. Use `--url` to select a fixed port;
an occupied explicit port is rejected with an explanation. Existing-server runs
keep their supplied URL (or default to `http://127.0.0.1:3000/graphql`).
The managed server currently expects Cargo's default `target` directory.
Managed runs default to `--server-threads 1`, selecting a current-thread Tokio
runtime in both binaries. The generator's `--threads` setting is independent.
Use `--server-threads N` to compare a larger worker pool explicitly.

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

`mise.toml` pins Node 26.8.2, Go 1.27.3, .NET SDK 10.0.402,
Temurin Java 25 LTS (25.0.5.1+2), and Scala CLI 1.19.0. Caliban uses Scala
3.10.1. Node has an npm lockfile, Go has `go.mod` and `go.sum`, and .NET has
`packages.lock.json`. The Scala and Java sources pin their direct Maven dependencies.
Scala CLI also compiles and packages the Java-only adapter, embedding the shared
users/posts SDL in its JAR; no additional build tool or Scala runtime is needed.
Dependency caches, .NET Release output, and the assembled JVM JARs stay under
`target/http-servers/`. The build helper uses the mise JVM and disables the Scala
compilation server. Builds finish before the HTTP measurement process starts.
The generated gqlgen executor is checked in; after changing the shared SDL,
run `mise run bench-gqlgen-generate` and rebuild. These external targets do not
require a Rust build.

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

`--external-cache prepared` retains up to 1,024 validated documents for
graphql-js/Grafast, a 1,024-entry Mercurius cache, or a 1,024-entry gqlgen LRU.
Yoga retains parsed documents and validation results in bounded 1,024-entry
caches; Hot Chocolate uses native 1,024-entry document and operation caches.
graphql-java uses `PreparsedDocumentProvider` with a synchronized, bounded,
insertion-order cache of parsed and validated documents. It still selects the
operation, coerces variables, and executes fresh resolvers and loaders on every
request. This cache holds neither response data nor compiled execution plans.
Grafast can reuse its operation plan when the cached document is reused;
Mercurius retains JIT compilation. These are different engine optimizations,
even when parsing and document validation are outside the measured steady state.
Use `--start-users-posts prepared` for the corresponding Gqlift cached dynamic
comparison, keeping the load settings identical. Registered execution is a
separately labeled preparation policy.

`--external-cache none` includes parsing/validation on every request for
graphql-js, graphql-yoga, Grafast, gqlgen, Caliban, and graphql-java; Grafast also
replans. Compare those with
`--start-users-posts unprepared` and ordinary async-graphql. Mercurius JIT
and Hot Chocolate require retained caches, so `none` is rejected for both.
Caliban supports only `none`; `prepared` is rejected. Preflight
requests warm the caches and trigger Mercurius compilation even with no timed
warmup; this harness measures steady state, not startup or compilation latency.

The Node targets require `--server-threads 1`, meaning one event loop. For
gqlgen the flag sets `GOMAXPROCS`, which limits simultaneous Go execution rather
than goroutine count. Hot Chocolate sets `DOTNET_PROCESSOR_COUNT`; Caliban and
graphql-java set `-XX:ActiveProcessorCount`, which controls their compute pools
and other JVM defaults. These are runtime processor budgets, not strict limits
on OS threads. Both JVM adapters use virtual threads for HTTP handlers waiting
for execution. Native runtime helper threads still differ. On Linux,
`--server-cpu` restricts the whole process to one allowed logical CPU. Equal
ports and request data do not by themselves equalize CPU budgets, loader timers,
or preparation policies. Record those policies when comparing results.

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

## Load shapes and interpretation

```sh
# Find the region where latency rises; use interval rows rather than the
# aggregate histogram to understand the relationship between rate and latency.
python3 bench/http/run.py run --start-people --no-build \
  --rate 100:20000 --duration 60s --repeats 1

# Compare servers at the same offered rate, with an optional latency gate.
python3 bench/http/run.py run --start-people --no-build \
  --rate 5000 --duration 30s --slo-p99 20ms

# Explore the concurrency-limited throughput ceiling.
python3 bench/http/run.py run --start-people --no-build --closed
```

`--closed` reports round-trip latency; fixed-rate/ramp modes report latency from
the scheduled send time. Keep these modes separate. Zero completed requests,
HTTP/transport errors, and zrk SLO failures fail the batch and retain artifacts.
`run --warmup 0` skips timed warmup, but preflight still warms the query cache.
For `run`, `--warmup` is the duration of each round (default five seconds),
and `--warmup-rounds` defaults to 12 for JVM/.NET and 1 for other targets.
Use `compare --jit-warmup 0` to skip JVM/.NET timed warmup.

The report labels the latency clock explicitly (`round-trip` or
`scheduled-send`), lists each batch separately, and shows median run throughput and its
range, median run percentiles, achieved/target rate ratio, and maximum schedule
lag. It does not merge or average histograms. PASS means response checks and
configured gates passed; it does not establish that the offered rate was met.
Check rate ratio, lag, and client CPU headroom. A growing backlog can make a
latency result unusable even without HTTP errors.

Use the same schema, data, operations, responses, worker/CPU budget, protocol,
compression policy, and cache policy for each server. Alternate server order to
reduce thermal and background-load bias. The People demo's shared directory
mutex and record cloning are part of its result; use a dedicated immutable
fixture before attributing scaling limits to the GraphQL engine. A static JSON
HTTP baseline and explicit uncached-preparation mode remain future additions.

## Separate machines with Rex and Tailscale

The HTTP target and generator location are independent. The runner can execute
on any generator machine with Python, zrk, and a checkout containing this harness.
Use the target machine's reachable Tailscale address as `--url`. `localhost`
always means the **generator** machine.

Start the target server on its own machine, binding to its Tailscale address:

```sh
cargo build -p gqlift-bench-http --features server --release --bin server
GQLIFT_ADDR=100.x.y.z:3000 target/release/server
```

Configure a Rex host and create/select a session on the generator machine. Then:

```sh
python3 bench/http/run.py remote \
  --host loadbox --session session:GENERATOR_SESSION \
  --directory /srv/gqlift -- \
  --url http://server-name.your-tailnet.ts.net:3000/graphql \
  --label gqlift-remote --workload bench/http/workloads/dynamic.json \
  --server-metadata 'target revision abc123; 4 workers; Tailscale direct' \
  --output target/http-bench/remote-dynamic
```

The launcher verifies that Rex resolves to another machine, then opens a
background tab in the explicit remote session and prints its IDs. It changes
directory explicitly and runs the same harness there. It does not deploy source,
copy files, install tools, configure Tailscale, or create sessions. Paths and
tools must exist on that machine. Add `--dry-run` before `--` to inspect the
command without contacting Rex.

Artifacts remain on the generator. Inspect the pane with:

```sh
rex -S loadbox capture -s session:GENERATOR_SESSION -b block:RETURNED_BLOCK --trim
rex -S loadbox block call -s session:GENERATOR_SESSION -b block:RETURNED_BLOCK process
```

Run `report` on that machine to read its artifacts, or copy the batch directories
back using your preferred file-transfer tool. To interrupt a remote run, send
Ctrl-C to its pane; disconnecting the local launcher does not stop the remote
job. Rex carries control traffic only; the HTTP workload travels directly from
generator to target. Tailscale encryption and direct/relay routing affect the
measurement, so record the path and keep it consistent. Compare against local
runs separately, and monitor generator/server CPU to identify the limiting host.

## Harness checks

```sh
python3 -m unittest discover -s bench/http -p 'test_*.py'
```

Historical results and investigation notes are kept in the sibling
[development archive](../../../gqlift-development-notes/bench/http/README.md).
Run its reproduction commands from the Gqlift checkout and use the
recorded source revisions when required.
