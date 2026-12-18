# Loader API and lifecycle

Look up batch results, model ownership, driver lifetime, and cache behavior.
For a runnable starting point, use the
[loader quickstart](../../crates/gqlift-loader/README.md).

## Concurrent and borrowed reads

Use `load_many` for owned keys and `load_many_ref` for borrowed keys.
Await the call inside an operation wrapped in `drive`.

```rust
use gqlift_loader::{LoadResult, Loaded, Loader, Source};

async fn load_users<S: Source>(
    users: &Loader<S>,
    ids: Vec<S::Key>,
) -> LoadResult<Vec<Loaded<S::Value>>, S::Error> {
    users.load_many(ids).await
}
```

Both methods poll reads concurrently and wait for every outcome. On success
you get one handle per key in input order. Duplicate keys share a cached
outcome. Empty input returns an empty vector. If any read fails, you get
the first error in input order.

Use `try_rows` for the same behavior with arbitrary fallible futures.
Use `rows` to keep individual outcomes.

For futures that implement `Unpin`, including `Pin<Box<F>>`, `rows_unpin`
uses a smaller scanning collector with the same ordering and shared-waker
behavior. It adds no per-row boxes and accepts outputs that are not `Unpin`.

For a loader with `String` keys, `load_ref`, `reload_ref`, and `invalidate` accept
`&str`, `&String`, and `&Cow<str>`. Pass a single ID as `load_ref(cx.args.id)`
or pass a slice of IDs to `load_many_ref(cx.args.ids)`.
Borrowed lookups skip the temporary `String`
allocation on cache hits and when joining pending loads. Keep the borrowed key
alive until its load future ends; use `load(key)` when the future should own its key.

## Sources, ownership, and errors

`Source::fetch` receives the context and unique queued keys. Results can arrive
in any order:

| Result | Meaning |
| --- | --- |
| Outer `Err` | The whole batch failed. |
| `(key, Err(error))` | One key failed. |
| Omitted key | `LoadError::MissingRecord`. |
| Unrequested key | Discarded. |
| Duplicate result key | The last outcome wins. |

For a nullable resolver, import `gqlift::prelude::*` and call
`loader.load(key).await.optional_record()`. Only an omitted key becomes
`Ok(None)`. Apply this to each lookup if individual list entries can be null.
Calling it on a bulk result makes the whole list nullable.

Only successful values for requested keys enter the retained batch. Don't
await another load served by the same driver inside `fetch`; express that
dependency in the calling operation.

The source chooses `Error: Send + Sync`; it needn't implement `Clone`,
`Display`, or `std::error::Error`. Use `!` for an infallible source.

| Error API | Contract |
| --- | --- |
| `LoadError::Backend(Arc<E>)` | Shares a cached backend failure. |
| `MissingRecord`, `Cancelled`, `Misuse` | Loader-owned failures. |
| `Display` | Available when `E: Display`. |
| `std::error::Error` | Available when `E` is an error with a static lifetime. |

`LoadError` is non-exhaustive; adapters need a fallback. Built-in messages use
lowercase text without trailing punctuation. Custom messages are unchanged.
Backend errors can borrow source data when its ownership permits.

Values need not implement `Clone`. `Loaded<V>` is a cheap cloneable handle to a
row in an immutable batch, and dereferences to `V`. Keeping a handle keeps that
batch alive after invalidation, reset, or dropping the loader. Source values and
errors can borrow data when the caller's ownership arrangement permits it.
`Loaded<V>` implements `Debug` when `V` does, displaying only its selected row.

### Projecting child models

Use `Loaded::project` for embedded child models and `Loaded::project_opt` for
optional children. Both create owning `Projected<Parent, Child>` handles.
`Projected::parent()` gives access to the original row from a child resolver.
The method documentation contains examples; the `Projected` documentation
defines selector constraints, ownership rules, and panic behavior.

## Driving an operation

`drive(operation, &loaders, &context)` returns the operation's **driver future**.
Use `drive_with(|| operation, &loaders, &context)` when you want to construct a
large operation future lazily inside the driver's state machine instead of
copying it on the stack.
The driver polls the operation to collect demands, fetches pending batches, and
resumes waiting loads. A **load future** is the future returned by `Loader::load`;
its caller is sometimes called a consumer. The driver ends when the operation
returns or the driver future is dropped.

The driver adds no fixed timer window and spawns no tasks. Backend futures use
the surrounding async runtime normally. A pair `(left, right)` composes loader
sets, so nested pairs can serve several independent sources concurrently.
Only two-element tuples have a tuple implementation of `Serve<C>`. For larger
sets, prefer a named struct so callers can access loaders by name.

Use one active driver per loader set. Before any driver has bound, an uncached
load returns `Misuse`. After a driver ends, an uncached load returns `Cancelled`
unless another driver is active. Loads polled directly by the operation with
its current waker share the driver's wakeup. Separately polled loads register
their own notifications, even if they use the same waker as the driver.
Repolling updates that registration. Dropping a consumer releases it.
Tasks must not outlive the operation while
expecting its driver to fetch more data.

Each load future binds to the driver active when it first waits. If that driver
ends before publishing its outcome, the load returns `Cancelled`, even if a
later driver serves the same key. An outcome published by its driver remains
readable after that driver ends, even if the load future has not yet been polled
to completion. A new load can read a cached outcome without an active driver.

Dropping the driver drops its in-flight source futures. A later driver in the
same cache epoch retries queued or interrupted keys that still have a current
entry. Invalidated keys with only cancelled readers are discarded even if those
readers have yet to observe cancellation. Cancellation does not
roll back external effects already performed by a backend. Concurrent drivers
fail the loader epoch with `Misuse`. Register each loader instance once per
driver. Duplicate bindings fail the epoch before fetching, including through
nested sets or different `MapContext` projections. Use separate loader instances
when projections can produce different results. Call `reset` to clear misuse.

Serving futures must stay pending until dropped. If a child in a pair or named
set returns, the driver panics and drops the remaining serving futures during
unwinding.

### Named loader sets

Use `loaders!` to declare an application-owned struct and implement `Serve<C>`
automatically. For example, with `Users`, `Posts`, and `Titles` implementing
`Source<Context = Request>`:

```rust
use gqlift_loader::{Loader, Source, drive, loaders};

struct Request;
struct Users;
struct Posts;
struct Titles;
macro_rules! source {
    ($($source:ty),*) => {$(
        impl Source for $source {
            type Context = Request;
            type Key = u64;
            type Value = u64;
            type Error = std::io::Error;
            async fn fetch(&self, _: &Request, keys: &[u64])
                -> gqlift_loader::SourceRows<u64, u64, Self::Error>
            {
                Ok(keys.iter().map(|&key| (key, Ok(key))).collect())
            }
        }
    )*};
}
source!(Users, Posts, Titles);
loaders! {
    struct Loaders {
        users: Loader<Users>,
        posts: Loader<Posts>,
        titles: Loader<Titles>,
    }
}

async fn example() -> Result<(), gqlift_loader::LoadError<std::io::Error>> {
    let request = Request;
    let loaders = Loaders {
        users: Loader::new(Users),
        posts: Loader::new(Posts),
        titles: Loader::new(Titles),
    };
    let user = drive(loaders.users.load(1), &loaders, &request).await?;
    assert_eq!(*user, 1);
    Ok(())
}
```

Pass the same `Loaders` struct to the operation's context and to `drive`. Gqlift
resolvers can then call `cx.loaders.posts.load(key).await`. The macro delegates
to the built-in serving implementations, which handle concurrent polling, driver
binding, wakeups, and progress publication. Construct fields normally so sources
can receive pools, configuration, or borrowed application data.

Use ordinary named struct syntax, including type, lifetime, and const
parameters, `where` clauses, and derives. Rust evaluates `#[cfg]` and
`#[cfg_attr]` before the serving implementation is generated. Disabled fields
contribute no trait bounds and an empty set serves like `()`.

`Loader<S>::default()` creates a fresh cache from `S::default()`. A set of
default-constructible loaders can derive `Default` too.

```rust
use gqlift_loader::{Loader, Source, loaders};

loaders! {
    #[derive(Default)]
    struct Reads<S: Source> {
        primary: Loader<S>,
        #[cfg(debug_assertions)]
        verification: Loader<S>,
    }
}
```

Fields may also hold `MapContext` adapters, references, or other named loader
sets; every field must implement `Serve<C>` for the driver's context. Custom
serving strategies can still implement `Serve<C>` directly.

### Different source contexts

Use `Serve::map_context` to select each source's context from the driver's request
context. Sources keep their own context types, and explicit projections can also
select different fields of the same type. The adapter accepts a function pointer
or noncapturing closure and dereferences to the wrapped loader, preserving calls
such as `.load(key)`, `.invalidate(&key)`, and `.reset()`.

```rust
use gqlift_loader::{Loader, MappedLoader, Serve, Source, drive, loaders};

struct UserContext {
    tenant: u64,
}
struct BillingContext {
    account: u64,
}
struct Request {
    users: UserContext,
    billing: BillingContext,
}
struct Users;
struct Billing;
macro_rules! source {
    ($source:ty, $context:ty, $field:ident) => {
        impl Source for $source {
            type Context = $context;
            type Key = u64;
            type Value = u64;
            type Error = std::io::Error;
            async fn fetch(
                &self,
                context: &$context,
                keys: &[u64],
            ) -> gqlift_loader::SourceRows<u64, u64, Self::Error> {
                Ok(keys.iter().map(|&key| (key, Ok(context.$field))).collect())
            }
        }
    };
}
source!(Users, UserContext, tenant);
source!(Billing, BillingContext, account);
loaders! {
    struct Loaders {
        users: MappedLoader<Users, Request>,
        billing: MappedLoader<Billing, Request>,
    }
}

async fn example() -> Result<(), gqlift_loader::LoadError<std::io::Error>> {
    let request = Request {
        users: UserContext { tenant: 42 },
        billing: BillingContext { account: 99 },
    };
    let loaders = Loaders {
        users: Loader::new(Users).map_context(|cx| &cx.users),
        billing: Loader::new(Billing).map_context(|cx| &cx.billing),
    };
    let (user, bill) = drive(
        futures::future::join(loaders.users.load(1), loaders.billing.load(2)),
        &loaders,
        &request,
    )
    .await;
    assert_eq!((*user?, *bill?), (42, 99));
    Ok(())
}
```

`MappedLoader<Users, Request>` is shorthand for
`MapContext<Loader<Users>, Request, UserContext>`. The source supplies
`UserContext` through `Source::Context`. The field declaration gives Rust
enough information to infer the closure parameter type.

If `Users` needs no request data, set its `Context = ()` and construct the
same `MappedLoader<Users, Request>` field with `Loader::without_context(Users)`.
When the entire driver uses `()`, `Loader::new(Users)` works directly.

For an existing loader, use `(&users).map_context(|cx: &Request| &cx.users)`
to borrow it. A projection can also wrap a whole set, and projections can
nest. Use `MapContext::new(set, project)` for the same adapter without
importing the `Serve` trait.

Mapping context does not reset a loader or change its cache identity. Keep all
result-affecting projected data fixed for the cache epoch, just as with an
unwrapped loader.

### Custom loaders and serving combinators

`drive` and `drive_with` depend only on `Serve<C>` and `Progress`, not on
`Loader<S>`. You can implement `Serve<C>` directly to build custom batching
loaders—for example, range-merging or column-masked loaders—or custom serving
combinators, and compose them alongside `Loader<S>` inside `loaders!`.

`Progress` exposes two read-only helpers for custom `Serve<C>` implementations:

- `Progress::driver_id()` returns the active driver's opaque `DriverId` so your
  loader can bind pending requests to one driver and detect concurrent drivers.
- `Progress::with_waker(|waker| ...)` borrows the active driver's task waker
  during a driver poll (returning `None` outside a driver poll). A driver can
  move between tasks. Keep separate consumers registered even when their
  wakers match a previously observed driver waker.

When implementing a custom serving combinator instead of delegating to existing
`Serve` implementations, initially poll each child's serving future to bind it
to the driver. After that, queued keys wake their serving future, so combinators
such as `FuturesUnordered` can poll only notified children.
`Progress::published` records progress during a driver poll and does not wake
the driver. Custom serving implementations must arrange wakeups for new work
and must remain pending until dropped by the driver.

## Cache lifetime and writes

A **cache epoch** starts when a loader is created or reset and ends at its next
reset or when the loader is dropped. An epoch can outlive a driver; replacing a
driver does not reset the cache. Create fresh loaders per request and keep
tenant, authorization, and snapshot context fixed for that cache epoch. Shared
application resources, such as pools, can live in a source's `Arc` handles.
Successful values and failures are cached; there is no automatic retry or
cross-request cache.

After a write, `invalidate(&key)` removes the outcome used by subsequent loads.
It also accepts borrowed keys, such as `invalidate("user-1")` for a `String` key.
Use `reload_ref("user-1").await` to invalidate and load a fresh outcome in one call;
invalidation happens when the reload future is first polled.
Each **entry generation** identifies a particular cache entry for a key.
Existing handles and already-pending load futures retain their previous
generation; subsequent loads use a fresh generation, and an older batch cannot
overwrite it. Invalidate application-derived caches separately. `reset(&mut self)`
clears the epoch while retaining table capacity and requires all driver borrows
to have ended.

## async-graphql integration

Put an `Arc` of the request's loaders in async-graphql request data and wrap its
ordinary execution future with
`drive(schema.execute(request), loaders.as_ref(), &request_context).await`.

Resolvers retrieve those loaders through `Context` and await `load(key)`. No
schema changes or async-graphql internals are required. The
[runnable example](../../crates/gqlift-loader/examples/async-graphql.rs)
uses async-graphql, this crate, and an ordinary executor, without depending on
the Gqlift GraphQL engine. Run it from the repository root:

```sh
cargo run -p gqlift-loader --example async-graphql
```

This example covers ordinary request execution. Streaming subscriptions need a
deliberate loader lifetime and driving policy for each event; they are not
covered by that request wrapper.
