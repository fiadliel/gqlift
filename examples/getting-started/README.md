# First-query example

Run a runtime GraphQL query without an HTTP server:

```sh
cargo run -p gqlift-example-getting-started -- '{"name":"Ada"}'
```

```json
{"data":{"greeting":"Hello, Ada!"}}
```

Run from the repository root with Rust 1.100 or later. Follow
[Run your first GraphQL query](../../docs/tutorials/getting-started.md) to
create the same runtime-query CLI file by file. Continue through the
[tutorial sequence](../../docs/README.md#tutorials) to add HTTP and compile an
operation. This example's `src/main.rs` validates the supplied variables,
runs the greeting resolver, and prints the JSON response.

To start an HTTP server, follow
[Serve your API over HTTP](../../docs/tutorials/serve-graphql.md).
