# Loader architecture

Understand the cooperative driver, shared wakers, cache generations, and
lifecycle checks. For application code, use the
[loader quickstart](../../crates/gqlift-loader/README.md) or
[batching guide](../how-to/batch-reads.md).

| Question | Section |
| --- | --- |
| What drives batches? | [Cooperative driver loop](#cooperative-driver-loop). |
| What keeps a row alive? | [Loaded and projected handles](#loadedv-and-projectedv-t). |
| How does invalidation work? | [Cache epochs and generations](#cache-epochs-entry-generations-and-invalidation). |
| What happens on cancellation or misuse? | [Lifecycle safety](#lifecycle-safety-cancellation-and-misuse-detection). |

## Design goals and module layout

Traditional DataLoader implementations collect keys across a timer tick or on a
background task, then wake each waiting caller through an individual channel or
waker slot. That design couples batching to a specific runtime, adds scheduling
latency, and allocates per-key notification state for every pending load.

`gqlift-loader` takes an operation-owned, cooperative approach:

- **No timers or spawned tasks.** The operation's own future drives both
  application work and backend batches in a single poll loop.
- **No runtime or GraphQL coupling.** The crate enforces
  `#![forbid(unsafe_code)]`, has no GraphQL dependencies, and depends only on
  `futures-util`.
- **Zero per-key waker allocations on the common path.** Load futures polled on
  the driver's task share the driver's poll loop instead of registering
  individual wakers.
- **Immutable shared batches.** Loaded rows live in a contiguous `Arc<[V]>`, so
  `Loaded<V>` and `Projected<V, T>` handles clone without cloning `V` or
  retaining locks.

The implementation lives under `crates/gqlift-loader/src/`:

| File | Responsibility |
| --- | --- |
| `driver.rs` | `drive`, `drive_with`, `Progress`, and `DriverId`. |
| `loader.rs` | Public `Loader<S>` API (`load`, `load_ref`, `invalidate`, `reload_ref`, `reset`). |
| `request.rs` | `Request` load future state machine, binding, and `Drop` cleanup. |
| `batch.rs` | Driver `bind`/`unbind`, `flush`, batch assembly, and `Serve` for `Loader<S>`. |
| `cache.rs` | `State`, `Entry`, `PendingKeys` / `IndexedKeys`, and retired generations. |
| `waiters.rs` | Foreign-waker deduplication (`WakerKey`, `WaiterRegistration`, `Waiter`). |
| `handles.rs` | `Loaded<V>` and `Projected<V, T>` shared row handles. |
| `rows.rs` | `rows`, `try_rows`, and `rows_unpin` concurrent collectors. |
| `source.rs` | `Source`, `Serve`, `MapContext`, and the `loaders!` macro. |
| `error.rs` | `LoadError<E>` and `LoadResult<T, E>`. |

## Cooperative driver loop

`drive(operation, &loaders, &context)` delegates to `drive_with(|| operation,
&loaders, &context)`. Using `drive_with` constructs the operation future inside
the driver's own async state machine so a wide unpolled operation is never
copied on the stack during initialization.

```text
drive_with(operation, loaders, context)
  │
  ├─ 1. First poll only: poll sources.serve(...) to bind every Loader
  │     (stores DriverId + driver task waker before any load runs)
  │
  └─ 2. Repeat up to 32 times per poll:
        ├─ Poll operation(cx)
        │    ├─ Ready(out) ──► return Ready(out) (DropGuards unbind loaders)
        │    └─ Pending    ──► active loads have enqueued keys in PendingKeys
        ├─ Record revision = progress.revision()
        ├─ Poll sources.serve(cx)
        │    └─ Flushes pending keys via Source::fetch; calls progress.published()
        └─ If revision unchanged ──► return Pending (wait for backend I/O wake)
           If revision advanced  ──► loop immediately to re-poll operation
     (After 32 iterations, wake self via cx.waker().wake_by_ref() and yield)
```

Three details make this loop work cleanly:

1. **Bind before polling the operation.** On the first poll, `drive_with` polls
   `sources` once before polling `operation`. Every participating `Loader`
   records the driver's unique `DriverId` (assigned from a process-wide
   `AtomicUsize`) and task `Waker`, so the very first `load()` call sees an
   active driver.
2. **Revision-driven re-polling.** `Progress` holds an `AtomicUsize` revision
   counter. When `Loader::flush` publishes a batch (or when a loader fails with
   misuse), `Serve::serve` calls `progress.published()`. If the revision
   advanced during the `sources` poll, `drive_with` loops immediately to re-poll
   `operation` with the newly published results—avoiding an executor round-trip
   for synchronous or already-ready fetches.
3. **Bounded cooperative yielding.** The loop caps consecutive poll/flush
   iterations at 32 per poll. If a workload chains more than 32 immediately
   ready batches, the driver calls `cx.waker().wake_by_ref()` and returns
   `Poll::Pending` so other tasks on the executor are not starved.

`Serve::serve` must remain pending until the driver drops it. `drive_with`
asserts that `sources.as_mut().poll(cx)` is always `Poll::Pending`.

## Driver-bound waker sharing and foreign-waker fallback

When an operation polls 100 pending loads directly on the driver's task,
`gqlift-loader` allocates **zero** per-key wakers.

### Fast path: driver task waker

`Progress` stores the driver's current `Waker` inside a `futures_util::lock::Mutex`
(`WakerSlot`), updated at the start of every `drive_with` poll with `try_lock`.
Because driver polls are serialized, `try_lock` is uncontended and avoids
allocating an OS mutex on platforms with boxed mutexes.

During `Loader::bind`, the loader copies the driver's `Waker` into
`State.driver`. When `Request::poll_load` waits on an unpublished entry, it
checks:

```rust,ignore
let foreign = !cx.waker().will_wake(&driver.waker);
```

When `foreign` is `false` (the normal path), `Request` stores **no** waker in
`Entry.waiters`. It does not need one: as soon as `Loader::flush` publishes the
batch, `drive_with` sees the revision increment (or is woken by the backend's
I/O future) and re-polls the entire operation.

### Cold fallback: foreign wakers

A load future can be polled with a different waker—for example, from a spawned
task awaited by the operation or from a wake-filtering combinator such as
`futures_util::join_all` above its scanning cutoff. In that case, `foreign` is
`true`:

1. `Entry::register_waiter` indexes the waiter in `Entry.waiters` by
   `WakerKey { data, vtable }`—the same pointer pair compared by
   `Waker::will_wake`, stored as `usize` so the key stays `Send`.
2. Multiple pending loads sharing the same foreign task waker increment
   `Waiter.readers` on a single `Waiter` entry instead of storing duplicate
   wakers. Each waiter gets a unique `NonZeroUsize` ID so an old request cannot
   accidentally release a registration created after teardown.
3. `State.may_have_waiters` is set to `true`. During normal teardown
   (`Loader::unbind`) or failure (`State::fail`), if `may_have_waiters` is
   `false`, `State::take_waiters` skips scanning the cache tables completely.
4. When a foreign consumer creates a new cache entry and no separate
   `serving_waker` is registered, `Request::poll_load` wakes `driver.waker`
   after unlocking so the driver polls `sources` to flush the new key.

### Custom `Serve` combinators (`serving_waker`)

When loaders are composed directly with tuples or `loaders!`, `drive_with`
polls `sources` after every pending operation poll. If a custom `Serve`
implementation wraps child serving futures in a wake-filtering combinator such
as `FuturesUnordered`, `Loader::bind` detects that `serving_waker` differs from
the driver's task waker and stores it in `Driver.serving_waker`. When a new key
is enqueued, `Request::poll_load` takes and wakes `serving_waker` so the
combinator polls that child loader.

## Pending queue, batch flushing, and shared row handles

### Lazy-indexed `PendingKeys`

In the common case without invalidation or batch cancellation, every newly
created cache entry has a unique key. `PendingKeys` therefore appends keys to a
plain `Vec<K>` with no secondary hash table.

If `invalidate` removes a queued key or a cancelled batch requeues its keys,
`PendingKeys::index` lazily promotes the queue into `IndexedKeys`:

- `slots: Vec<Option<K>>` preserves demand order and marks removed keys as
  `None` (tombstones), keeping bulk invalidation linear.
- `queued: HashMap<K, usize>` deduplicates requeued keys and provides O(1)
  removal.

`PendingKeys::take` drains the queue back into a `Vec<K>` and resets `indexed`
to `None` for the next batch.

### Flushing and publishing a batch

`Loader::flush` runs inside `Loader::serve` whenever `has_pending()` is true:

1. **Snapshot the queue under the lock.** `flush` verifies that `state.failure`
   is `None`, `state.flushing` is `false`, and `state.pending` is non-empty. It
   sets `state.flushing = true`, takes `(keys, queued)`, and records
   `cutoff = state.last_generation`.
2. **Install a cancellation `DropGuard`.** Before dropping the deduplication
   map `queued` (which may run user key destructors outside the lock) and
   before awaiting `Source::fetch`, `flush` wraps `keys` in a `DropGuard`. If
   the driver is dropped while `fetch` is in flight, the guard requeues `keys`
   and clears `state.flushing`.
3. **Assemble results into one `Arc<[S::Value]>`.** `Source::fetch` returns
   `SourceRows<K, V, E>` (`Result<Vec<(K, Result<V, E>)>, E>`):
   - On `Ok(rows)`, `flush` builds a `HashMap` pre-populated only with
     requested keys. Unrequested keys are dropped immediately; duplicate keys
     keep the last outcome; omitted keys become `LoadError::MissingRecord`;
     per-key `Err(e)` wraps `e` in `LoadError::Backend(Arc::new(e))`.
   - On `Err(e)`, one `Arc<E>` is shared across every key in the batch.
   - All successful `S::Value` items are moved into a single contiguous
     `Arc<[S::Value]>`, and each successful slot receives a `Loaded { batch, row }`.
4. **Publish to eligible generations.** Under the lock, for each `(key, result)`,
   `flush` visits both `entries` and `retired` for that key and publishes to
   every unpublished entry with `entry.generation <= cutoff`. It moves the
   outcome into the final eligible entry to avoid cloning when only one
   generation needs it, clears `state.flushing`, and dismisses the `DropGuard`.
5. **Drop and wake outside the lock.** Unused outcomes (for example, keys
   invalidated with zero remaining readers) are dropped and collected foreign
   waiters are woken only after releasing `self.state`.

### `Loaded<V>` and `Projected<V, T>`

- **`Loaded<V>`** stores `{ batch: Arc<[V]>, row: usize }`. Cloning increments
  the `Arc` reference count without cloning `V`, and `Deref` indexes
  `&self.batch[self.row]`. A handle remains valid after invalidation, `reset`,
  or dropping the `Loader`, keeping that batch allocation alive until the last
  handle drops.
- **`Projected<V, T: ?Sized>`** stores a `Loaded<V>` and a selector enum holding
  either `fn(&V) -> &T` or `fn(&V) -> Option<&T>`. `Loaded::project_opt` checks
  presence before retaining an owner; `None` creates no handle. Both selector
  forms support unsized targets such as `str` or `[U]`. Cloning copies the
  selector and increments the batch's `Arc` reference count without allocating
  or cloning model values. Dereferencing re-evaluates the selector, and an
  optional selector panics if it no longer returns `Some`. `Projected<V, T>`
  remains invariant in `V` because `V` appears in the function pointer parameter.

## Cache epochs, entry generations, and invalidation

A **cache epoch** spans from `Loader::new` (or `Loader::reset`) until the next
`reset` or drop. An epoch can span multiple sequential drivers; replacing a
driver does not clear cached entries.

Within an epoch, each cache miss increments `State.last_generation` to assign a
unique `NonZeroUsize` **entry generation**.

```text
Loader::state
  ├─ entries: HashMap<K, Entry<V, E>>               (current generation per key)
  └─ retired: HashMap<K, HashMap<Gen, Entry<V, E>>> (allocated only on overlapping invalidation)
```

When a `Request` first waits on an entry, it increments `entry.readers` and
records `RequestBinding { driver_id, generation }`:

- **Invalidation (`invalidate` / `reload_ref`):** Removes the key from
  `entries`. If `entry.readers == 0`, the entry is dropped outside the lock and
  its key is removed from `pending` (unless an older retired generation still
  needs a result). If `entry.readers > 0`, the entry moves into `retired` under
  its generation so already-polled loads still receive their in-flight result.
- **Generation cutoffs prevent stale overwrites:** Because `flush` records
  `cutoff = state.last_generation` before calling `Source::fetch`, an older
  batch never publishes to a newer generation created by a post-invalidation
  load.
- **Automatic pruning:** When a `Request` reads a published result or is
  dropped, it decrements `entry.readers`. Once a retired entry reaches
  `readers == 0`, `State::prune` removes it and returns the entry (and empty
  outer key) to be dropped outside the lock.
- **Borrowed lookups (`load_ref` / `invalidate`):** Cache hits, pending-load
  joins, and invalidations look up `&Q` via `K: Borrow<Q>`. An owned `K` is
  allocated via `ToOwned` only on an active-driver cache miss.

## Bounded concurrent joining

`futures_util::future::join_all` switches from linear scanning to a per-future
waker queue when given more than 30 futures. Using plain `join_all` on 100
loads would make every load look like a foreign waker and allocate 100 waker
registrations plus the queue.

`gqlift-loader` provides three collectors in `rows.rs` to stay on the no-waker
fast path:

- **`rows(futures)`:** For unboxed `!Unpin` futures. If the iterator's upper
  size hint is at most 16, it delegates directly to `join_all`. Otherwise, it
  materializes groups of 16 (`GROUP = 16`, well below `join_all`'s 30-future
  cutoff) and polls each group linearly, preserving input order while keeping
  every child on the driver's task waker.
- **`try_rows(futures)`:** Wraps `rows` for `Result<T, E>` futures. It waits
  for every future to complete (so all keys in the batch finish together) and
  returns the first `Err` in input order.
- **`rows_unpin(futures)`:** For `F: Future + Unpin` (such as `Pin<Box<F>>`).
  Polls a single `Vec<MaybeDone<F>>` linearly in `Scan` with no grouping
  overhead and no `Unpin` requirement on `F::Output`.

## Composing loader sets

`Serve<C>` is the only trait the driver requires:

- `()` serves forever as `std::future::pending()`.
- `&T` forwards to `T::serve`.
- `(L, R)` polls both sides with `futures_util::future::select` so either child returning immediately ends serving and trips the driver assertion.
- `MapContext<L, C, T>` projects `&C -> &T` via a function pointer once when
  `serve` starts and delegates to `L::serve`. `Serve::map_context` constructs
  the adapter. `MappedLoader<S, C>` infers the target from `S::Context`.
- `loaders!` defines a named struct with optional generics and implements
  `Serve<C>` by forming a right-nested tuple of field references
  `(&self.a, (&self.b, &self.c))` inside a generic `__serve_fields` helper so
  `Send` checking preserves field lifetimes.

- `Progress` exposes `driver_id() -> DriverId` and
  `with_waker(|waker| ...) -> Option<R>` as read-only public accessors so
  external `Serve<C>` loaders can use the same driver-binding and zero-waker
  fast path without accessing internal fields.

## Lifecycle safety, cancellation, and misuse detection

Every error returned by a load is classified into one of four `LoadError<E>`
variants:

| Variant | Cause |
| --- | --- |
| `LoadError::Backend(Arc<E>)` | `Source::fetch` returned a batch error or a per-key error. |
| `LoadError::MissingRecord` | `Source::fetch` succeeded but omitted the requested key. |
| `LoadError::Cancelled` | The load's bound driver ended before publishing its outcome, or an uncached load ran after a previous driver ended (`ever_bound == true`). |
| `LoadError::Misuse(&'static str)` | Invalid lifecycle wiring; poisons the cache epoch until `Loader::reset`. |

### How misuse and cancellation are enforced

- **Uncached load before any driver:** `State.ever_bound` starts `false`. An
  uncached load with `state.driver.is_none()` returns `Misuse` when
  `!ever_bound`, and `Cancelled` when `ever_bound`. Cached entries remain
  readable even without an active driver.
- **Driver-scoped load bindings:** `PublishedResult` records the `DriverId`
  that published it. If a load bound to driver 1 is polled after driver 1 ended
  and driver 2 started, it returns `Cancelled` unless driver 1 itself published
  the outcome before ending.
- **Concurrent drivers:** `Loader::bind` fails the epoch with `Misuse` if
  `state.driver` is already bound to a different `DriverId`, or if `serve` is
  polled outside an active `drive_with` poll (`progress.waker` is empty or
  locked).
- **Duplicate loader in one driver:** If the same `Loader` appears twice in one
  loader set and a second `flush` enters while `state.flushing` is `true`,
  `flush` fails the epoch with `Misuse`.
- **Lock-safe teardown and panic recovery:** Every `Mutex::lock` recovers
  poisoned guards via `PoisonError::into_inner` so a panic in a user `Key`
  implementation or `Source` does not trigger secondary panics during `Drop`.
  All user-owned values (keys, entries, unused results) and waker notifications
  are dropped or woken after releasing `self.state`.
