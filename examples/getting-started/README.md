# First-query example

Run a registered GraphQL query without an HTTP server:

```sh
cargo run -p gqlift-example-getting-started -- '{"name":"Ada"}'
```

```json
{"data":{"greeting":"Hello, Ada!"}}
```

Run from the repository root with Rust 1.100 or later. Follow
[Run your first GraphQL query](../../docs/tutorials/getting-started.md) to
create an interpreted CLI file by file. Continue through the
[tutorial sequence](../../docs/README.md#tutorials) to add HTTP and compile an
operation. This example's `src/main.rs` uses `greet::run` to validate variables,
execute, and return an owned JSON response. Use `run_into` to reuse an output buffer, or
`decode`, `Storage`, `execute`, and `encode_into` to reuse model storage.

To start an HTTP server, follow
[Serve your API over HTTP](../../docs/tutorials/serve-graphql.md).
