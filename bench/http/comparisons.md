# Compare HTTP implementations

Run commands from the repository root. You need Python 3.9 or later and
zrk 3.0.0. The runners check responses and stop managed servers automatically.

## One-command comparison

```sh
mise run bench-compare
```

The command builds release Rust servers once and compares Gqlift,
async-graphql, and Juniper 0.18.0 on the same users/posts workload.

| Group | Preparation and loaders |
| --- | --- |
| Uncached | Parses and validates each request. Includes Juniper with Gqlift and DataLoader variants. |
| Cached | Gqlift prepared execution and async-graphql parsed-document caching; async-graphql still validates. |
| Native async-graphql loader | Included in both groups with a 1 ms window, labeled `async-graphql-native-1000us`. |

Baseline async-graphql uses Gqlift's request-local loader. The Juniper adapter
drains executor self-wakes before flushing to preserve a dependency wave.

Each target uses one executor thread, 32 connections, a three-second warmup,
and three ten-second closed-loop measurements.

To give every target the same larger processor budget, pass `--server-threads`.
Scale the load generator with it so that zrk doesn't become the bottleneck:

```sh
mise run bench-compare --all --server-threads 2 --threads 4 --connections 64
```

Each runtime applies the budget in its own way; see
[server setup](servers.md#processor-budgets). macOS can't pin threads to cores,
so the scheduler may mix core types between runs.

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

The command compares generated Gqlift endpoints with direct Axum handlers for
GET and POST. Both modes share one binary and the same successful workload:

- Immutable in-memory records, lookups, and greeting function.
- Path, query, and JSON inputs.
- A response encoded on each request, including nullable text and Unicode.

Gqlift uses strict bindings and root projection; Axum uses Serde inputs and
outputs. There's no database, loader, authentication, cache, TLS, or compression.
Error formats differ and aren't timed. Focused tests check success, defaults,
missing records, and common invalid inputs. This differs from users/posts.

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

