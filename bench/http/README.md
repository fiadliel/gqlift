# HTTP load tests

Compare GraphQL implementations or Gqlift REST endpoints with direct Axum
handlers. The harness builds servers, checks their responses, and saves raw
measurements for each run.

## Run a comparison

Use Python 3.9 or later and zrk 3.0.0. Run commands from the repository root:

```sh
mise run bench-compare
```

This compares the Rust GraphQL servers. To include the external adapters, use
`mise run bench-compare --all`. For fixed REST endpoints versus direct Axum, use
`mise run bench-rest`.

See [comparison setup and defaults](comparisons.md) before interpreting results.

## Choose your task

| Task | Guide |
| --- | --- |
| Compare GraphQL engines or REST implementations | [Comparisons](comparisons.md). |
| Reuse binaries, configure loaders, or select a server | [Server setup](servers.md). |
| Set a request rate or concurrency and interpret latency | [Load models](load-models.md). |
| Separate server and generator machines | [Remote runs](remote.md). |
| Run harness checks | [Harness checks](remote.md#harness-checks). |

## Read the results

Each invocation saves logs and measurements under a new `target/http-bench/`
directory. Compare matching workloads, cache modes, load settings, and CPU
budgets. Synthetic HTTP results don't predict application capacity on their own.

Use the [benchmark catalog](../README.md) for compile, allocation, and execution
probes.
