# Choose a load model

Use these settings to distinguish offered request rate, latency, and
concurrency-limited throughput. Run commands from the repository root.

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

