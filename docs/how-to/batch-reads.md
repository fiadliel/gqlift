# Batch backend reads with `gqlift-loader`

Combine independent backend lookups into batches and reuse repeated reads
within a request. This guide connects an existing backend to Gqlift loaders.

## Prerequisites

You need generated resolver contracts and a backend that can fetch several
keys at once. Add `gqlift-loader` to `[dependencies]` in `Cargo.toml`.

The snippets use application-defined `Database`, `Request`, `User`, and
`DbError` types. For a complete working path, follow the
[loading tutorials](../tutorials/domain-models.md).

## 1. Implement `Source` for a backend

Implement `gqlift_loader::Source` for each batchable lookup. `fetch` receives
the request context and a deduplicated slice of requested keys, and returns
keyed outcomes in any order:

```rust,ignore
use std::sync::Arc;
use gqlift_loader::{Source, SourceRows};

#[derive(Clone)]
pub struct UsersSource {
    pub db: Arc<Database>,
}

impl Source for UsersSource {
    type Context = Request;
    type Key = String;
    type Value = User;
    type Error = DbError;

    async fn fetch(
        &self,
        request: &Request,
        keys: &[String],
    ) -> SourceRows<String, User, DbError> {
        let rows = self.db.fetch_users(&request.tenant, keys).await?;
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

Use `gqlift_loader::loaders!` to group loaders into one `Schema::Loaders` type:

```rust,ignore
use gqlift_loader::{Loader, loaders};

loaders! {
    pub struct Loaders {
        pub users: Loader<UsersSource>,
        pub teams: Loader<TeamsSource>,
    }
}
```

If a source expects a smaller context than `Schema::Request`, declare the
field as `MappedLoader<UsersSource, Request>`, import `gqlift_loader::Serve`,
and use `Loader::new(source).map_context(|cx| &cx.users)`.
See [Different source contexts](../reference/loader.md#different-source-contexts).

## 4. Queue concurrent reads in resolvers

Inside resolvers, queue multiple keys together with `try_rows` (or `rows` when
handling individual errors) and use `load_ref` for borrowed `str` keys to skip
temporary `String` allocations:

```rust,ignore
use gqlift_loader::try_rows;

let users = try_rows(
    cx.args.ids.iter().map(|id| cx.loaders.users.load_ref(id.as_ref())),
)
.await?;
```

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

Log the keys received by `Source::fetch`, then request several users, including
a repeated ID. Concurrent reads should share a batch, and the duplicate key
should appear once. After a write and invalidation, a new read should fetch the
updated value.

## Related guides

- Understand how cooperative batching and cache generations work in
  [Cooperative batching, mutations, and cache freshness](../explanation/batching-and-mutations.md).
- See the standalone crate documentation in
  [crates/gqlift-loader/README.md](../../crates/gqlift-loader/README.md).
