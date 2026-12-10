# Rust HTTP benchmark servers

This unpublished workspace package owns the controlled People and users/posts
fixtures, loader counters, dataset controls, executor settings, and async-graphql
comparison adapters. Its People fixture is an independent copy of the demo
application so benchmark instrumentation stays out of the user examples.

The [HTTP runner](../../README.md) builds and starts these binaries:

```sh
cargo build -p gqlift-bench-http --features server,async-graphql-server --release --bins
```

They are written to `target/release/`. The shared users/posts SDL also supplies
the Node, Go, .NET, and JVM comparison servers in adjacent directories.

`rest-server` selects a generated Gqlift REST endpoint or a direct Axum handler
through `GQLIFT_REST_MODE=gqlift|axum`. Both serve GET and POST `/people/{id}`
using the same backend and successful response. `mise run bench-rest` builds and
compares both implementations with precise process CPU accounting; see the
[REST comparison](../../comparisons.md#rest-versus-direct-axum).

Run fixture, transport, cache, and comparison tests with:

```sh
cargo test -p gqlift-bench-http --features server,async-graphql-server
```

The users/posts comparison includes Juniper 0.18.0 with the `juniper-server`
feature. Select it with `--start-users-posts juniper` in the HTTP runner.
Ordinary async resolvers use either the shared request-local Gqlift loader
(default) or `--juniper-loader dataloader`, following the Juniper Book with
cached `dataloader` 0.18.0 loaders and Tokio. The yield count defaults to the
crate's 10; `--juniper-yield-count 100` selects the book's example setting.
Both modes parse and validate each request.
