# Cooperative batching, mutations, and cache freshness

Loaders coordinate backend reads across resolvers. Their role in execution
explains why Gqlift gives them a separate place in the API and how their caches
interact with request identity and writes.

## What a loader does

A loader collects concurrent reads by key, deduplicates their keys, sends them
to a backend in a batch, and caches the outcomes for subsequent reads. In
`gqlift-loader`, a `Source` implements the backend's batch lookup;
`Loader<S>` supplies the queue and cache around that source. A successful load
returns a `Loaded<T>` handle to the fetched value.

Consider a query that returns 100 people and their teams. A direct implementation
can make one database query for the people and another query for each person's
team: 101 queries in total. This is the **N+1 query problem**. A teams loader can
collect all ready team IDs into one lookup. People on the same team share one
key, and later reads of that key reuse its cached outcome.

Loaders are optional. A resolver can compute a value, read an already available
model, or call a backend directly. `type Loaders = ();` selects an empty loader
set. A single `Loader<S>` can be the loader set itself; `loaders!` composes
multiple named loaders. These choices all use the same execution API. For a
working progression, start with
[Return domain models](../tutorials/domain-models.md) and continue through the
loading lessons.

## Why loaders have a dedicated API slot

Request data and loaders both belong to the request, but execution uses them
differently. `Schema::Request` supplies data such as identity and tenant;
`Schema::Loaders` implements `Serve<Schema::Request>` so execution can drive
queued reads while resolvers await their results.

This is why resolvers receive `cx.loaders` separately from `cx.request`.
Execution needs access to the loader set's serving behavior, beyond the access
that a resolver needs to call `load_ref`. Storing a loader only inside ordinary
request data doesn't register it with the driver.

The generated operation entry points arrange this coordination automatically.
There is no timer or background task to start in an HTTP handler. The loader
crate also works outside Gqlift, where the application wraps its future in
`drive` or `drive_with`; see the
[standalone loader guide](../../crates/gqlift-loader/README.md).

## How cooperative batching works

When you execute a Gqlift operation, `gqlift_loader::drive_with` drives both
your GraphQL resolvers and your loader set (`Schema::Loaders`) together:

1. The driver polls all runnable resolvers across the entire query until every
   active resolver is either finished or waiting on a loader (or other I/O).
2. The driver flushes all newly queued keys in each loader via `Source::fetch`,
   deduplicating repeated keys into one batch.
3. When a batch resolves, the driver advances a revision counter and
   immediately re-polls the operation so newly unblocked resolvers can run.

Because the driver polls *all* ready subtrees before flushing, two independent
subtrees that request overlapping keys (`[1, 2]` and `[2, 3]`) coalesce into a
single backend batch (`[1, 2, 3]`). If a second subtree becomes ready after the
first batch completes, key `2` hits the request-local cache and only `[3]` goes
to the backend.

### Queue reads together instead of sequentially

Batching works only when independent loads are polled concurrently. Inside a
single resolver that loads a list of IDs, queue them together with
`gqlift_loader::rows` or `try_rows` instead of awaiting each `load()` inside a
`for` loop:

- **Concurrent (`try_rows`):** All IDs enter the pending queue before the
  driver flushes, producing one `Source::fetch` call.
- **Sequential (`for id in ids { loader.load(id).await }`)**: Each iteration
  waits for the previous key to finish before queuing the next, producing N
  separate backend calls.

### Per-selection parent barrier vs. depth barrier

Within one selected object field (such as `people`), Gqlift waits for all
parent rows of that field to finish so it can freeze their models into a
contiguous `&[Model]` slice for its children. That wait applies *only* to that
selection's own children—sibling scalars and unrelated object subtrees continue
progressing concurrently.

## Serial mutations and why they are not transactions

Following the GraphQL specification, Gqlift executes top-level mutation fields
serially: each root mutation and its entire selected response subtree completes
before the next top-level mutation begins.

Serial execution orders side effects, but it **does not** create a database
transaction or roll back completed writes if a later root fails or if the
client disconnects. If your application needs multiple mutation roots to commit
or roll back atomically, open and commit the transaction in your HTTP handler
(or request setup) and pass the transaction handle through `cx.request` or your
loader source. See [Transact compound mutations](../how-to/transact-mutations.md).

## Cache freshness after writes

Loader caches belong to an access scope. Create fresh loaders for each request
and keep identity, tenant, and other data that affects results fixed for their
lifetime. Sharing caches across users can return unauthorized data. A source
can hold a cheap shared service handle, such as `Arc<Pool>`, while its loader's
queue and cache remain local to the request.

One loader driver and one loader cache epoch serve an entire mutation across
all of its serial roots. If root 1 updates a record and root 2 reads that same
record, the loader would return the stale cached value unless you invalidate it.

Invalidation retires the cached generation. Consumers already reading it keep
their immutable `Loaded<T>` values, while later loads fetch fresh data.
In-flight batches record a generation cutoff, so an older backend response
cannot overwrite a newer generation. For the write and invalidation procedure,
see [Invalidate keys after writes](../how-to/batch-reads.md#5-invalidate-keys-after-writes).

For subscriptions, the runner constructs fresh request state and fresh loaders
for every event, preventing stale read caches from persisting across a
long-lived stream.
