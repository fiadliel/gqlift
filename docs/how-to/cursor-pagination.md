# Expose a cursor-paginated connection

Add forward cursor pagination with ordinary GraphQL types and Rust models.
The result follows the [Cursor Connections specification](https://relay.dev/graphql/connections.htm).

Start with generated resolver contracts and a data source you can read in a
stable order. The [runnable example](../../examples/cursor-connections/README.md)
uses an in-memory list.

## 1. Define the connection in `schema.graphql`

Declare `PersonConnection`, `PersonEdge`, `PageInfo`, and a root query
accepting `first: Int! = 2` and `after: String = null`:

- Making `first` non-null with a default (`Int! = 2`) uses `2` when omitted
  while rejecting an explicit `first: null` during variable coercion.
- See [examples/cursor-connections/schema.graphql](../../examples/cursor-connections/schema.graphql)
  for the complete SDL.

## 2. Bind connection objects to plain Rust structs

On `schema::Models`, bind the connection, edge, page-info, and person models
to your Rust structs. Expose their members with `fields!`:

- Use `edges = |connection| connection.edges.clone()` for the edge list.
- Use `node = |edge| edge.node` when `Person` implements `Copy`.
- Derive `Clone` for `PersonEdge` and `PageInfo`, as in the example.

For shared or embedded models, follow [Expose model fields](expose-model-fields.md).

## 3. Select `first + 1` rows in the root resolver

Inside `resolve_people`:

1. Validate `first` (reject negative values and apply an application cap such
   as `100`; `0` is valid).
2. Decode `after` into a key boundary (using an opaque, versioned token such as
   `person:v1:2`). Return an `invalid_cursor` `ResolverError` on malformed
   tokens.
3. Query rows strictly after the key in deterministic order with a unique
   tie-breaker (`WHERE id > $1 ORDER BY id LIMIT $2` with `first + 1`).
4. If more than `first` rows return, drop the extra row and set
   `hasNextPage = true`; otherwise `hasNextPage = false`.
5. Derive `startCursor` and `endCursor` from the first and last returned edges
   (`None` for an empty page).

## Verify with the example

From the repository root, run the in-memory cursor-connections example:

```sh
cargo run -p gqlift-example-cursor-connections
cargo run -p gqlift-example-cursor-connections -- '{"after":"person:v1:2"}'
cargo run -p gqlift-example-cursor-connections -- '{"first":0}'
```

The first call returns IDs `1` and `2` with `hasNextPage: true` and
`endCursor: "person:v1:2"`; the second returns ID `3` with `hasNextPage: false`;
the third returns an empty `edges` list with `hasNextPage: true`.

## Related guides

- [Use Diesel with async resolvers](diesel-async.md) for a PostgreSQL-backed
  connection with lookahead-driven `totalCount`.
- [Build compiler and generated API](../reference/compiler.md#fields-macro)
  for `fields!` syntax and output contracts.
