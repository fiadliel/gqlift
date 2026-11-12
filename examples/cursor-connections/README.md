# Cursor Connections example

Implement a forward-paginated connection using ordinary SDL, application models,
and generated member resolvers. Run from the repository root with Rust 1.100 or
newer:

```sh
cargo run -p gqlift-example-cursor-connections
cargo run -p gqlift-example-cursor-connections -- '{"after":"person:v1:2"}'
```

The first command returns Ada and Grace with `hasNextPage: true`. The second
returns Margaret with `hasNextPage: false`. Clients obtain the next `after` value
from the preceding response's `pageInfo.endCursor`.

Follow [Expose a cursor-paginated connection](../../docs/how-to/cursor-pagination.md)
for the schema, model bindings, behavior, and backend boundary.

| File | Purpose |
| --- | --- |
| [schema.graphql](schema.graphql) | Connection, edge, page metadata, and forward arguments |
| [operations.graphql](operations.graphql) | Registered query selecting the standard fields |
| [build.rs](build.rs) | Ordinary schema generation, without pagination configuration |
| [src/main.rs](src/main.rs) | Application models, resolvers, bounded row selection, and response tests |

Run the behavior checks with
`cargo test -p gqlift-example-cursor-connections`.
