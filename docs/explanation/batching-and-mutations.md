# Cooperative batching, mutations, and cache freshness

A loader combines concurrent reads into backend calls and reuses the results
within a request. The key is concurrency: it can only batch reads that are
ready together.

## What a loader does

Imagine a query for 100 people and their teams. Reading each team separately
can mean 101 database calls: one for the people, then one per person. This is
the N+1 query problem.

A teams loader collects team IDs, removes duplicates, and fetches them in a
batch. People on the same team share one result. In `gqlift-loader`:

- `Source` defines the backend lookup.
- `Loader<S>` adds the queue and cache.
- `Loaded<T>` keeps a fetched value available to its consumers.

You can still read a backend directly. Use `type Loaders = ();` when you don't
need loaders. The [loading tutorials](../tutorials/domain-models.md) show the
same query before and after batching.

## Why loaders have a dedicated API slot

Request data tells a resolver who is asking. The loader set also tells
execution how to serve queued reads while those resolvers wait.

That's why `cx.request` and `cx.loaders` are separate. Putting a loader only
inside ordinary request data doesn't register it with the driver.

Generated entry points arrange the driving for you. There's no batching timer
or background task to start. Outside Gqlift, you can use the loader crate with
`drive` or `drive_with`; see the [standalone loader guide](../../crates/gqlift-loader/README.md).

## How cooperative batching works

The driver alternates between resolvers and loaders:

1. Poll runnable resolver work until it finishes or waits.
2. Fetch the keys now queued in each loader.
3. Poll the operation again as batch results become available.

If two ready subtrees request `[1, 2]` and `[2, 3]`, the backend can receive one
batch: `[1, 2, 3]`. If the second subtree becomes ready later, it can reuse key
`2` from the cache and fetch only `3`.

### Queue reads together instead of sequentially

Within one resolver, how you await reads changes the batch:

| Pattern | Result |
| --- | --- |
| Queue independent keys with `load_many` or `load_many_ref`. | The keys can enter one batch. |
| Await each key in a loop. | Each read finishes before the next queues, causing separate calls. |

See [Batch backend reads](../how-to/batch-reads.md) for the resolver pattern.

### Per-selection parent barrier vs. depth barrier

Children need stable references to their parent models. For a selected object
field, Gqlift waits for its parent rows and freezes their models into a slice
before starting its children. Unrelated subtrees and sibling scalars can keep
running during that wait.

## Serial mutations and why they are not transactions

Top-level mutation fields run in order. Each field's selected response subtree
finishes before the next mutation root begins.

That orders side effects, but a later failure doesn't roll back an earlier
write. Neither does a client disconnect. If several roots must succeed or fail
together, your application needs a transaction around execution. See
[Transact compound mutations](../how-to/transact-mutations.md).

## Cache freshness after writes

A loader cache belongs to one access scope. Keep its user, tenant, and other
lookup-relevant context fixed. Fresh requests and subscription events need
fresh loaders; the source can still share a database pool.

All serial roots in a mutation share a loader cache. If the first root updates
a person and the next reads that person, invalidate the key after persisting
the write. Otherwise, the next root can see the old cached value.

Invalidation retires a cache generation. Existing `Loaded<T>` handles remain
valid, while later reads fetch a new value. An older in-flight response can't
overwrite the newer generation.

See [Invalidate keys after writes](../how-to/batch-reads.md#5-invalidate-keys-after-writes)
for the procedure and the [loader reference](../reference/loader.md#cache-lifetime-and-writes)
for exact behavior.
