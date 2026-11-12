# Use Diesel with async resolvers

Connect a PostgreSQL database to Gqlift using
[diesel-async](https://docs.rs/diesel-async/0.9.2/diesel_async/) and a `bb8`
connection pool without holding connections across child resolvers or
deadlocking small pools.

## 1. Keep the pool on `&self` and release connections early

Store your `bb8::Pool<AsyncDieselConnectionManager<AsyncPgConnection>>` on your
`Api` type (`&self`) and check out a connection only for the duration of each
repository query:

- Await the SQL query, map rows into ordinary Rust models, and drop the pooled
  connection **before** returning from the parent resolver.
- Never hold a pooled connection while awaiting descendant resolvers; a parent
  holding a connection while children wait for another connection deadlocks
  under load.

## 2. Batch relationships with `gqlift-loader`

Implement `gqlift_loader::Source` on a lightweight handle holding a clone of
the pool, and fetch all requested keys in one `eq_any` SQL query filtered by
the request's tenant:

```rust,ignore
use diesel::prelude::*;
use diesel_async::RunQueryDsl;

let rows = teams::table
    .filter(teams::tenant_id.eq(request.tenant_id))
    .filter(teams::id.eq_any(keys))
    .load::<TeamRow>(&mut conn)
    .await?;
```

Construct a fresh `Loader` for every request so tenant-scoped rows are never
cached across requests.

## 3. Use lookahead to skip optional aggregate queries

Enable `.lookahead("Query.people")` in `build.rs`, then check
`cx.lookahead.has_field("totalCount")` before issuing a `COUNT(*)` query. When
a client omits `totalCount` (or skips it with `@include(if: false)`), no count
query runs.

## 4. Commit mutations before invalidating loaders

Inside a mutation resolver that updates multiple tables:

1. Run the writes inside `AsyncConnection::transaction`.
2. Commit and drop the pooled connection before returning the updated model.
3. Call `cx.loaders.<name>.invalidate(&key)` after commit so any selected child
   field or later serial mutation root loads fresh data from PostgreSQL.

## Run the full example

The repository includes a complete PostgreSQL + `diesel-async` + JWT
authentication example with cursor pagination, batched teams, field guards,
lookahead, and cancellation tests. See
[examples/diesel-async/README.md](../../examples/diesel-async/README.md) for
database setup, CLI/HTTP commands, and ignored PostgreSQL test instructions.

## Related guides

- [Batch backend reads with `gqlift-loader`](batch-reads.md)
- [Expose a cursor-paginated connection](cursor-pagination.md)
- [Transact compound mutations](transact-mutations.md)
