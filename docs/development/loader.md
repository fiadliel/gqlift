# Loader architecture

An operation drives its own loader batches. When the operation returns
`Pending`, the driver polls the sources to fetch queued keys. Publishing a batch
lets the operation resume without waiting for a timer or a background task.

For application code, start with the [loader quickstart](../../crates/gqlift-loader/README.md)
or the [batching guide](../how-to/batch-reads.md).

| Question | Section |
| --- | --- |
| What drives batches? | [Cooperative driver loop](#cooperative-driver-loop) |
| Which loads need notifications? | [Waker sharing](#driver-bound-waker-sharing-and-foreign-waker-fallback) |
| What keeps a row alive? | [Loaded and projected handles](#loadedv-and-projectedv-t) |
| How does invalidation work? | [Cache epochs and generations](#cache-epochs-entry-generations-and-invalidation) |
| What happens when a driver ends? | [Lifecycle safety](#lifecycle-safety-cancellation-and-misuse-detection) |

## Design goals and module layout

`gqlift-loader` works independently of the GraphQL engine and the async runtime.
It uses `futures-util` for polling and `gqlift-loader-derive` for named loader
sets. Both loader crates forbid unsafe code.

Start in [the loader source directory](../../crates/gqlift-loader/src/).

| File | Responsibility |
| --- | --- |
| `driver.rs` | `drive`, `drive_with`, `Progress`, and the active operation poll. |
| `loader.rs` | Public load, reload, invalidation, and reset methods. |
| `request.rs` | Bind a load to a driver and generation, read results, and release readers. |
| `batch.rs` | Bind and unbind loaders, fetch batches, and publish results. |
| `cache.rs` | Current and retired generations, pending keys, compaction, and cancellation. |
| `waiters.rs` | Register, deduplicate, and release consumer wakers. |
| `handles.rs` | Shared `Loaded` and `Projected` row handles. |
| `rows.rs` | Concurrent collectors that preserve input order. |
| `source.rs` | `Source`, `Serve`, `MapContext`, and the `loaders!` macro. |
| `error.rs` | `LoadError` and `LoadResult`. |

## Cooperative driver loop

`drive` accepts an operation future. `drive_with` accepts a factory so the
driver can construct a large future in place on its first poll. Both use the
same loop.

1. On each driver poll, `Progress::enter_poll` makes the current task waker
   available. On the first poll, the driver polls the serving future to bind
   every loader to its `DriverId`. If binding requests another poll, the driver
   polls the sources again before starting the operation. This lets it detect
   duplicate bindings before fetching work left by an earlier driver.
2. `DriverId::poll_operation` polls the operation. If it returns `Ready`, the
   driver returns the result and drops its serving future.
3. If the operation returns `Pending`, the driver records the current
   `Progress` revision and polls the sources. A loader that publishes a batch
   calls `Progress::published` to advance the revision.
4. If the revision changed, the driver repeats step 2. Otherwise, it returns
   `Pending` and waits for a wakeup from the operation, a source, or a new
   demand. After 32 consecutive rounds of progress, it wakes itself and yields.

A serving future must stay pending until the driver drops it. The driver
panics if the serving future completes.

## Driver-bound waker sharing and foreign-waker fallback

A waker tells the executor which task to poll. Matching a cached waker alone
can't establish that the driver will poll a particular load again. A driver
can move from task A to task B while an idle serving child still remembers A.
A separate consumer on A then needs its own notification.

### Directly polled loads

`DriverId::poll_operation` saves the driver ID and the current waker's data
and vtable identities in the thread-local `ACTIVE_OPERATION`. This scope lasts
for one synchronous call to `operation.poll(cx)`. A drop guard restores the
previous scope on return or panic, including when one operation drives another.

For a pending load, `Request::poll_load` calls `active_driver.shares_poll(cx.waker())`.
When both identities match the active operation, the load leaves
`Entry.waiters` empty for that reader. The driver polls the operation again
after publication. Cache entries, pending keys, and row collectors can still
allocate storage.

### Separately polled loads

A load polled outside its operation or with a different waker registers a
waiter. This includes spawned tasks, consumers that happen to use the driver's
previous waker, and children of combinators that give each child a waker.

- Each entry shares one registration among readers with the same waker
  identity. A registration ID prevents a late drop from removing a newer
  registration for the same task.
- Repolling updates the registration. Returning to direct polling or dropping
  the load releases its share.
- Publication drains the entry's waiters. Teardown drains outstanding waiters
  so consumers can observe cancellation. If `State.may_have_waiters` is false,
  teardown skips the waiter scan.
- A separate consumer that queues a new key wakes the serving child, or the
  driver if the child has no separate waker. The loader releases its state
  lock before waking tasks.

### Custom serving combinators

When a combinator such as `FuturesUnordered` gives a serving child its own
waker, `Loader::bind` records it in `Driver.serving_waker`. A new demand takes
and wakes that waker so the combinator will poll the child. This also applies
when the operation polls the load directly.

`Progress::with_waker` exposes the task waker only during an active driver
poll. The driver can reuse its cached clone between polls. A custom source
must arrange wakeups for independent consumers and new work.
`Progress::published` advances the revision without waking the driver.

## Pending queue, batch flushing, and shared row handles

### Lazy-indexed `PendingKeys`

New entries normally have unique keys, so the queue starts as a `Vec<K>`.
Invalidation and batch cancellation can require removal or deduplication.
`PendingKeys::index` then builds an ordered `Vec<Option<K>>` of slots and a
`HashMap<K, usize>` mapping each queued key to its slot.

Removal leaves a vacant slot. After individual removals and driver cleanup,
`PendingKeys::compact` releases an empty index. When at least half the slots
are vacant, it moves the surviving keys together in demand order and updates
their indices. This avoids shifting every later key on each removal. It also
shrinks oversized buffers while leaving room for reloads. A key removed from
the queue and requested again joins the end.

`PendingKeys::take` returns the ordered keys and the deduplication map. The
next batch starts with an unindexed queue.

### Flushing and publishing a batch

1. Under the state lock, `Loader::flush` checks for failure, an overlapping
   fetch, or an empty queue. It takes the pending keys and records
   `flushing_through = Some(last_generation)`. This generation is the cutoff
   for publication.
2. Before dropping the deduplication map or awaiting `Source::fetch`, the
   loader installs a drop guard. If the fetch is interrupted, the guard
   requeues keys that still have unpublished entries and clears
   `flushing_through`. Driver teardown then removes obsolete demands.
3. The loader matches returned rows to requested keys. It ignores extra
   keys, keeps the last outcome for duplicate keys, and reports
   `MissingRecord` for omissions. A batch failure shares one `Arc<E>` across
   all keys. Successful rows share one `Arc<[V]>`.
4. Under the lock, the loader publishes each outcome to every unpublished
   current or retired entry for that key at or below the cutoff. It records
   the publishing driver ID and clears `flushing_through`.
5. After unlocking, the loader dismisses the guard, drops unused outcomes,
   and wakes waiting consumers.

### `Loaded<V>` and `Projected<V, T>`

`Loaded<V>` holds the batch and a row index. Cloning the handle increments
the batch's reference count. A single handle keeps the entire batch alive
across invalidation, reset, and loader destruction.

`Projected<V, T>` owns a `Loaded<V>` and a selector function. It supports
unsized targets such as `str` and `[U]`. `project_opt` checks for a value
before creating a handle. Dereferencing the handle runs the selector again,
so an optional selector must continue to return `Some`.

## Cache epochs, entry generations, and invalidation

A cache epoch lasts from creation or reset until the next reset or drop.
Sequential drivers can share cached successes, missing records, and backend
failures. Keep tenant, authorization, and snapshot context fixed for the
epoch. See [Cache lifetime and writes](../reference/loader.md#cache-lifetime-and-writes).

A cache miss creates a current entry with a new generation number. A load
that waits on it increments the reader count and records the driver ID and
generation. Borrowed lookups avoid constructing an owned key on cache hits
and when joining a pending load.

`invalidate` removes the current entry. With no readers, the loader releases
the entry and removes any queued demand that no other generation needs.
With readers, the loader retains the generation in `State.retired` so those
readers can receive the outcome. `reload_ref` invalidates on its first poll
and requests a fresh generation.

Timing determines whether generations share a fetch. If both generations
are waiting when a batch starts, they can receive the same result. If the
second generation starts during the fetch, its number exceeds the cutoff
and it waits for another batch. Reading an outcome or dropping a load
releases its reader. The last reader releases the retired entry.

## Bounded concurrent joining

`rows` uses `join_all` directly for an iterator with an upper size bound of
16 or less. Otherwise, it materializes groups of up to 16 and polls each
group in a scan. Keeping groups small lets the current `futures-util`
implementation share the caller's waker. If the collector uses distinct
wakers, the loader registers waiters for them.

`try_rows` waits for every outcome and returns the first error in input
order. `Loader::load_many` and `Loader::load_many_ref` use `try_rows` to join
individual loads. `rows_unpin` scans a single vector of movable futures, including
`Pin<Box<F>>`. All three collectors preserve input order.

## Composing loader sets

The driver requires `Serve<C>`. The unit type stays pending, references
delegate to their target, and pairs poll both children with `select`. If one
child returns, the driver detects the unexpected completion.

`loaders!` generates a `Serve` implementation from the enabled fields of a
named struct. It passes nested pairs of field references through
`__serve_fields`. `MapContext` projects the driver's context to a source's
context once when serving starts. The projection preserves cache identity.

## Lifecycle safety, cancellation, and misuse detection

When a driver ends, `Loader::unbind` drains consumer notifications and calls
`State::cancel_pending`. The loader releases the lock before dropping
discarded keys and waking consumers.

| State at teardown | What the next driver and the original reader observe |
| --- | --- |
| Published outcome | The original reader can still read it. Current entries remain cached. |
| Unpublished retired generation | The loader discards it. Its readers return `Cancelled`, and the key alone cannot cause a retry. |
| Unpublished current entry | The key stays queued for retry. If readers remain, the loader assigns a fresh generation and resets the reader count. Old readers return `Cancelled` and cannot release a new reader's registration. |

An uncached load before the first binding returns `Misuse`. After a driver
ends, an uncached load returns `Cancelled` until another driver binds. Neither
case prevents a later driver from serving the loader.

Binding a loader twice in one driver, sharing it between concurrent drivers,
or serving outside an active driver poll fails the cache epoch with
`Misuse`. The binding check catches duplicates before any fetch, including
retries. An overlapping flush also fails the epoch. Call `reset` with
exclusive access after all drivers have ended to clear the failure.

The loader recovers poisoned mutex guards during cleanup. User-defined key
operations can still panic. See the [loader regression checks](regressions.md#loader-lifecycle)
for the behaviors to preserve when changing these paths.
