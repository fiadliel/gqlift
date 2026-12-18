# Batch backend reads with `gqlift-loader`

Combine independent backend lookups into batches and reuse repeated reads
within a request. This guide connects an existing backend to Gqlift loaders.

## Prerequisites

You need generated resolver contracts and a backend that can fetch several
keys at once. Add `gqlift-loader` to `[dependencies]` in `Cargo.toml`.

The snippets use application-defined `Database`, `Request`, `TenantId`, `User`, and
`DbError` types. For a complete working path, follow the
[loading tutorials](../tutorials/domain-models.md).

## 1. Implement `Source` for a backend

Implement `gqlift_loader::Source` for each batchable lookup. `fetch` receives
the data specified by `Source::Context` and a deduplicated slice of requested
keys. It returns keyed outcomes in any order. This example uses the tenant ID
from `Request` so the source can also serve other request types.

```rust,ignore
use std::sync::Arc;
use gqlift_loader::{Source, SourceRows};

#[derive(Clone)]
pub struct UsersSource {
    pub db: Arc<Database>,
}

impl Source for UsersSource {
    type Context = TenantId;
    type Key = String;
    type Value = User;
    type Error = DbError;

    async fn fetch(
        &self,
        tenant: &TenantId,
        keys: &[String],
    ) -> SourceRows<String, User, DbError> {
        let rows = self.db.fetch_users(tenant, keys).await?;
        Ok(rows.into_iter().map(|user| (user.id.clone(), Ok(user))).collect())
    }
}
```

- Return `Err(batch_error)` from `fetch` when the entire batch query fails.
- Return `(key, Err(item_error))` for a single failed key.
- Omit keys that don't exist; `gqlift-loader` reports them as
  `LoadError::MissingRecord`.
- Don't await another loader served by the same driver inside `fetch`.

## 2. Translate backend errors once

Implement `gqlift::IntoResolverError` on your source error type so resolvers
can propagate loader errors with `?` while keeping internal causes private:

```rust
use std::sync::Arc;
use gqlift::{IntoResolverError, ResolverError};

#[derive(Debug, snafu::Snafu)]
#[snafu(display("database connection lost"))]
struct DbError;

impl IntoResolverError for DbError {
    fn into_resolver_error(self: Arc<Self>) -> ResolverError {
        ResolverError::builder()
            .message("User service is unavailable")
            .code("database_unavailable")
            .source(self)
            .build()
    }
}
```

For infallible sources, set `type Error = !`.

## 3. Compose multiple loaders

For a source with `Context = ()`, use `Loader::without_context(source)` in a
loader set driven by a request. Declare the field as `MappedLoader<MySource, Request>`.

Use `Serve::map_context` to borrow `request.tenant` for `UsersSource`.
Here `TeamsSource` uses the full `Request`. Both can share one loader set.

```rust,ignore
use gqlift_loader::{Loader, MappedLoader, Serve, loaders};

loaders! {
    pub struct Loaders {
        pub users: MappedLoader<UsersSource, Request>,
        pub teams: Loader<TeamsSource>,
    }
}

fn loaders(users: UsersSource, teams: TeamsSource) -> Loaders {
    Loaders {
        users: Loader::new(users).map_context(|request: &Request| &request.tenant),
        teams: Loader::new(teams),
    }
}
```

Create this set once per request. If the tenant moves within `Request`,
update the projection here. The source and resolver calls stay the same.
See [Different source contexts](../reference/loader.md#different-source-contexts).

## 4. Queue concurrent reads in resolvers

Pass the resolver's ID slice to `cx.loaders.users.load_many_ref(cx.args.ids).await?`.
Use `load_many(ids)` when you own the keys. Both methods return one handle per
ID in input order. See [Concurrent and borrowed reads](../reference/loader.md#concurrent-and-borrowed-reads)
for error handling and duplicate IDs.

For a nullable field, import `gqlift::prelude::*` and return
`cx.loaders.users.load_ref(cx.args.id).await.optional_record()`. Check that
an unknown ID returns `null` without a field error and that a backend failure
still produces an error.

## 5. Invalidate keys after writes

In a mutation resolver, invalidate or reload affected keys after persisting a
write so later serial mutation roots see fresh data:

```rust,ignore
self.db.rename_user(&cx.request.tenant, cx.args.id, cx.args.name).await?;
let updated = cx.loaders.users.reload_ref(cx.args.id).await?;
```

Construct a fresh `Loaders` instance for every HTTP request and subscription
event. For the cache lifetime and identity rules, see
[Cache freshness after writes](../explanation/batching-and-mutations.md#cache-freshness-after-writes).

## Check the batch

Run the [Composite Schemas example](../../examples/composite-schemas/README.md)
to see five entity lookups reach the backend in one batch. The demo prints
the three distinct keys to stderr.

Log the keys received by `Source::fetch`, then request several users, including
a repeated ID. Concurrent reads should share a batch, and the duplicate key
should appear once. After a write and invalidation, a new read should fetch the
updated value.

If you still see [repeated lookups](troubleshooting.md#the-backend-receives-repeated-lookups)
or [old values after a write](troubleshooting.md#a-read-returns-old-data-after-a-write),
check how you create and reuse loaders.

## Related guides

- Understand how cooperative batching and cache generations work in
  [Cooperative batching, mutations, and cache freshness](../explanation/batching-and-mutations.md).
- See the standalone crate documentation in
  [crates/gqlift-loader/README.md](../../crates/gqlift-loader/README.md).
