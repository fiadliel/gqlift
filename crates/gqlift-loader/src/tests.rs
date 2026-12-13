use std::{
    future::{Future, poll_fn},
    hash::Hash,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

use futures::{channel::oneshot, executor::LocalPool, task::LocalSpawnExt};
use futures_util::{FutureExt, StreamExt, future::join, stream::FuturesUnordered};

use super::*;

struct Backend {
    ready: AtomicBool,
    calls: AtomicUsize,
}

impl Source for Backend {
    type Context = usize;
    type Key = u8;
    type Value = usize;
    type Error = !;

    async fn fetch(&self, context: &usize, keys: &[u8]) -> SourceRows<u8, usize, !> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        poll_fn(|_| {
            if self.ready.load(Ordering::Relaxed) {
                Poll::Ready(Ok(keys.iter().map(|key| (*key, Ok(*context))).collect()))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

fn loader(ready: bool) -> Loader<Backend> {
    Loader::new(Backend {
        ready: AtomicBool::new(ready),
        calls: AtomicUsize::new(0),
    })
}

struct StringBackend {
    ready: AtomicBool,
    calls: AtomicUsize,
}

impl Source for StringBackend {
    type Context = usize;
    type Key = String;
    type Value = usize;
    type Error = &'static str;

    async fn fetch(
        &self,
        context: &usize,
        keys: &[String],
    ) -> SourceRows<String, usize, Self::Error> {
        let batch = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        poll_fn(|_| {
            if self.ready.load(Ordering::Relaxed) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        Ok(keys
            .iter()
            .filter(|key| key.as_str() != "missing")
            .map(|key| {
                let result = if key == "failed" {
                    Err("backend failure")
                } else {
                    Ok(context + batch)
                };
                (key.clone(), result)
            })
            .collect())
    }
}

fn string_loader(ready: bool) -> Loader<StringBackend> {
    Loader::new(StringBackend {
        ready: AtomicBool::new(ready),
        calls: AtomicUsize::new(0),
    })
}

#[test]
fn borrowed_string_keys_share_owned_demands_and_cached_outcomes() {
    fn assert_send(_: &impl Send) {}

    let loader = string_loader(true);
    let operation = async {
        futures_util::join!(
            loader.load("ok".to_owned()),
            loader.load_ref("ok"),
            loader.load_ref("failed"),
            loader.load_ref("missing"),
        )
    };
    assert_send(&operation);
    let (owned, borrowed, failed, missing) = drive(operation, &loader, &7).now_or_never().unwrap();
    let owned = owned.unwrap();
    let borrowed = borrowed.unwrap();
    assert_eq!(*borrowed, 8);
    assert!(std::ptr::eq(&raw const *owned, &raw const *borrowed));
    let Err(LoadError::Backend(failed)) = failed else {
        panic!("expected a backend failure");
    };
    std::assert_matches!(missing, Err(LoadError::MissingRecord));

    let cached = loader.load_ref("ok").now_or_never().unwrap().unwrap();
    assert!(std::ptr::eq(&raw const *borrowed, &raw const *cached));
    let Some(Err(LoadError::Backend(cached))) = loader.load_ref("failed").now_or_never() else {
        panic!("expected a cached backend failure");
    };
    assert!(Arc::ptr_eq(&failed, &cached));
    std::assert_matches!(
        loader.load_ref("missing").now_or_never(),
        Some(Err(LoadError::MissingRecord))
    );
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn cow_ids_share_string_lookups_and_cache_invalidation() {
    use std::borrow::Cow;

    let loader = string_loader(true);
    let ids = [Cow::Borrowed("ok"), Cow::Owned("ok".to_owned())];
    let (single, list) = drive(
        async {
            futures_util::join!(
                loader.load_ref("ok"),
                try_rows(ids.iter().map(|id| loader.load_ref(id)))
            )
        },
        &loader,
        &7,
    )
    .now_or_never()
    .unwrap();
    let single = single.unwrap();
    for row in list.unwrap() {
        assert!(std::ptr::eq(&raw const *single, &raw const *row));
    }
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
    let fresh = drive(loader.reload_ref(&ids[1]), &loader, &7)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(*fresh, 9);
    assert!(loader.invalidate(&ids[0]));
    assert!(!loader.invalidate("ok"));
}

#[test]
fn reload_ref_refreshes_cached_values_and_errors() {
    fn assert_send(_: &impl Send) {}

    let loader = string_loader(true);
    let operation = async {
        futures_util::join!(
            loader.load_ref("ok"),
            loader.load_ref("failed"),
            loader.load_ref("missing"),
        )
    };
    let (old, old_failed, old_missing) = drive(operation, &loader, &7).now_or_never().unwrap();
    let old = old.unwrap();
    let Err(LoadError::Backend(old_failed)) = old_failed else {
        panic!("expected a backend failure");
    };
    std::assert_matches!(old_missing, Err(LoadError::MissingRecord));

    let operation = async {
        futures_util::join!(
            loader.reload_ref("ok"),
            loader.reload_ref("failed"),
            loader.reload_ref("missing"),
        )
    };
    assert_send(&operation);
    let (current, failed, missing) = drive(operation, &loader, &7).now_or_never().unwrap();
    let current = current.unwrap();
    assert_eq!(*old, 8);
    assert_eq!(*current, 9);
    let cached = loader.load_ref("ok").now_or_never().unwrap().unwrap();
    assert!(std::ptr::eq(&raw const *current, &raw const *cached));
    let Err(LoadError::Backend(failed)) = failed else {
        panic!("expected a refreshed backend failure");
    };
    assert!(!Arc::ptr_eq(&old_failed, &failed));
    std::assert_matches!(missing, Err(LoadError::MissingRecord));
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 2);
}

#[test]
fn reload_ref_preserves_in_flight_generations() {
    let loader = string_loader(false);
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut old = Box::pin(loader.load_ref("ok"));
    assert!(old.as_mut().poll(&mut cx).is_pending());
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut current = Box::pin(loader.reload_ref("ok"));
    assert!(current.as_mut().poll(&mut cx).is_pending());

    loader.source.ready.store(true, Ordering::Relaxed);
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*old.now_or_never().unwrap().unwrap(), 8);
    assert_eq!(*current.now_or_never().unwrap().unwrap(), 9);
    assert_eq!(*loader.load_ref("ok").now_or_never().unwrap().unwrap(), 9);
    assert!(loader.state.lock().unwrap().retired.is_empty());
    assert!(loader.invalidate("ok"));
    assert!(!loader.invalidate("ok"));
}

#[test]
fn borrowed_string_keys_cannot_join_a_replacement_driver() {
    for retire in [false, true] {
        let loader = string_loader(false);
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &7));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let mut old = Box::pin(loader.load_ref("ok"));
        assert!(old.as_mut().poll(&mut cx).is_pending());
        if retire {
            assert!(loader.invalidate("ok"));
        }
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        drop(owner);

        loader.source.ready.store(true, Ordering::Relaxed);
        assert_eq!(
            *drive(loader.load_ref("ok"), &loader, &10)
                .now_or_never()
                .unwrap()
                .unwrap(),
            // The replacement fetches exactly once even with a retired reader.
            12
        );
        assert_cancelled(old.now_or_never().unwrap());
        assert!(loader.state.lock().unwrap().retired.is_empty());
    }
}

#[derive(Default)]
struct ControlledBackend {
    released: AtomicUsize,
    batches: Mutex<Vec<Vec<u8>>>,
}

impl Source for ControlledBackend {
    type Context = usize;
    type Key = u8;
    type Value = usize;
    type Error = !;

    async fn fetch(&self, context: &usize, keys: &[u8]) -> SourceRows<u8, usize, !> {
        let batch = {
            let mut batches = self.batches.lock().unwrap();
            batches.push(keys.to_vec());
            batches.len()
        };
        poll_fn(|_| {
            if self.released.load(Ordering::Relaxed) >= batch {
                Poll::Ready(Ok(keys
                    .iter()
                    .map(|&key| (key, Ok(context + batch)))
                    .collect()))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

#[test]
fn invalidating_an_absent_key_returns_false_without_disturbing_cached_values() {
    let loader = loader(true);
    assert!(!loader.invalidate(&1));
    assert!(!loader.has_pending());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 0);

    let value = drive(loader.load(1), &loader, &7)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert!(!loader.invalidate(&2));
    assert_eq!(*loader.load(1).now_or_never().unwrap().unwrap(), 7);
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
    assert!(!loader.has_pending());

    assert!(loader.invalidate(&1));
    assert!(!loader.invalidate(&1));
    assert_eq!(*value, 7);
    assert!(!loader.has_pending());
}

#[test]
fn invalidating_an_unread_queued_key_skips_its_fetch_and_allows_reloading() {
    for indexed in [false, true] {
        let loader = Loader::new(ControlledBackend::default());
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let mut consumer = Box::pin(loader.load(1));
        assert!(consumer.as_mut().poll(&mut cx).is_pending());
        if indexed {
            let mut other = Box::pin(loader.load(2));
            assert!(other.as_mut().poll(&mut cx).is_pending());
            assert!(loader.invalidate(&2));
            drop(other);
            assert!(loader.state.lock().unwrap().pending.indexed.is_some());
        }
        drop(consumer);
        assert!(loader.has_pending());
        assert!(loader.invalidate(&1));
        assert!(!loader.has_pending());
        // Model serving having observed work immediately before invalidation.
        let driver_id = loader.state.lock().unwrap().driver.as_ref().unwrap().id;
        assert!(loader.flush(&7, driver_id).now_or_never().is_some());
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert!(loader.source.batches.lock().unwrap().is_empty());

        let mut reloaded = Box::pin(loader.load(1));
        assert!(reloaded.as_mut().poll(&mut cx).is_pending());
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1]]);
        loader.source.released.store(1, Ordering::Relaxed);
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert_eq!(*reloaded.now_or_never().unwrap().unwrap(), 8);
    }
}

#[test]
fn invalidating_an_unread_queued_key_preserves_other_demands() {
    let loader = Loader::new(ControlledBackend::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let [mut first, mut middle, mut last] = [1, 2, 3].map(|key| Box::pin(loader.load(key)));
    for consumer in [&mut first, &mut middle, &mut last] {
        assert!(consumer.as_mut().poll(&mut cx).is_pending());
    }
    drop(middle);
    assert!(loader.invalidate(&2));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1, 3]]);

    loader.source.released.store(1, Ordering::Relaxed);
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*first.now_or_never().unwrap().unwrap(), 8);
    assert_eq!(*last.now_or_never().unwrap().unwrap(), 8);
}

#[test]
fn repeated_cancellation_releases_empty_queues_and_bounds_sparse_queues() {
    let loader = loader(true);
    let mut cx = Context::from_waker(Waker::noop());
    for _ in 0..256 {
        let mut driver = Box::pin(drive(std::future::pending::<()>(), &loader, &7));
        assert!(driver.as_mut().poll(&mut cx).is_pending());
        let mut demand = Box::pin(loader.load(1));
        assert!(demand.as_mut().poll(&mut cx).is_pending());
        assert!(loader.invalidate(&1));
        drop(driver);
        assert_cancelled(demand.now_or_never().unwrap());
    }
    assert!(loader.state.lock().unwrap().pending.indexed.is_none());

    let mut driver = pin!(drive(std::future::pending::<()>(), &loader, &7));
    assert!(driver.as_mut().poll(&mut cx).is_pending());
    let mut live = Box::pin(loader.load(2));
    assert!(live.as_mut().poll(&mut cx).is_pending());
    for _ in 0..256 {
        let mut demand = Box::pin(loader.load(1));
        assert!(demand.as_mut().poll(&mut cx).is_pending());
        assert!(loader.invalidate(&1));
        drop(demand);
    }
    {
        let state = loader.state.lock().unwrap();
        let slots = &state.pending.indexed.as_ref().unwrap().slots;
        assert_eq!(slots, &[Some(2)]);
        assert!(slots.capacity() <= 16);
    }
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 0);
    assert!(driver.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*live.now_or_never().unwrap().unwrap(), 7);
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn cancellation_compacts_a_large_batch_and_preserves_retry_order() {
    let loader = Loader::new(ControlledBackend::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut consumers = Vec::new();
    for key in (0..128).rev() {
        let mut consumer = Box::pin(loader.load(key));
        assert!(consumer.as_mut().poll(&mut cx).is_pending());
        consumers.push(consumer);
        if !matches!(key, 3 | 51 | 119) {
            assert!(loader.invalidate(&key));
        }
    }
    drop(owner);
    {
        let state = loader.state.lock().unwrap();
        let slots = &state.pending.indexed.as_ref().unwrap().slots;
        assert_eq!(slots, &[Some(119), Some(51), Some(3)]);
        assert!(slots.capacity() <= 16);
    }
    // Removing a survivor must use its updated slot.
    assert!(loader.invalidate(&51));
    loader.source.released.store(1, Ordering::Relaxed);
    let result = drive(loader.load(3), &loader, &7).now_or_never().unwrap();
    assert_eq!(*result.unwrap(), 8);
    assert_eq!(*loader.source.batches.lock().unwrap(), [vec![119, 3]]);
    for consumer in consumers {
        assert_cancelled(consumer.now_or_never().unwrap());
    }
}

#[test]
fn bulk_invalidation_preserves_demand_order_and_appends_reloaded_keys() {
    let loader = Loader::new(ControlledBackend::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut consumers = Vec::new();
    for key in 0..128 {
        let mut consumer = Box::pin(loader.load(key));
        assert!(consumer.as_mut().poll(&mut cx).is_pending());
        consumers.push(Some(consumer));
    }
    for key in (0..128).step_by(2) {
        drop(consumers[usize::from(key)].take());
        assert!(loader.invalidate(&key));
    }
    for key in (0..128).step_by(2).rev() {
        let mut consumer = Box::pin(loader.load(key));
        assert!(consumer.as_mut().poll(&mut cx).is_pending());
        consumers[usize::from(key)] = Some(consumer);
    }
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let expected: Vec<_> = (1..128)
        .step_by(2)
        .chain((0..128).step_by(2).rev())
        .collect();
    assert_eq!(*loader.source.batches.lock().unwrap(), [expected]);
    loader.source.released.store(1, Ordering::Relaxed);
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    for consumer in consumers.into_iter().flatten() {
        assert_eq!(*consumer.now_or_never().unwrap().unwrap(), 8);
    }
    assert!(!loader.has_pending());
}

#[test]
fn invalidating_an_unread_queued_key_preserves_retired_readers() {
    let loader = Loader::new(ControlledBackend::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut old = Box::pin(loader.load(1));
    assert!(old.as_mut().poll(&mut cx).is_pending());
    assert!(loader.invalidate(&1));
    let mut current = Box::pin(loader.load(1));
    assert!(current.as_mut().poll(&mut cx).is_pending());
    drop(current);
    assert!(loader.invalidate(&1));

    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1]]);
    loader.source.released.store(1, Ordering::Relaxed);
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*old.now_or_never().unwrap().unwrap(), 8);
}

struct RejectStale(AtomicBool);
impl Source for RejectStale {
    type Context = ();
    type Key = u8;
    type Value = u8;
    type Error = &'static str;

    async fn fetch(&self, (): &(), keys: &[u8]) -> SourceRows<u8, u8, Self::Error> {
        if !self.0.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        if keys.contains(&1) {
            return Err("invalidated record");
        }
        assert_eq!(keys, [2]);
        Ok(vec![(2, Ok(2))])
    }
}

#[test]
fn abandoned_invalidated_key_cannot_fail_a_live_batch() {
    for invalidate_first in [true, false] {
        let loader = Loader::new(RejectStale(AtomicBool::new(true)));
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &()));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let mut old = Box::pin(loader.load(1));
        let mut live = Box::pin(loader.load(2));
        assert!(old.as_mut().poll(&mut cx).is_pending());
        assert!(live.as_mut().poll(&mut cx).is_pending());
        if invalidate_first {
            assert!(loader.invalidate(&1));
            drop(old);
        } else {
            drop(old);
            assert!(loader.invalidate(&1));
        }
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert_eq!(*live.now_or_never().unwrap().unwrap(), 2);
        assert_eq!(*loader.load(2).now_or_never().unwrap().unwrap(), 2);
    }
}

#[test]
fn cancelled_driver_cannot_retry_an_invalidated_key_and_fail_a_live_batch() {
    for in_flight in [false, true] {
        for invalidate_first in [false, true] {
            let loader = Loader::new(RejectStale(AtomicBool::new(false)));
            let mut cx = Context::from_waker(Waker::noop());
            let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &()));
            assert!(owner.as_mut().poll(&mut cx).is_pending());
            let mut live = Box::pin(loader.load(2));
            let mut stale = Box::pin(loader.load(1));
            assert!(live.as_mut().poll(&mut cx).is_pending());
            if in_flight {
                assert!(stale.as_mut().poll(&mut cx).is_pending());
            }
            assert!(owner.as_mut().poll(&mut cx).is_pending());
            if !in_flight {
                assert!(stale.as_mut().poll(&mut cx).is_pending());
            }
            if invalidate_first {
                assert!(loader.invalidate(&1));
            }
            drop(owner);
            if !invalidate_first {
                assert!(loader.invalidate(&1));
            }

            // Neither old consumer has observed cancellation when the retry runs.
            loader.source.0.store(true, Ordering::Relaxed);
            let result = drive(loader.load(2), &loader, &()).now_or_never().unwrap();
            assert_eq!(*result.unwrap(), 2);
            assert_eq!(*loader.load(2).now_or_never().unwrap().unwrap(), 2);
            assert!(matches!(
                stale.now_or_never(),
                Some(Err(LoadError::Cancelled))
            ));
            assert!(matches!(
                live.now_or_never(),
                Some(Err(LoadError::Cancelled))
            ));
        }
    }
}

#[test]
fn retired_inflight_reader_only_receives_its_own_driver_result() {
    for cancel in [false, true] {
        let loader = Loader::new(ControlledBackend::default());
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &7));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let mut old = Box::pin(loader.load(1));
        assert!(old.as_mut().poll(&mut cx).is_pending());
        assert!(owner.as_mut().poll(&mut cx).is_pending());

        // The first generation already has a fetch. Discard the second
        // generation without adding its key to the next batch.
        assert!(loader.invalidate(&1));
        let mut abandoned = Box::pin(loader.load(1));
        assert!(abandoned.as_mut().poll(&mut cx).is_pending());
        drop(abandoned);
        assert!(loader.invalidate(&1));
        assert!(!loader.has_pending());
        if cancel {
            drop(owner);
            assert!(!loader.has_pending());
            assert_cancelled(old.now_or_never().unwrap());
            assert!(!loader.has_pending());
        } else {
            let mut live = Box::pin(loader.load(2));
            assert!(live.as_mut().poll(&mut cx).is_pending());
            loader.source.released.store(2, Ordering::Relaxed);
            assert!(owner.as_mut().poll(&mut cx).is_pending());
            assert_eq!(*old.now_or_never().unwrap().unwrap(), 8);
            assert_eq!(*live.now_or_never().unwrap().unwrap(), 9);
            assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1], vec![2]]);
        }
    }
}

#[test]
fn invalidation_during_fetch_preserves_old_results_and_fetches_a_new_generation() {
    let loader = Loader::new(ControlledBackend::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut old = Box::pin(loader.load(1));
    assert!(old.as_mut().poll(&mut cx).is_pending());
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert!(loader.state.lock().unwrap().flushing_through.is_some());
    assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1]]);

    assert!(loader.invalidate(&1));
    let mut reload = Box::pin(loader.load(1));
    assert!(reload.as_mut().poll(&mut cx).is_pending());
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1]]);

    loader.source.released.store(1, Ordering::Relaxed);
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1], vec![1]]);
    let old = old.now_or_never().unwrap().unwrap();
    assert_eq!(*old, 8);
    assert!(loader.state.lock().unwrap().retired.is_empty());
    assert!(reload.as_mut().poll(&mut cx).is_pending());

    loader.source.released.store(2, Ordering::Relaxed);
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*reload.now_or_never().unwrap().unwrap(), 9);
    assert_eq!(*loader.load(1).now_or_never().unwrap().unwrap(), 9);
    assert_eq!(*old, 8);
    assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1], vec![1]]);
}

#[test]
fn invalidations_before_fetch_share_one_batch_across_entry_generations() {
    for retire_last in [false, true] {
        let loader = Loader::new(ControlledBackend::default());
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
        assert!(owner.as_mut().poll(&mut cx).is_pending());

        let mut consumers = Vec::new();
        for generation in 0..3 {
            let mut consumer = Box::pin(loader.load(1));
            assert!(consumer.as_mut().poll(&mut cx).is_pending());
            consumers.push(consumer);
            if generation < 2 || retire_last {
                assert!(loader.invalidate(&1));
            }
        }

        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1]]);
        loader.source.released.store(1, Ordering::Relaxed);
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        for consumer in consumers {
            assert_eq!(*consumer.now_or_never().unwrap().unwrap(), 8);
        }
        assert!(loader.state.lock().unwrap().retired.is_empty());
        assert!(!loader.has_pending());
        assert_eq!(*loader.source.batches.lock().unwrap(), [vec![1]]);
    }
}

#[test]
fn cancelled_batch_requeues_overlapping_pending_keys_once() {
    let loader = Loader::new(ControlledBackend::default());
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut old = Box::pin(loader.load(1));
    assert!(old.as_mut().poll(&mut cx).is_pending());
    assert!(owner.as_mut().poll(&mut cx).is_pending());

    assert!(loader.invalidate(&1));
    let mut reload = Box::pin(loader.load(1));
    let mut other = Box::pin(loader.load(2));
    assert!(reload.as_mut().poll(&mut cx).is_pending());
    assert!(other.as_mut().poll(&mut cx).is_pending());
    drop(owner);
    assert_cancelled(old.now_or_never().unwrap());
    assert_cancelled(reload.now_or_never().unwrap());
    assert_cancelled(other.now_or_never().unwrap());

    loader.source.released.store(2, Ordering::Relaxed);
    let results = drive(rows([1, 2].map(|key| loader.load(key))), &loader, &9)
        .now_or_never()
        .unwrap();
    for result in results {
        assert_eq!(*result.unwrap(), 11);
    }
    assert_eq!(
        *loader.source.batches.lock().unwrap(),
        [vec![1], vec![1, 2]]
    );
    assert!(loader.state.lock().unwrap().retired.is_empty());
}

#[test]
fn a_pair_serves_distinct_loader_types_until_both_complete() {
    for left_first in [false, true] {
        let loaders = (Loader::new(ControlledBackend::default()), loader(false));
        let mut task = pin!(drive(
            join(loaders.0.load(1), loaders.1.load(2)),
            &loaders,
            &7,
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        assert_eq!(*loaders.0.source.batches.lock().unwrap(), [vec![1]]);
        assert_eq!(loaders.1.source.calls.load(Ordering::Relaxed), 1);

        if left_first {
            loaders.0.source.released.store(1, Ordering::Relaxed);
        } else {
            loaders.1.source.ready.store(true, Ordering::Relaxed);
        }
        assert!(task.as_mut().poll(&mut cx).is_pending());
        if left_first {
            assert_eq!(*loaders.0.load(1).now_or_never().unwrap().unwrap(), 8);
        } else {
            assert_eq!(*loaders.1.load(2).now_or_never().unwrap().unwrap(), 7);
        }

        loaders.0.source.released.store(1, Ordering::Relaxed);
        loaders.1.source.ready.store(true, Ordering::Relaxed);
        let Poll::Ready((left, right)) = task.as_mut().poll(&mut cx) else {
            panic!("both loaders should complete");
        };
        assert_eq!((*left.unwrap(), *right.unwrap()), (8, 7));
        assert_eq!(loaders.0.source.batches.lock().unwrap().len(), 1);
        assert_eq!(loaders.1.source.calls.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn named_loaders_serve_three_sources_concurrently_and_cancel_together() {
    loaders! {
        struct Loaders {
            first: Loader<ControlledBackend>,
            second: Loader<Backend>,
            third: Loader<Backend>,
        }
    }

    let loaders = Loaders {
        first: Loader::new(ControlledBackend::default()),
        second: loader(false),
        third: loader(false),
    };
    let mut task = Box::pin(drive(
        async {
            futures_util::join!(
                loaders.first.load(1),
                loaders.second.load(2),
                loaders.third.load(3),
                loaders.third.load(3),
            )
        },
        &loaders,
        &7,
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    // A blocked earlier source must not prevent later sources from fetching.
    assert_eq!(*loaders.first.source.batches.lock().unwrap(), [vec![1]]);
    assert_eq!(loaders.second.source.calls.load(Ordering::Relaxed), 1);
    assert_eq!(loaders.third.source.calls.load(Ordering::Relaxed), 1);

    loaders.third.source.ready.store(true, Ordering::Relaxed);
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(*loaders.third.load(3).now_or_never().unwrap().unwrap(), 7);
    loaders.second.source.ready.store(true, Ordering::Relaxed);
    loaders.first.source.released.store(1, Ordering::Relaxed);
    let Poll::Ready((first, second, third, same_third)) = task.as_mut().poll(&mut cx) else {
        panic!("all named loaders should complete");
    };
    let (third, same_third) = (third.unwrap(), same_third.unwrap());
    assert_eq!((*first.unwrap(), *second.unwrap(), *third), (8, 7, 7));
    assert!(std::ptr::eq(&raw const *third, &raw const *same_third));
    drop(task);

    let mut owner = Box::pin(drive(std::future::pending::<()>(), &loaders, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut first = Box::pin(loaders.first.load(4));
    let mut second = Box::pin(loaders.second.load(4));
    let mut third = Box::pin(loaders.third.load(4));
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert!(second.as_mut().poll(&mut cx).is_pending());
    assert!(third.as_mut().poll(&mut cx).is_pending());
    drop(owner);
    assert_cancelled(first.now_or_never().unwrap());
    assert_cancelled(second.now_or_never().unwrap());
    assert_cancelled(third.now_or_never().unwrap());
}

#[test]
fn named_loaders_compose_borrowed_sets_and_mapped_contexts() {
    fn assert_send(_: &impl Send) {}

    struct Request {
        primary: usize,
        secondary: usize,
    }
    loaders! {
        struct Single<'a> {
            value: &'a Loader<Backend>
        }
    }
    loaders! {
        struct Mapped<'a, 'b> {
            primary: MapContext<Single<'a>, Request, usize>,
            secondary: MapContext<&'b Loader<Backend>, Request, usize>,
        }
    }
    loaders! {
        #[derive(Default)]
        struct Empty {}
    }

    let first = loader(true);
    let second = loader(true);
    let loaders = Mapped {
        primary: MapContext::new(Single { value: &first }, |cx| &cx.primary),
        secondary: MapContext::new(&second, |cx| &cx.secondary),
    };
    let context = Request {
        primary: 7,
        secondary: 9,
    };
    let task = drive(
        join(loaders.primary.value.load(1), loaders.secondary.load(2)),
        &loaders,
        &context,
    );
    assert_send(&task);
    let (primary, secondary) = task.now_or_never().unwrap();
    assert_eq!((*primary.unwrap(), *secondary.unwrap()), (7, 9));
    assert_eq!(
        drive(async { 42 }, &Empty::default(), &()).now_or_never(),
        Some(42)
    );
}

struct TextBackend {
    ready: AtomicBool,
    calls: AtomicUsize,
}

impl Source for TextBackend {
    type Context = String;
    type Key = u8;
    type Value = String;
    type Error = !;

    async fn fetch(&self, context: &String, keys: &[u8]) -> SourceRows<u8, String, !> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        poll_fn(|_| {
            if self.ready.load(Ordering::Relaxed) {
                Poll::Ready(Ok(keys
                    .iter()
                    .map(|&key| (key, Ok(context.clone())))
                    .collect()))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

#[test]
fn mapped_contexts_serve_distinct_types_independently_and_share_cached_outcomes() {
    fn assert_send(_: &impl Send) {}

    struct Request {
        number: usize,
        text: String,
    }

    for number_first in [false, true] {
        let context = Request {
            number: 7,
            text: "tenant".to_owned(),
        };
        let loaders: (
            MappedLoader<Backend, Request>,
            MappedLoader<TextBackend, Request>,
        ) = (
            loader(false).map_context(|cx| &cx.number),
            Loader::new(TextBackend {
                ready: AtomicBool::new(false),
                calls: AtomicUsize::new(0),
            })
            .map_context(|cx| &cx.text),
        );
        let mut task = Box::pin(drive(
            async {
                futures_util::join!(
                    loaders.0.load(1),
                    loaders.0.load(1),
                    loaders.1.load(2),
                    loaders.1.load(2),
                )
            },
            &loaders,
            &context,
        ));
        assert_send(&task);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        loaders
            .0
            .source
            .ready
            .store(number_first, Ordering::Relaxed);
        loaders
            .1
            .source
            .ready
            .store(!number_first, Ordering::Relaxed);
        assert!(task.as_mut().poll(&mut cx).is_pending());
        if number_first {
            assert_eq!(*loaders.0.load(1).now_or_never().unwrap().unwrap(), 7);
        } else {
            assert_eq!(
                *loaders.1.load(2).now_or_never().unwrap().unwrap(),
                "tenant"
            );
        }
        loaders.0.source.ready.store(true, Ordering::Relaxed);
        loaders.1.source.ready.store(true, Ordering::Relaxed);
        let Poll::Ready((number, same_number, text, same_text)) = task.as_mut().poll(&mut cx)
        else {
            panic!("both projected contexts should complete");
        };
        let (number, same_number) = (number.unwrap(), same_number.unwrap());
        let (text, same_text) = (text.unwrap(), same_text.unwrap());
        assert_eq!(*number, 7);
        assert_eq!(*text, "tenant");
        assert!(std::ptr::eq(&raw const *number, &raw const *same_number));
        assert!(std::ptr::eq(&raw const *text, &raw const *same_text));
        assert_eq!(loaders.0.source.calls.load(Ordering::Relaxed), 1);
        assert_eq!(loaders.1.source.calls.load(Ordering::Relaxed), 1);
        drop(task);
        assert!(loaders.0.state.lock().unwrap().driver.is_none());
        assert!(loaders.1.state.lock().unwrap().driver.is_none());
    }
}

#[test]
fn mapped_contexts_compose_borrowed_sets_and_select_distinct_fields_of_one_type() {
    struct Request {
        primary: usize,
        secondary: usize,
    }
    struct Envelope {
        request: Request,
    }
    let context = Envelope {
        request: Request {
            primary: 7,
            secondary: 11,
        },
    };
    let loaders = (loader(true), loader(true));
    let serving = (
        (&loaders.0).map_context(|cx: &Request| &cx.primary),
        (&loaders.1).map_context(|cx: &Request| &cx.secondary),
    )
        .map_context(|cx: &Envelope| &cx.request);
    let (primary, secondary) = drive(
        join(loaders.0.load(1), loaders.1.load(1)),
        &serving,
        &context,
    )
    .now_or_never()
    .unwrap();
    assert_eq!((*primary.unwrap(), *secondary.unwrap()), (7, 11));
}

#[test]
fn mapped_contexts_preserve_cancellation_and_allow_reset_with_new_context() {
    struct Request(usize);
    let mut loader = loader(false).map_context(|cx: &Request| &cx.0);
    let context = Request(7);
    let mut consumer = Box::pin(loader.load(1));
    let mut task = Box::pin(drive(consumer.as_mut(), &loader, &context));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    drop(task);
    assert_cancelled(consumer.now_or_never().unwrap());
    assert!(loader.state.lock().unwrap().driver.is_none());

    loader.reset();
    loader.source.ready.store(true, Ordering::Relaxed);
    let result = drive(loader.load(1), &loader, &Request(19))
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(*result, 19);
}

struct UnorderedLoaders<'a>(&'a [Loader<Backend>]);

impl Serve<usize> for UnorderedLoaders<'_> {
    async fn serve(&self, context: &usize, progress: &Progress) {
        let mut serving: FuturesUnordered<_> = self
            .0
            .iter()
            .map(|loader| loader.serve(context, progress))
            .collect();
        assert!(serving.next().await.is_none(), "serving must not complete");
    }
}

#[test]
fn unordered_serving_wakes_idle_loaders_for_new_batches() {
    let loaders = Arc::new([loader(true), loader(true)]);
    let task_loaders = Arc::clone(&loaders);
    let mut pool = LocalPool::new();
    let task = pool
        .spawner()
        .spawn_local_with_handle(async move {
            let serving = UnorderedLoaders(task_loaders.as_slice());
            drive(
                async {
                    let mut values = Vec::new();
                    for key in 0..3 {
                        for loader in task_loaders.iter() {
                            values.push(*loader.load(key).await.unwrap());
                        }
                    }
                    values
                },
                &serving,
                &7,
            )
            .await
        })
        .unwrap();

    pool.run_until_stalled();
    assert_eq!(
        task.now_or_never()
            .expect("queued keys must wake idle serving children"),
        vec![7; 6]
    );
    for loader in loaders.iter() {
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 3);
        assert!(loader.state.lock().unwrap().driver.is_none());
    }
}

#[test]
fn unordered_serving_wakes_the_original_driver_on_misuse() {
    let loaders = [loader(false)];
    let serving = UnorderedLoaders(&loaders);
    let mut owner = pin!(drive(
        async {
            assert_misuse(loaders[0].load(1).await);
            std::future::pending::<()>().await;
        },
        &serving,
        &7,
    ));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert!(loaders[0].state.lock().unwrap().flushing_through.is_some());

    assert_misuse(
        drive(loaders[0].load(2), &serving, &8)
            .now_or_never()
            .unwrap(),
    );
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert!(loaders[0].state.lock().unwrap().flushing_through.is_none());
    assert_eq!(loaders[0].source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn a_spawned_consumer_wakes_the_driver_and_receives_its_result() {
    let loader = Arc::new(loader(true));
    let mut pool = LocalPool::new();
    let spawner = pool.spawner();
    let consumer_spawner = spawner.clone();
    let task_loader = Arc::clone(&loader);
    let task = spawner
        .spawn_local_with_handle(async move {
            drive(
                async {
                    let consumer_loader = Arc::clone(&task_loader);
                    consumer_spawner
                        .spawn_local_with_handle(async move { consumer_loader.load(1).await })
                        .unwrap()
                        .await
                },
                task_loader.as_ref(),
                &7,
            )
            .await
        })
        .unwrap();

    pool.run_until_stalled();
    let result = task
        .now_or_never()
        .expect("the driver and spawned consumer should finish without external wakes");
    assert_eq!(*result.unwrap(), 7);
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
    assert!(loader.state.lock().unwrap().driver.is_none());
}

#[test]
fn unpin_rows_preserve_order_and_support_pinned_outputs() {
    for len in [0_u8, 1, 16, 17, 33, 65] {
        let (senders, receivers): (Vec<_>, Vec<_>) =
            (0..len).map(|_| oneshot::channel::<u8>()).unzip();
        // Filtering removes the exact size hint; the async blocks are !Unpin,
        // and their outputs are !Unpin too.
        let mut task = pin!(rows_unpin(receivers.into_iter().filter(|_| true).map(
            |ready| Box::pin(async { (ready.await.unwrap(), std::marker::PhantomPinned) }),
        )));
        let mut cx = Context::from_waker(Waker::noop());
        if len > 0 {
            assert!(task.as_mut().poll(&mut cx).is_pending());
        }
        for (key, sender) in (0..len).zip(senders).rev() {
            sender.send(key).unwrap();
            if key > 0 {
                assert!(task.as_mut().poll(&mut cx).is_pending());
            }
        }
        let Poll::Ready(values) = task.as_mut().poll(&mut cx) else {
            panic!("all rows should complete");
        };
        assert_eq!(
            values.into_iter().map(|(key, _)| key).collect::<Vec<_>>(),
            (0..len).collect::<Vec<_>>()
        );
    }
}

#[test]
fn unpin_rows_drop_completed_futures_and_cancel_pending_rows() {
    struct DropCount<'a>(&'a AtomicUsize);
    impl Drop for DropCount<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let future_drops = AtomicUsize::new(0);
    let output_drops = AtomicUsize::new(0);
    let mut task = Box::pin(rows_unpin((0..2).map(|row| {
        let guard = DropCount(&future_drops);
        let output_drops = &output_drops;
        Box::pin(async move {
            let _guard = guard;
            if row == 1 {
                std::future::pending::<()>().await;
            }
            DropCount(output_drops)
        })
    })));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(future_drops.load(Ordering::Relaxed), 1);
    assert_eq!(output_drops.load(Ordering::Relaxed), 0);
    assert!(task.as_mut().poll(&mut cx).is_pending());
    drop(task);
    assert_eq!(future_drops.load(Ordering::Relaxed), 2);
    assert_eq!(output_drops.load(Ordering::Relaxed), 1);
}

#[test]
fn unpin_rows_share_the_driver_waker_for_large_borrowed_batches() {
    let loader = loader(false);
    let mut task = pin!(drive(
        rows_unpin((0_u8..65).map(|key| Box::pin(loader.load(key)))),
        &loader,
        &7,
    ));
    let waker = Waker::from(Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert!(
        loader
            .state
            .lock()
            .unwrap()
            .entries
            .values()
            .all(|entry| entry.waiters.is_empty())
    );
    loader.source.ready.store(true, Ordering::Relaxed);
    let Poll::Ready(values) = task.as_mut().poll(&mut cx) else {
        panic!("the batch should complete without foreign waiter wakes");
    };
    assert_eq!(values.len(), 65);
    assert!(values.into_iter().all(|value| *value.unwrap() == 7));
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn try_rows_preserves_order_when_rows_complete_out_of_order() {
    for len in [0_u8, 1, 16, 17, 33] {
        let (senders, receivers): (Vec<_>, Vec<_>) = (0..len)
            .map(|_| oneshot::channel::<Result<u8, &'static str>>())
            .unzip();
        let mut task = pin!(try_rows(
            receivers
                .into_iter()
                .map(|ready| async { ready.await.unwrap() }),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        if len > 0 {
            assert!(task.as_mut().poll(&mut cx).is_pending());
        }
        for (key, sender) in (0..len).zip(senders).rev() {
            sender.send(Ok(key)).unwrap();
            if key > 0 {
                assert!(task.as_mut().poll(&mut cx).is_pending());
            }
        }
        assert_eq!(
            task.as_mut().poll(&mut cx),
            Poll::Ready(Ok((0..len).collect()))
        );
    }
}

#[test]
fn try_rows_waits_for_all_rows_and_returns_first_error_in_input_order() {
    for len in [3, 33] {
        let (senders, receivers): (Vec<_>, Vec<_>) = (0..len)
            .map(|_| oneshot::channel::<Result<(), &'static str>>())
            .unzip();
        let mut senders: Vec<_> = senders.into_iter().map(Some).collect();
        let mut task = pin!(try_rows(
            receivers
                .into_iter()
                .map(|ready| async { ready.await.unwrap() }),
        ));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(task.as_mut().poll(&mut cx).is_pending());
        senders[len - 1].take().unwrap().send(Err("last")).unwrap();
        assert!(task.as_mut().poll(&mut cx).is_pending());
        senders[0].take().unwrap().send(Err("first")).unwrap();
        assert!(task.as_mut().poll(&mut cx).is_pending());
        for sender in &mut senders[1..len - 1] {
            sender.take().unwrap().send(Ok(())).unwrap();
        }
        assert_eq!(task.as_mut().poll(&mut cx), Poll::Ready(Err("first")));
    }
}

#[test]
fn try_rows_batches_borrowed_loads_and_shares_duplicate_outcomes() {
    let loader = string_loader(true);
    let results = drive(
        try_rows(["alice", "bob", "alice"].map(|key| loader.load_ref(key))),
        &loader,
        &7,
    )
    .now_or_never()
    .unwrap()
    .unwrap();
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|value| **value == 8));
    assert!(std::ptr::eq(&raw const *results[0], &raw const *results[2]));
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn grouped_rows_preserve_order_when_groups_complete_out_of_order() {
    let loader = loader(false);
    let (senders, receivers): (Vec<_>, Vec<_>) = (0..33).map(|_| oneshot::channel::<()>()).unzip();
    let mut senders: Vec<_> = senders.into_iter().map(Some).collect();
    let mut task = pin!(drive(
        rows(receivers.into_iter().zip(0_u8..).map(|(ready, key)| {
            let loader = &loader;
            async move {
                ready.await.unwrap();
                (key, *loader.load(key).await.unwrap())
            }
        })),
        &loader,
        &7,
    ));
    let waker = Waker::from(Arc::new(NoopWake));
    let mut cx = Context::from_waker(&waker);
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 0);

    // Complete the partial last group, then the first, then the middle group.
    senders[32].take().unwrap().send(()).unwrap();
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
    assert!(
        loader
            .state
            .lock()
            .unwrap()
            .entries
            .values()
            .all(|entry| entry.waiters.is_empty())
    );
    loader.source.ready.store(true, Ordering::Relaxed);
    for sender in &mut senders[..16] {
        sender.take().unwrap().send(()).unwrap();
    }
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 2);
    for sender in &mut senders[16..32] {
        sender.take().unwrap().send(()).unwrap();
    }
    let Poll::Ready(results) = task.as_mut().poll(&mut cx) else {
        panic!("all row groups should complete");
    };
    assert_eq!(results, (0_u8..33).map(|key| (key, 7)).collect::<Vec<_>>());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 3);
    assert!(
        loader
            .state
            .lock()
            .unwrap()
            .entries
            .values()
            .all(|entry| entry.waiters.is_empty())
    );
}

#[test]
fn drive_with_yields_and_wakes_itself_after_32_ready_batches() {
    let loader = loader(true);
    let constructions = AtomicUsize::new(0);
    let count = Arc::new(WakeCount::default());
    let waker = Waker::from(Arc::clone(&count));
    let mut cx = Context::from_waker(&waker);
    let mut task = pin!(drive_with(
        || {
            constructions.fetch_add(1, Ordering::Relaxed);
            async {
                let mut sum = 0;
                for key in 0..65 {
                    sum += *loader.load(key).await.unwrap();
                }
                sum
            }
        },
        &loader,
        &7,
    ));
    assert_eq!(constructions.load(Ordering::Relaxed), 0);
    for expected_yields in 1..=2 {
        assert!(task.as_mut().poll(&mut cx).is_pending());
        assert_eq!(
            loader.source.calls.load(Ordering::Relaxed),
            expected_yields * 32
        );
        assert_eq!(count.0.load(Ordering::Relaxed), expected_yields);
        assert_eq!(constructions.load(Ordering::Relaxed), 1);
    }
    assert_eq!(task.as_mut().poll(&mut cx), Poll::Ready(65 * 7));
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 65);
    assert_eq!(count.0.load(Ordering::Relaxed), 2);
    assert_eq!(constructions.load(Ordering::Relaxed), 1);
}

// Shared-waker tests need stable identity across clones and crate boundaries;
// Waker::noop() fails the driver's will_wake check.
struct NoopWake;

#[allow(clippy::manual_noop_waker)]
impl Wake for NoopWake {
    fn wake(self: Arc<Self>) {}
}

#[derive(Default)]
struct WakeCount(AtomicUsize);

impl Wake for WakeCount {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn cancelled_consumers_release_their_wakers_before_publication() {
    for retire in [false, true] {
        let loader = loader(false);
        let mut owner = Box::pin(drive(loader.load(1), &loader, &7));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let mut cancelled = Vec::new();
        for _ in 0..32 {
            let count = Arc::new(WakeCount::default());
            let waker = Waker::from(Arc::clone(&count));
            let mut consumer_cx = Context::from_waker(&waker);
            let mut consumer = Box::pin(loader.load(1));
            assert!(consumer.as_mut().poll(&mut consumer_cx).is_pending());
            if retire {
                assert!(loader.invalidate(&1));
            }
            drop(consumer);
            drop(waker);
            assert_eq!(Arc::strong_count(&count), 1);
            cancelled.push(count);
        }

        loader.source.ready.store(true, Ordering::Relaxed);
        assert_eq!(*owner.now_or_never().unwrap().unwrap(), 7);
        for count in cancelled {
            assert_eq!(count.0.load(Ordering::Relaxed), 0);
        }
    }
}

#[test]
fn cancelling_one_consumer_preserves_a_shared_waker_registration() {
    for retire in [false, true] {
        let loader = loader(false);
        let mut owner = Box::pin(drive(loader.load(1), &loader, &7));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let count = Arc::new(WakeCount::default());
        let waker = Waker::from(Arc::clone(&count));
        let mut consumer_cx = Context::from_waker(&waker);
        let mut first = Box::pin(loader.load(1));
        let mut second = Box::pin(loader.load(1));
        assert!(first.as_mut().poll(&mut consumer_cx).is_pending());
        assert!(second.as_mut().poll(&mut consumer_cx).is_pending());
        if retire {
            assert!(loader.invalidate(&1));
        }
        drop(first);
        drop(waker);
        assert_eq!(Arc::strong_count(&count), 2);

        loader.source.ready.store(true, Ordering::Relaxed);
        assert_eq!(*owner.now_or_never().unwrap().unwrap(), 7);
        assert_eq!(count.0.load(Ordering::Relaxed), 1);
        assert_eq!(*second.now_or_never().unwrap().unwrap(), 7);
        assert_eq!(Arc::strong_count(&count), 1);
    }
}

#[test]
fn hot_key_waiters_survive_repolling_and_bulk_cancellation() {
    for retire in [false, true] {
        let loader = loader(false);
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &7));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let counts: Vec<_> = (0..128).map(|_| Arc::new(WakeCount::default())).collect();
        let wakers: Vec<_> = counts
            .iter()
            .map(|count| Waker::from(Arc::clone(count)))
            .collect();
        let mut consumers: Vec<_> = (0..128).map(|_| Some(Box::pin(loader.load(1)))).collect();
        for _ in 0..3 {
            for (consumer, waker) in consumers.iter_mut().zip(&wakers) {
                assert!(
                    consumer
                        .as_mut()
                        .unwrap()
                        .as_mut()
                        .poll(&mut Context::from_waker(waker))
                        .is_pending()
                );
            }
        }
        if retire {
            assert!(loader.invalidate(&1));
        }
        for consumer in consumers.iter_mut().step_by(2) {
            drop(consumer.take());
        }
        drop(wakers);
        for (index, count) in counts.iter().enumerate() {
            assert_eq!(Arc::strong_count(count), 1 + index % 2);
        }
        loader.source.ready.store(true, Ordering::Relaxed);
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
        for (index, count) in counts.iter().enumerate() {
            assert_eq!(count.0.load(Ordering::Relaxed), index % 2);
        }
        for consumer in consumers.into_iter().flatten() {
            assert_eq!(*consumer.now_or_never().unwrap().unwrap(), 7);
        }
    }
}

#[test]
fn separate_consumers_are_woken_across_driver_migration() {
    for nested in [false, true] {
        for cancel in [false, true] {
            for before_move in [false, true] {
                let loaders = [loader(!cancel)];
                let serving = UnorderedLoaders(&loaders);
                let operation = std::future::pending::<()>();
                let mut driver: std::pin::Pin<Box<dyn Future<Output = ()> + '_>> = if nested {
                    Box::pin(drive(operation, &serving, &7))
                } else {
                    Box::pin(drive(operation, &loaders[0], &7))
                };
                let original = Arc::new(WakeCount::default());
                let first = Waker::from(original.clone());
                let second = Waker::from(Arc::new(WakeCount::default()));
                let mut first_cx = Context::from_waker(&first);
                let mut second_cx = Context::from_waker(&second);
                assert!(driver.as_mut().poll(&mut first_cx).is_pending());
                if !before_move {
                    assert!(driver.as_mut().poll(&mut second_cx).is_pending());
                }

                // Join an existing demand so waking the serving child cannot
                // mask a missing consumer notification.
                let mut other = Box::pin(loaders[0].load(1));
                let independent = Waker::from(Arc::new(NoopWake));
                assert!(
                    other
                        .as_mut()
                        .poll(&mut Context::from_waker(&independent))
                        .is_pending()
                );
                let mut consumer = Box::pin(loaders[0].load(1));
                assert!(consumer.as_mut().poll(&mut first_cx).is_pending());
                original.0.store(0, Ordering::Relaxed);

                assert!(driver.as_mut().poll(&mut second_cx).is_pending());
                if cancel {
                    drop(driver);
                }
                assert!(
                    original.0.load(Ordering::Relaxed) > 0,
                    "nested={nested}, cancel={cancel}, before_move={before_move}"
                );
                let result = consumer.now_or_never().unwrap();
                if cancel {
                    assert_cancelled(result);
                } else {
                    assert_eq!(*result.unwrap(), 7);
                }
            }
        }
    }
}

#[test]
fn nested_driver_restores_the_outer_operation_poll() {
    for unwind in [false, true] {
        let loader = loader(false);
        let operation = async {
            let mut consumer = pin!(loader.load(1));
            let nested = poll_fn(|cx| {
                // Both operations use the same task waker. Only the outer
                // operation is driving this loader.
                assert!(consumer.as_mut().poll(cx).is_pending());
                assert_eq!(loader.state.lock().unwrap().entries[&1].waiters.len(), 1);
                assert!(!unwind, "nested operation failed");
                Poll::Ready(())
            });
            let result = AssertUnwindSafe(drive(nested, &(), &()))
                .catch_unwind()
                .await;
            assert_eq!(result.is_err(), unwind);
            consumer.await
        };
        let mut driver = pin!(drive(operation, &loader, &7));
        let waker = Waker::from(Arc::new(NoopWake));
        let mut cx = Context::from_waker(&waker);
        assert!(driver.as_mut().poll(&mut cx).is_pending());
        assert!(loader.state.lock().unwrap().entries[&1].waiters.is_empty());
        loader.source.ready.store(true, Ordering::Relaxed);
        assert_eq!(*driver.now_or_never().unwrap().unwrap(), 7);
    }
}

#[test]
fn repolling_updates_the_consumer_waker_and_can_return_to_the_driver_waker() {
    for return_to_driver in [false, true] {
        let loader = loader(false);
        let first = Arc::new(WakeCount::default());
        let second = Arc::new(WakeCount::default());
        let mut consumer = Box::pin(loader.load(1));
        let operation = async {
            for task in [&first, &second] {
                let waker = Waker::from(Arc::clone(task));
                assert!(
                    consumer
                        .as_mut()
                        .poll(&mut Context::from_waker(&waker))
                        .is_pending()
                );
            }
            if return_to_driver {
                poll_fn(|cx| {
                    assert!(consumer.as_mut().poll(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
                assert!(loader.state.lock().unwrap().entries[&1].waiters.is_empty());
            }
            loader.load(1).await
        };
        let mut owner = Box::pin(drive(operation, &loader, &7));
        let waker = Waker::from(Arc::new(NoopWake));
        let mut cx = Context::from_waker(&waker);
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert_eq!(Arc::strong_count(&first), 1);

        loader.source.ready.store(true, Ordering::Relaxed);
        assert_eq!(*owner.now_or_never().unwrap().unwrap(), 7);
        assert_eq!(first.0.load(Ordering::Relaxed), 0);
        assert_eq!(
            second.0.load(Ordering::Relaxed),
            usize::from(!return_to_driver)
        );
        assert_eq!(*consumer.now_or_never().unwrap().unwrap(), 7);
        assert_eq!(Arc::strong_count(&second), 1);
    }
}

#[test]
fn cancelling_an_old_consumer_preserves_a_replacement_driver_registration() {
    let loader = loader(false);
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &7));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let count = Arc::new(WakeCount::default());
    let waker = Waker::from(Arc::clone(&count));
    let mut consumer_cx = Context::from_waker(&waker);
    let mut old = Box::pin(loader.load(1));
    assert!(old.as_mut().poll(&mut consumer_cx).is_pending());
    drop(owner);
    assert_eq!(count.0.load(Ordering::Relaxed), 1);

    let mut replacement = pin!(drive(std::future::pending::<()>(), &loader, &8));
    assert!(replacement.as_mut().poll(&mut cx).is_pending());
    let mut current = Box::pin(loader.load(1));
    assert!(current.as_mut().poll(&mut consumer_cx).is_pending());
    drop(old);

    loader.source.ready.store(true, Ordering::Relaxed);
    assert!(replacement.as_mut().poll(&mut cx).is_pending());
    assert_eq!(count.0.load(Ordering::Relaxed), 2);
    assert_eq!(*current.now_or_never().unwrap().unwrap(), 8);
}

struct CloneTrackedKey {
    value: String,
    clones: Arc<AtomicUsize>,
}

impl Clone for CloneTrackedKey {
    fn clone(&self) -> Self {
        self.clones.fetch_add(1, Ordering::Relaxed);
        Self {
            value: self.value.clone(),
            clones: Arc::clone(&self.clones),
        }
    }
}

impl PartialEq for CloneTrackedKey {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl Eq for CloneTrackedKey {}

impl Hash for CloneTrackedKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.value.hash(state);
    }
}

struct CloneTrackingBackend;

impl Source for CloneTrackingBackend {
    type Context = AtomicBool;
    type Key = CloneTrackedKey;
    type Value = usize;
    type Error = !;

    async fn fetch(
        &self,
        ready: &AtomicBool,
        keys: &[CloneTrackedKey],
    ) -> SourceRows<CloneTrackedKey, usize, !> {
        poll_fn(|_| {
            if ready.load(Ordering::Relaxed) {
                Poll::Ready(Ok(keys.iter().map(|key| (key.clone(), Ok(5))).collect()))
            } else {
                Poll::Pending
            }
        })
        .await
    }
}

#[test]
fn repolling_a_load_does_not_clone_its_key() {
    for retire in [false, true] {
        let loader = Loader::new(CloneTrackingBackend);
        let ready = AtomicBool::new(false);
        let clones = Arc::new(AtomicUsize::new(0));
        let key = CloneTrackedKey {
            value: "a string key".into(),
            clones: Arc::clone(&clones),
        };
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = pin!(drive(std::future::pending::<()>(), &loader, &ready));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let mut consumer = Box::pin(loader.load(key.clone()));
        assert!(consumer.as_mut().poll(&mut cx).is_pending());
        if retire {
            assert!(loader.invalidate(&key));
        }

        let before = clones.load(Ordering::Relaxed);
        for _ in 0..3 {
            assert!(consumer.as_mut().poll(&mut cx).is_pending());
        }
        assert_eq!(clones.load(Ordering::Relaxed), before);

        ready.store(true, Ordering::Relaxed);
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let before = clones.load(Ordering::Relaxed);
        assert_eq!(*consumer.now_or_never().unwrap().unwrap(), 5);
        assert_eq!(clones.load(Ordering::Relaxed), before);
        assert!(loader.state.lock().unwrap().retired.is_empty());
    }
}

#[test]
fn borrowed_loads_copy_keys_only_for_new_demands() {
    let loader = Loader::new(CloneTrackingBackend);
    let ready = AtomicBool::new(false);
    let clones = Arc::new(AtomicUsize::new(0));
    let key = CloneTrackedKey {
        value: "a string key".into(),
        clones: Arc::clone(&clones),
    };
    assert_misuse(loader.load_ref(&key).now_or_never().unwrap());
    assert_eq!(clones.load(Ordering::Relaxed), 0);
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &ready));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut first = Box::pin(loader.load_ref(&key));
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert_eq!(clones.load(Ordering::Relaxed), 2); // Queue and cache keys.

    let mut second = Box::pin(loader.load_ref(&key));
    assert!(second.as_mut().poll(&mut cx).is_pending());
    assert!(first.as_mut().poll(&mut cx).is_pending());
    assert_eq!(clones.load(Ordering::Relaxed), 2);
    ready.store(true, Ordering::Relaxed);
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let copies = clones.load(Ordering::Relaxed);
    assert_eq!(*first.now_or_never().unwrap().unwrap(), 5);
    assert_eq!(*second.now_or_never().unwrap().unwrap(), 5);
    assert_eq!(*loader.load_ref(&key).now_or_never().unwrap().unwrap(), 5);
    drop(owner);
    assert_eq!(*loader.load_ref(&key).now_or_never().unwrap().unwrap(), 5);
    assert_eq!(clones.load(Ordering::Relaxed), copies);

    let missing = CloneTrackedKey {
        value: "uncached".into(),
        clones: Arc::clone(&clones),
    };
    assert_cancelled(loader.load_ref(&missing).now_or_never().unwrap());
    assert_eq!(clones.load(Ordering::Relaxed), copies);
}

struct DropCheckingBackend {
    loader: std::sync::Weak<Loader<Self>>,
    ready: AtomicBool,
    fail: bool,
    drops: AtomicUsize,
    locked_drops: AtomicUsize,
    key_clones: AtomicUsize,
    key_drops: AtomicUsize,
    locked_key_drops: AtomicUsize,
}

struct DropCheckingKey {
    value: u8,
    loader: std::sync::Weak<Loader<DropCheckingBackend>>,
}

impl Clone for DropCheckingKey {
    fn clone(&self) -> Self {
        if let Some(loader) = self.loader.upgrade() {
            loader.source.key_clones.fetch_add(1, Ordering::Relaxed);
        }
        Self {
            value: self.value,
            loader: self.loader.clone(),
        }
    }
}

impl PartialEq for DropCheckingKey {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl Eq for DropCheckingKey {}

impl Hash for DropCheckingKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.value.hash(state);
    }
}

impl Drop for DropCheckingKey {
    fn drop(&mut self) {
        if let Some(loader) = self.loader.upgrade() {
            loader.source.key_drops.fetch_add(1, Ordering::Relaxed);
            if loader.state.try_lock().is_err() {
                loader
                    .source
                    .locked_key_drops
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

impl DropCheckingBackend {
    fn key(&self, value: u8) -> DropCheckingKey {
        DropCheckingKey {
            value,
            loader: self.loader.clone(),
        }
    }
}

#[derive(Debug)]
struct DropProbe(std::sync::Weak<Loader<DropCheckingBackend>>);

impl Drop for DropProbe {
    fn drop(&mut self) {
        if let Some(loader) = self.0.upgrade() {
            loader.source.drops.fetch_add(1, Ordering::Relaxed);
            if loader.state.try_lock().is_err() {
                loader.source.locked_drops.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

impl Source for DropCheckingBackend {
    type Context = ();
    type Key = DropCheckingKey;
    type Value = DropProbe;
    type Error = DropProbe;

    async fn fetch(
        &self,
        (): &(),
        keys: &[DropCheckingKey],
    ) -> SourceRows<DropCheckingKey, DropProbe, DropProbe> {
        poll_fn(|_| {
            if self.ready.load(Ordering::Relaxed) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        if self.fail {
            Err(DropProbe(self.loader.clone()))
        } else {
            Ok(keys
                .iter()
                .map(|key| (key.clone(), Ok(DropProbe(self.loader.clone()))))
                .collect())
        }
    }
}

fn drop_checking_loader(fail: bool) -> Arc<Loader<DropCheckingBackend>> {
    Arc::new_cyclic(|loader| {
        Loader::new(DropCheckingBackend {
            loader: loader.clone(),
            ready: AtomicBool::new(false),
            fail,
            drops: AtomicUsize::new(0),
            locked_drops: AtomicUsize::new(0),
            key_clones: AtomicUsize::new(0),
            key_drops: AtomicUsize::new(0),
            locked_key_drops: AtomicUsize::new(0),
        })
    })
}

fn assert_unlocked_drops(loader: &Loader<DropCheckingBackend>, expected: usize) {
    assert_eq!(loader.source.drops.load(Ordering::Relaxed), expected);
    assert_eq!(loader.source.locked_drops.load(Ordering::Relaxed), 0);
    assert_eq!(loader.source.locked_key_drops.load(Ordering::Relaxed), 0);
}

#[test]
fn cache_hits_do_not_clone_keys_with_or_without_a_driver() {
    for fail in [false, true] {
        for active_driver in [false, true] {
            let loader = drop_checking_loader(fail);
            loader.source.ready.store(true, Ordering::Relaxed);
            drop(
                drive(loader.load(loader.source.key(1)), &*loader, &())
                    .now_or_never()
                    .unwrap(),
            );
            let mut owner = pin!(drive(std::future::pending::<()>(), &*loader, &()));
            if active_driver {
                let mut cx = Context::from_waker(Waker::noop());
                assert!(owner.as_mut().poll(&mut cx).is_pending());
            }

            let clones = loader.source.key_clones.load(Ordering::Relaxed);
            let drops = loader.source.key_drops.load(Ordering::Relaxed);
            let result = loader.load(loader.source.key(1)).now_or_never().unwrap();
            assert_eq!(result.is_err(), fail);
            drop(result);
            assert_eq!(loader.source.key_clones.load(Ordering::Relaxed), clones);
            assert_eq!(loader.source.key_drops.load(Ordering::Relaxed), drops + 1);
            assert_unlocked_drops(&loader, 0);
        }
    }
}

#[test]
fn coalesced_loads_do_not_clone_keys() {
    let loader = drop_checking_loader(false);
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = pin!(drive(std::future::pending::<()>(), &*loader, &()));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut first = pin!(loader.load(loader.source.key(1)));
    assert!(first.as_mut().poll(&mut cx).is_pending());

    let clones = loader.source.key_clones.load(Ordering::Relaxed);
    let mut second = pin!(loader.load(loader.source.key(1)));
    assert!(second.as_mut().poll(&mut cx).is_pending());
    assert_eq!(loader.source.key_clones.load(Ordering::Relaxed), clones);
    assert_unlocked_drops(&loader, 0);
}

#[test]
fn loads_without_a_driver_do_not_clone_keys() {
    let loader = drop_checking_loader(false);
    std::assert_matches!(
        loader.load(loader.source.key(1)).now_or_never(),
        Some(Err(LoadError::Misuse(_)))
    );
    assert_eq!(loader.source.key_clones.load(Ordering::Relaxed), 0);
    assert_unlocked_drops(&loader, 0);

    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(std::future::pending::<()>(), &*loader, &()));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut abandoned = Box::pin(loader.load(loader.source.key(1)));
    assert!(abandoned.as_mut().poll(&mut cx).is_pending());
    drop(owner);
    drop(abandoned);

    let clones = loader.source.key_clones.load(Ordering::Relaxed);
    for key in [1, 2] {
        std::assert_matches!(
            loader.load(loader.source.key(key)).now_or_never(),
            Some(Err(LoadError::Cancelled))
        );
    }
    assert_eq!(loader.source.key_clones.load(Ordering::Relaxed), clones);
    assert_unlocked_drops(&loader, 0);
}

#[test]
fn indexed_reloads_and_cancelled_batches_do_not_drop_keys_under_lock() {
    let loader = drop_checking_loader(false);
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(std::future::pending::<()>(), &*loader, &()));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    let mut old = Box::pin(loader.load(loader.source.key(1)));
    assert!(old.as_mut().poll(&mut cx).is_pending());
    assert!(loader.invalidate(&loader.source.key(1)));

    // Only the cache needs a new key; the indexed pending queue already has it.
    let clones = loader.source.key_clones.load(Ordering::Relaxed);
    let mut reload = Box::pin(loader.load(loader.source.key(1)));
    assert!(reload.as_mut().poll(&mut cx).is_pending());
    assert_eq!(loader.source.key_clones.load(Ordering::Relaxed), clones + 1);
    assert_unlocked_drops(&loader, 0);

    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert!(loader.invalidate(&loader.source.key(1)));
    let mut latest = Box::pin(loader.load(loader.source.key(1)));
    assert!(latest.as_mut().poll(&mut cx).is_pending());

    // Cancellation indexes the new pending key, then finds the in-flight key
    // already present. It must not clone and discard that duplicate under lock.
    let clones = loader.source.key_clones.load(Ordering::Relaxed);
    drop(owner);
    assert_eq!(loader.source.key_clones.load(Ordering::Relaxed), clones + 1);
    drop(old);
    drop(reload);
    drop(latest);
    assert_unlocked_drops(&loader, 0);
}

#[test]
fn invalidated_outcomes_drop_after_unlocking() {
    for fail in [false, true] {
        let loader = drop_checking_loader(fail);
        loader.source.ready.store(true, Ordering::Relaxed);
        drop(
            drive(loader.load(loader.source.key(1)), &*loader, &())
                .now_or_never()
                .unwrap(),
        );
        assert_unlocked_drops(&loader, 0);

        assert!(loader.invalidate(&loader.source.key(1)));
        assert_unlocked_drops(&loader, 1);
    }
}

#[test]
fn invalidated_queued_keys_drop_after_unlocking() {
    for indexed in [false, true] {
        let loader = drop_checking_loader(false);
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = pin!(drive(std::future::pending::<()>(), &*loader, &()));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        if indexed {
            let mut other = Box::pin(loader.load(loader.source.key(2)));
            assert!(other.as_mut().poll(&mut cx).is_pending());
            let mut survivor = Box::pin(loader.load(loader.source.key(1)));
            assert!(survivor.as_mut().poll(&mut cx).is_pending());
            assert!(loader.invalidate(&loader.source.key(2)));
            let clones = loader.source.key_clones.load(Ordering::Relaxed);
            // Removing the first slot compacts the surviving key into it.
            drop(other);
            assert_eq!(loader.source.key_clones.load(Ordering::Relaxed), clones);
            assert_unlocked_drops(&loader, 0);
        } else {
            let mut consumer = Box::pin(loader.load(loader.source.key(1)));
            assert!(consumer.as_mut().poll(&mut cx).is_pending());
        }

        let drops = loader.source.key_drops.load(Ordering::Relaxed);
        assert!(loader.invalidate(&loader.source.key(1)));
        assert!(loader.source.key_drops.load(Ordering::Relaxed) > drops);
        assert_unlocked_drops(&loader, 0);
        assert!(!loader.has_pending());
    }
}

#[test]
fn retired_outcomes_drop_after_unlocking_on_request_cancellation_or_completion() {
    for fail in [false, true] {
        for cancel_request in [false, true] {
            let loader = drop_checking_loader(fail);
            let mut cx = Context::from_waker(Waker::noop());
            let mut owner = Box::pin(drive(std::future::pending::<()>(), &*loader, &()));
            assert!(owner.as_mut().poll(&mut cx).is_pending());
            let mut consumer = Box::pin(loader.load(loader.source.key(1)));
            assert!(consumer.as_mut().poll(&mut cx).is_pending());
            assert!(loader.invalidate(&loader.source.key(1)));

            loader.source.ready.store(true, Ordering::Relaxed);
            assert!(owner.as_mut().poll(&mut cx).is_pending());
            assert_unlocked_drops(&loader, 0);

            // A second retired generation of the same key is still pending.
            // Only its unpublished result should be discarded on teardown.
            let mut pending = Box::pin(loader.load(loader.source.key(1)));
            assert!(pending.as_mut().poll(&mut cx).is_pending());
            assert!(loader.invalidate(&loader.source.key(1)));
            drop(owner);
            assert!(!loader.has_pending());
            std::assert_matches!(pending.now_or_never(), Some(Err(LoadError::Cancelled)));
            assert_unlocked_drops(&loader, 0);
            if cancel_request {
                drop(consumer);
            } else {
                // Publication before teardown keeps the original outcome readable.
                let result = consumer.now_or_never().unwrap();
                assert_eq!(result.is_err(), fail);
            }
            assert_unlocked_drops(&loader, 1);
            assert!(loader.state.lock().unwrap().retired.is_empty());
        }
    }
}

#[test]
fn unclaimed_batch_outcomes_drop_after_unlocking() {
    for fail in [false, true] {
        let loader = drop_checking_loader(fail);
        let mut cx = Context::from_waker(Waker::noop());
        let mut owner = pin!(drive(std::future::pending::<()>(), &*loader, &()));
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        let mut consumer = Box::pin(loader.load(loader.source.key(1)));
        assert!(consumer.as_mut().poll(&mut cx).is_pending());
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert!(loader.invalidate(&loader.source.key(1)));
        drop(consumer);

        loader.source.ready.store(true, Ordering::Relaxed);
        assert!(owner.as_mut().poll(&mut cx).is_pending());
        assert_unlocked_drops(&loader, 1);
    }
}

struct DropCheckingWake {
    _probe: DropProbe,
    progress: std::sync::Weak<Progress>,
}

impl Drop for DropCheckingWake {
    fn drop(&mut self) {
        if let Some(progress) = self.progress.upgrade() {
            assert!(progress.waker.try_lock().is_some());
        }
    }
}

impl Wake for DropCheckingWake {
    fn wake(self: Arc<Self>) {
        // Unlike Waker::noop(), this waker checks lock ownership on destruction.
        drop(self);
    }
}

#[test]
fn serving_teardown_cannot_observe_a_previous_poll_waker() {
    struct Observer(AtomicBool);
    impl Serve<()> for Observer {
        async fn serve(&self, (): &(), progress: &Progress) {
            let _guard = std::mem::DropGuard::new(progress, |progress| {
                self.0
                    .store(progress.with_waker(|_| ()).is_none(), Ordering::Relaxed);
            });
            poll_fn(|cx| {
                assert_eq!(
                    progress.with_waker(|waker| waker.will_wake(cx.waker())),
                    Some(true)
                );
                Poll::<()>::Pending
            })
            .await;
        }
    }

    enum Exit {
        Cancel,
        Complete,
        Panic,
    }
    for outcome in [Exit::Cancel, Exit::Complete, Exit::Panic] {
        let observer = Observer(AtomicBool::new(false));
        let mut first = true;
        let operation = poll_fn(|_| {
            if std::mem::take(&mut first) {
                return Poll::Pending;
            }
            match outcome {
                Exit::Cancel => Poll::Pending,
                Exit::Complete => Poll::Ready(()),
                Exit::Panic => panic!("operation failed"),
            }
        });
        let mut driver = Box::pin(drive(operation, &observer, &()));
        let first_waker = Waker::from(Arc::new(WakeCount::default()));
        let mut cx = Context::from_waker(&first_waker);
        assert!(driver.as_mut().poll(&mut cx).is_pending());
        let waker = Waker::from(Arc::new(WakeCount::default()));
        let result = catch_unwind(AssertUnwindSafe(|| {
            driver.as_mut().poll(&mut Context::from_waker(&waker))
        }));
        match outcome {
            Exit::Cancel => assert!(result.unwrap().is_pending()),
            Exit::Complete => assert!(result.unwrap().is_ready()),
            Exit::Panic => assert!(result.is_err()),
        }
        drop(driver);
        assert!(observer.0.load(Ordering::Relaxed));
    }
}

#[test]
fn driver_wakers_drop_after_unlocking_on_replacement_and_teardown() {
    let loader = drop_checking_loader(false);
    let progress = Arc::new(Progress::default());
    let make_waker = || {
        Waker::from(Arc::new(DropCheckingWake {
            _probe: DropProbe(Arc::downgrade(&loader)),
            progress: Arc::downgrade(&progress),
        }))
    };
    let waker = make_waker();
    drop(progress.enter_poll(&waker));
    drop(waker);
    assert_unlocked_drops(&loader, 0);
    assert!(progress.with_waker(|_| ()).is_none());
    drop(progress.enter_poll(Waker::noop()));
    assert_unlocked_drops(&loader, 1);

    let waker = make_waker();
    let poll = progress.enter_poll(&waker);
    assert!(loader.bind(&progress, &waker, true));
    drop(poll);
    drop(waker);

    let poll = progress.enter_poll(Waker::noop());
    assert_unlocked_drops(&loader, 1);
    assert!(loader.bind(&progress, Waker::noop(), false));
    drop(poll);
    assert_unlocked_drops(&loader, 2);

    let waker = make_waker();
    let poll = progress.enter_poll(&waker);
    assert!(loader.bind(&progress, &waker, false));
    drop(poll);
    drop(waker);
    let id = progress.id;
    drop(progress);
    loader.unbind(id);
    assert_unlocked_drops(&loader, 3);
}

#[test]
fn consumer_wakers_drop_after_unlocking_on_cancellation_and_repoll() {
    for retire in [false, true] {
        for cancel in [false, true] {
            let loader = drop_checking_loader(false);
            let mut owner = pin!(drive(std::future::pending::<()>(), &*loader, &()));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(owner.as_mut().poll(&mut cx).is_pending());
            let waker = Waker::from(Arc::new(DropCheckingWake {
                _probe: DropProbe(Arc::downgrade(&loader)),
                progress: std::sync::Weak::new(),
            }));
            let mut consumer = Box::pin(loader.load(loader.source.key(1)));
            assert!(
                consumer
                    .as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            drop(waker);
            if retire {
                assert!(loader.invalidate(&loader.source.key(1)));
            }
            if !cancel {
                assert!(consumer.as_mut().poll(&mut cx).is_pending());
                assert_unlocked_drops(&loader, 1);
            }
            drop(consumer);
            assert_unlocked_drops(&loader, 1);
        }
    }
}

#[test]
fn serving_wakers_drop_after_unlocking_on_replacement_notification_and_teardown() {
    let loader = drop_checking_loader(false);
    let progress = Arc::new(Progress::default());
    let _poll = progress.enter_poll(Waker::noop());
    let make_waker = || {
        Waker::from(Arc::new(DropCheckingWake {
            _probe: DropProbe(Arc::downgrade(&loader)),
            progress: Arc::downgrade(&progress),
        }))
    };
    let first = make_waker();
    assert!(loader.bind(&progress, &first, true));
    drop(first);
    let second = make_waker();
    assert!(loader.bind(&progress, &second, false));
    assert_unlocked_drops(&loader, 1);
    drop(second);

    let mut consumer = pin!(loader.load(loader.source.key(1)));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(consumer.as_mut().poll(&mut cx).is_pending());
    assert_unlocked_drops(&loader, 2);

    let third = make_waker();
    assert!(loader.bind(&progress, &third, false));
    drop(third);
    loader.unbind(progress.id);
    assert_unlocked_drops(&loader, 3);
}

fn assert_cancelled<E: std::fmt::Debug>(result: LoadResult<Loaded<usize>, E>) {
    let Err(error) = result else {
        panic!("load should be cancelled");
    };
    std::assert_matches!(error, LoadError::Cancelled);
}

fn assert_misuse(result: LoadResult<Loaded<usize>, !>) {
    let Err(error) = result else {
        panic!("load should report misuse");
    };
    std::assert_matches!(error, LoadError::Misuse(_));
}

#[test]
fn loaded_debug_formats_only_the_selected_row() {
    let loaded = Loaded {
        batch: Arc::from(["first", "second"]),
        row: 1,
    };
    assert_eq!(format!("{loaded:?}"), "Loaded(\"second\")");
}

#[test]
fn projections_borrow_non_clone_children_and_support_unsized_targets() {
    struct Address<'a> {
        city: &'a str,
    }
    struct Person<'a> {
        address: Address<'a>,
        scores: Vec<u8>,
    }

    let city_name = String::from("Copenhagen");
    let person = Loaded::from(Person {
        address: Address { city: &city_name },
        scores: vec![3, 5, 8],
    });
    let address: Projected<Person<'_>, Address<'_>> = person.project(|p| &p.address);
    let address_clone = address.clone();
    assert!(std::ptr::eq(&raw const *address, &raw const person.address));
    assert!(std::ptr::eq(&raw const *address, &raw const *address_clone));
    assert!(std::ptr::eq(
        &raw const **address.parent(),
        &raw const *person,
    ));

    let city: Projected<Person<'_>, str> = person.project(|p| p.address.city);
    let scores: Projected<Person<'_>, [u8]> = person.project(|p| p.scores.as_slice());
    let scores_clone = scores.clone();
    assert_eq!(format!("{city:?}"), "Projected(\"Copenhagen\")");
    assert_eq!(format!("{scores:?}"), "Projected([3, 5, 8])");

    drop(person);
    drop(address);
    drop(scores);
    assert_eq!(address_clone.city, city_name);
    assert_eq!(&*city, city_name);
    assert_eq!(&*scores_clone, &[3, 5, 8]);
    let sibling = address_clone.parent().project(|p| p.scores.as_slice());
    drop(address_clone);
    assert_eq!(&*sibling, &[3, 5, 8]);
}

#[test]
fn optional_projection_absence_does_not_retain_the_batch() {
    let loaded = Loaded::from(None::<u8>);
    assert!(loaded.project_opt(Option::as_ref).is_none());
    assert_eq!(Arc::strong_count(&loaded.batch), 1);
}

#[test]
fn optional_projections_retain_non_clone_rows_and_support_borrowed_unsized_targets() {
    fn assert_send_sync(_: &(impl Send + Sync)) {}

    struct Address<'a> {
        city: &'a str,
    }
    struct Person<'a> {
        address: Option<Address<'a>>,
        scores: Option<Vec<u8>>,
    }

    let city_name = String::from("Copenhagen");
    let person = Loaded {
        batch: Arc::from([
            Person {
                address: None,
                scores: None,
            },
            Person {
                address: Some(Address { city: &city_name }),
                scores: Some(vec![3, 5, 8]),
            },
        ]),
        row: 1,
    };
    let weak = Arc::downgrade(&person.batch);
    let address: Projected<Person<'_>, Address<'_>> =
        person.project_opt(|p| p.address.as_ref()).unwrap();
    assert_send_sync(&address);
    assert!(std::ptr::eq(
        &raw const *address,
        person.address.as_ref().unwrap()
    ));
    assert!(std::ptr::eq(
        &raw const **address.parent(),
        &raw const *person
    ));
    let address_clone = address.clone();
    assert!(std::ptr::eq(&raw const *address, &raw const *address_clone));

    let city: Projected<Person<'_>, str> = person
        .project_opt(|p| p.address.as_ref().map(|address| address.city))
        .unwrap();
    let scores: Projected<Person<'_>, [u8]> = person.project_opt(|p| p.scores.as_deref()).unwrap();
    assert_eq!(format!("{city:?}"), "Projected(\"Copenhagen\")");
    assert_eq!(format!("{scores:?}"), "Projected([3, 5, 8])");

    drop(person);
    drop(address);
    assert_eq!(address_clone.city, city_name);
    assert_eq!(&*city, city_name);
    assert_eq!(&*scores, &[3, 5, 8]);
    drop(address_clone);
    drop(city);
    assert!(weak.upgrade().is_some());
    drop(scores);
    assert!(weak.upgrade().is_none());
}

#[test]
#[should_panic(expected = "optional projection became absent")]
fn optional_projection_panics_if_its_selector_becomes_absent() {
    struct Value {
        present: AtomicBool,
        value: usize,
    }
    let loaded = Loaded {
        batch: Arc::from([Value {
            present: AtomicBool::new(true),
            value: 42,
        }]),
        row: 0,
    };
    let projected = loaded
        .project_opt(|value| {
            value
                .present
                .load(Ordering::Relaxed)
                .then_some(&value.value)
        })
        .unwrap();
    loaded.present.store(false, Ordering::Relaxed);
    assert_eq!(*projected, 42);
}

#[test]
fn load_error_display_uses_rust_conventions_and_preserves_wrapped_messages() {
    for (error, expected) in [
        (
            LoadError::MissingRecord,
            "the requested record was not found",
        ),
        (LoadError::Cancelled, "the request was cancelled"),
        (
            LoadError::Misuse("custom misuse message"),
            "custom misuse message",
        ),
        (
            LoadError::Backend(Arc::new(std::io::Error::other("Backend unavailable."))),
            "Backend unavailable.",
        ),
    ] {
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn uncached_load_without_driver_reports_misuse_without_queuing_work() {
    let mut loader = loader(true);
    assert_misuse(loader.load(1).now_or_never().unwrap());
    assert!(!loader.has_pending());
    assert!(loader.state.lock().unwrap().entries.is_empty());

    let value = drive(loader.load(1), &loader, &7)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(*value, 7);
    assert_eq!(*loader.load(1).now_or_never().unwrap().unwrap(), 7);
    assert_cancelled(loader.load(2).now_or_never().unwrap());
    assert!(!loader.has_pending());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);

    loader.reset();
    assert_misuse(loader.load(2).now_or_never().unwrap());
    assert!(!loader.has_pending());
}

#[test]
fn loads_started_after_driver_cancellation_report_cancellation_for_new_and_requeued_keys() {
    let loader = loader(false);
    let mut task = Box::pin(drive(loader.load(1), &loader, &7));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(task.as_mut().poll(&mut cx).is_pending());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
    drop(task);
    assert!(loader.has_pending());

    // These futures start after cancellation and have no request binding.
    assert_cancelled(loader.load(1).now_or_never().unwrap());
    assert_cancelled(loader.load(2).now_or_never().unwrap());
    let state = loader.state.lock().unwrap();
    assert_eq!(state.pending.indexed.as_ref().unwrap().slots, [Some(1)]);
    assert!(!state.entries.contains_key(&2));
    drop(state);
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);

    loader.source.ready.store(true, Ordering::Relaxed);
    assert_eq!(
        *drive(loader.load(1), &loader, &8)
            .now_or_never()
            .unwrap()
            .unwrap(),
        8
    );
}

#[test]
fn published_outcomes_remain_readable_after_their_driver_ends() {
    for retire in [false, true] {
        for replace_driver in [false, true] {
            let loader = loader(false);
            let mut cx = Context::from_waker(Waker::noop());
            let mut owner = Box::pin(drive(loader.load(1), &loader, &5));
            assert!(owner.as_mut().poll(&mut cx).is_pending());
            let mut consumer = Box::pin(loader.load(1));
            assert!(consumer.as_mut().poll(&mut cx).is_pending());
            if retire {
                assert!(loader.invalidate(&1));
            }

            loader.source.ready.store(true, Ordering::Relaxed);
            let Poll::Ready(result) = owner.as_mut().poll(&mut cx) else {
                panic!("owning load did not complete");
            };
            assert_eq!(*result.unwrap(), 5);
            drop(owner);
            assert!(loader.state.lock().unwrap().driver.is_none());

            let mut replacement = pin!(drive(std::future::pending::<()>(), &loader, &8));
            if replace_driver {
                assert!(replacement.as_mut().poll(&mut cx).is_pending());
            }
            assert_eq!(*consumer.now_or_never().unwrap().unwrap(), 5);
            let state = loader.state.lock().unwrap();
            assert!(state.retired.is_empty());
            if !retire {
                assert_eq!(state.entries[&1].readers, 0);
            }
            assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
        }
    }
}

#[test]
fn pending_load_futures_cannot_join_a_replacement_driver() {
    for retire in [false, true] {
        for replacement_ready in [false, true] {
            for replacement_ends in [false, true] {
                let loader = loader(false);
                let mut cx = Context::from_waker(Waker::noop());
                let mut owner = Box::pin(drive(loader.load(1), &loader, &5));
                assert!(owner.as_mut().poll(&mut cx).is_pending());
                let mut load = Box::pin(loader.load(1));
                assert!(load.as_mut().poll(&mut cx).is_pending());
                if retire {
                    assert!(loader.invalidate(&1));
                }
                drop(owner);

                loader
                    .source
                    .ready
                    .store(replacement_ready, Ordering::Relaxed);
                let mut replacement = Box::pin(drive(std::future::pending::<()>(), &loader, &8));
                assert!(replacement.as_mut().poll(&mut cx).is_pending());
                assert_eq!(
                    loader.source.calls.load(Ordering::Relaxed),
                    if retire { 1 } else { 2 }
                );
                if replacement_ends {
                    drop(replacement);
                }

                assert_cancelled(load.now_or_never().unwrap());
                let state = loader.state.lock().unwrap();
                assert!(state.retired.is_empty());
                if !retire {
                    assert_eq!(state.entries[&1].readers, 0);
                }
                drop(state);
                if replacement_ready && !retire {
                    // A fresh load still reads the replacement's cached result.
                    assert_eq!(*loader.load(1).now_or_never().unwrap().unwrap(), 8);
                }
            }
        }
    }
}

#[test]
fn reset_clears_a_forgotten_idle_driver() {
    let mut loader = loader(true);
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(std::future::pending::<()>(), &loader, &5));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    std::mem::forget(owner);
    assert!(loader.state.lock().unwrap().driver.is_some());

    loader.reset();
    assert_misuse(loader.load(1).now_or_never().unwrap());
    assert_eq!(
        *drive(loader.load(1), &loader, &8)
            .now_or_never()
            .unwrap()
            .unwrap(),
        8
    );
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn reset_preserves_state_when_a_forgotten_batch_is_still_in_flight() {
    let mut loader = loader(false);
    let mut cx = Context::from_waker(Waker::noop());
    let mut owner = Box::pin(drive(loader.load(1), &loader, &5));
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    std::mem::forget(owner);

    assert!(catch_unwind(AssertUnwindSafe(|| loader.reset())).is_err());
    let state = loader.state.lock().unwrap();
    assert!(state.flushing_through.is_some());
    assert!(state.ever_bound);
    assert!(state.driver.is_some());
    assert_eq!(state.last_generation, 1);
    assert_eq!(state.entries[&1].readers, 1);
}

#[test]
fn overlapping_drivers_fail_the_epoch_and_wake_all_consumers() {
    for retire in [false, true] {
        let mut loader = loader(false);
        let owner_count = Arc::new(WakeCount::default());
        let owner_waker = Waker::from(Arc::clone(&owner_count));
        let mut owner_cx = Context::from_waker(&owner_waker);
        let foreign_count = Arc::new(WakeCount::default());
        let foreign_waker = Waker::from(Arc::clone(&foreign_count));
        let mut foreign_cx = Context::from_waker(&foreign_waker);

        let mut owner = Box::pin(drive(loader.load(1), &loader, &11));
        assert!(owner.as_mut().poll(&mut owner_cx).is_pending());
        let mut foreign = Box::pin(loader.load(1));
        assert!(foreign.as_mut().poll(&mut foreign_cx).is_pending());
        if retire {
            assert!(loader.invalidate(&1));
        }

        assert_misuse(drive(loader.load(2), &loader, &22).now_or_never().unwrap());
        assert!(owner_count.0.load(Ordering::Relaxed) > 0);
        assert!(foreign_count.0.load(Ordering::Relaxed) > 0);
        let Poll::Ready(result) = foreign.as_mut().poll(&mut foreign_cx) else {
            panic!("foreign consumer was not cancelled");
        };
        assert_misuse(result);
        drop(foreign);
        let Poll::Ready(result) = owner.as_mut().poll(&mut owner_cx) else {
            panic!("owning driver was not cancelled");
        };
        assert_misuse(result);
        drop(owner);
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
        assert_misuse(drive(loader.load(3), &loader, &33).now_or_never().unwrap());

        loader.reset();
        loader.source.ready.store(true, Ordering::Relaxed);
        let fresh = drive(loader.load(1), &loader, &44)
            .now_or_never()
            .unwrap()
            .unwrap();
        assert_eq!(*fresh, 44);
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn duplicate_loader_bindings_fail_before_fetch_and_reset_clears_misuse() {
    for ready in [true, false] {
        let mut loader = loader(ready);
        let result = drive(loader.load(1), &(&loader, &loader), &7)
            .now_or_never()
            .unwrap();
        std::assert_matches!(
            result,
            Err(LoadError::Misuse(
                "a loader was served more than once by the same driver"
            ))
        );
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 0);
        assert_misuse(drive(loader.load(1), &loader, &8).now_or_never().unwrap());
        loader.reset();
        loader.source.ready.store(true, Ordering::Relaxed);
        assert_eq!(
            *drive(loader.load(1), &loader, &8)
                .now_or_never()
                .unwrap()
                .unwrap(),
            8
        );
    }
}

#[test]
fn duplicate_mapped_loaders_fail_in_nested_sets_before_requeued_work() {
    type MappedBackend<'a> = MapContext<&'a Loader<Backend>, (usize, usize), usize>;
    loaders! {
        struct Mapped<'a> {
            first: MappedBackend<'a>,
            nested: ((), MappedBackend<'a>),
        }
    }
    for reverse in [false, true] {
        let loader = loader(false);
        assert!(drive(loader.load(1), &loader, &7).now_or_never().is_none());
        assert!(loader.has_pending());
        loader.source.ready.store(true, Ordering::Relaxed);
        let mut first = MapContext::new(&loader, |cx: &(usize, usize)| &cx.0);
        let mut second = MapContext::new(&loader, |cx: &(usize, usize)| &cx.1);
        if reverse {
            std::mem::swap(&mut first, &mut second);
        }
        let set = Mapped {
            first,
            nested: ((), second),
        };
        let (a, b) = drive(
            join(set.first.load(1), set.nested.1.load(1)),
            &set,
            &(11, 22),
        )
        .now_or_never()
        .unwrap();
        assert_misuse(a);
        assert_misuse(b);
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
    }
}

#[test]
fn unordered_serving_resumes_requeued_work_after_cancellation() {
    let loaders = [loader(false)];
    assert!(
        drive(loaders[0].load(1), &loaders[0], &7)
            .now_or_never()
            .is_none()
    );
    loaders[0].source.ready.store(true, Ordering::Relaxed);
    let set = UnorderedLoaders(&loaders);
    let result = drive(loaders[0].load(1), &set, &8)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(*result, 8);
}

struct StopsServing {
    immediately: bool,
}

impl Serve<usize> for StopsServing {
    async fn serve(&self, _: &usize, _: &Progress) {
        let mut ready = self.immediately;
        poll_fn(|_| {
            if std::mem::replace(&mut ready, true) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

#[test]
#[should_panic(expected = "sources serve until the operation ends")]
fn pair_reports_immediate_completion_before_polling_operation() {
    let set = (StopsServing { immediately: true }, ());
    let _ = drive(async { 42 }, &set, &7).now_or_never();
}

#[test]
fn nested_named_set_reports_late_completion_and_cancels_pending_sibling() {
    loaders! {
        struct Set {
            active: Loader<Backend>,
            nested: ((), StopsServing),
        }
    }
    let set = Set {
        active: loader(false),
        nested: ((), StopsServing { immediately: false }),
    };
    let panic = catch_unwind(AssertUnwindSafe(|| {
        let _ = drive(set.active.load(1), &set, &7).now_or_never();
    }))
    .unwrap_err();
    assert!(
        panic
            .downcast_ref::<&str>()
            .is_some_and(|s| s.contains("sources serve until the operation ends"))
    );
    assert_eq!(set.active.source.calls.load(Ordering::Relaxed), 1);
    assert_cancelled(set.active.load(1).now_or_never().unwrap());
    set.active.source.ready.store(true, Ordering::Relaxed);
    assert_eq!(
        *drive(set.active.load(1), &set.active, &8)
            .now_or_never()
            .unwrap()
            .unwrap(),
        8
    );
}

#[test]
fn overlapping_driver_cannot_take_over_after_the_owner_is_dropped() {
    let loader = loader(false);
    let mut owner = Box::pin(drive(
        async {
            assert_misuse(loader.load(1).await);
            std::future::pending::<()>().await;
        },
        &loader,
        &11,
    ));
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    assert!(owner.as_mut().poll(&mut cx).is_pending());

    let mut contender = pin!(drive(
        async {
            assert_misuse(loader.load(2).await);
            std::future::pending::<()>().await;
        },
        &loader,
        &22,
    ));
    assert!(contender.as_mut().poll(&mut cx).is_pending());
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert!(loader.state.lock().unwrap().flushing_through.is_none());
    drop(owner);
    loader.source.ready.store(true, Ordering::Relaxed);
    assert!(contender.as_mut().poll(&mut cx).is_pending());
    assert_misuse(loader.load(1).now_or_never().unwrap());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn serving_without_a_driver_reports_misuse_without_panicking_or_completing() {
    let mut loader = loader(true);
    assert!(
        loader
            .serve(&7, &Progress::default())
            .now_or_never()
            .is_none()
    );
    assert_misuse(loader.load(1).now_or_never().unwrap());
    assert_misuse(drive(loader.load(1), &loader, &7).now_or_never().unwrap());
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 0);
    loader.reset();
    assert!(
        drive(loader.load(1), &loader, &7)
            .now_or_never()
            .unwrap()
            .is_ok()
    );
}

#[test]
fn poisoned_mutex_recovers_through_loading_invalidation_cancellation_and_reset() {
    let mut loader = loader(false);
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            let _guard = loader.state.lock().unwrap();
            panic!("poison the cache mutex");
        }))
        .is_err()
    );
    assert!(loader.state.is_poisoned());
    assert!(!loader.has_pending());

    let mut consumer = Box::pin(loader.load(1));
    let mut owner = Box::pin(drive(consumer.as_mut(), &loader, &7));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(owner.as_mut().poll(&mut cx).is_pending());
    assert!(loader.invalidate(&1));
    drop(owner);
    assert!(!loader.has_pending());
    assert_cancelled(consumer.now_or_never().unwrap());
    assert!(!loader.has_pending());

    loader.source.ready.store(true, Ordering::Relaxed);
    assert_eq!(
        *drive(loader.load(1), &loader, &7)
            .now_or_never()
            .unwrap()
            .unwrap(),
        7
    );
    assert!(loader.invalidate(&1));
    loader.reset();
    assert!(!loader.has_pending());
    assert_eq!(
        *drive(loader.load(1), &loader, &8)
            .now_or_never()
            .unwrap()
            .unwrap(),
        8
    );
}

#[derive(Debug)]
struct BackendFailure;

impl std::fmt::Display for BackendFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("backend unavailable")
    }
}

impl std::error::Error for BackendFailure {}

#[derive(Debug)]
struct TrackedValue {
    id: usize,
    dropped: Arc<AtomicUsize>,
}

impl Drop for TrackedValue {
    fn drop(&mut self) {
        self.dropped.fetch_or(1 << self.id, Ordering::Relaxed);
    }
}

struct OverReturning {
    dropped: Arc<AtomicUsize>,
}

impl Source for OverReturning {
    type Context = ();
    type Key = u8;
    type Value = TrackedValue;
    type Error = BackendFailure;

    fn fetch(
        &self,
        (): &(),
        _: &[u8],
    ) -> impl Future<Output = SourceRows<u8, TrackedValue, BackendFailure>> + Send {
        let value = |id| {
            Ok(TrackedValue {
                id,
                dropped: Arc::clone(&self.dropped),
            })
        };
        std::future::ready(Ok(vec![
            (99, value(0)),
            (1, value(1)),
            (2, value(2)),
            (3, Err(BackendFailure)),
            (1, value(3)),
            (2, Err(BackendFailure)),
            (3, value(4)),
        ]))
    }
}

#[test]
fn unrequested_and_superseded_values_drop_before_loaded_handles() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let loader = Loader::new(OverReturning {
        dropped: Arc::clone(&dropped),
    });
    let mut results = drive(rows([1, 2, 3, 4].map(|key| loader.load(key))), &loader, &())
        .now_or_never()
        .unwrap()
        .into_iter();
    let first = results.next().unwrap().unwrap();
    assert_eq!(first.id, 3);
    std::assert_matches!(results.next().unwrap(), Err(LoadError::Backend(_)));
    let third = results.next().unwrap().unwrap();
    assert_eq!(third.id, 4);
    std::assert_matches!(results.next().unwrap(), Err(LoadError::MissingRecord));
    std::assert_matches!(
        loader.load(99).now_or_never().unwrap(),
        Err(LoadError::Cancelled)
    );
    assert_eq!(dropped.load(Ordering::Relaxed), 0b00111);

    drop(loader);
    drop(first);
    // The remaining handle keeps both requested values in their shared batch.
    assert_eq!(dropped.load(Ordering::Relaxed), 0b00111);
    drop(third);
    assert_eq!(dropped.load(Ordering::Relaxed), 0b11111);
}

#[test]
fn projections_retain_the_selected_row_and_batch_after_loader_teardown() {
    fn assert_send_sync(_: &(impl Send + Sync)) {}

    let dropped = Arc::new(AtomicUsize::new(0));
    let mut loader = Loader::new(OverReturning {
        dropped: Arc::clone(&dropped),
    });
    let (first, third) = drive(
        async { futures_util::join!(loader.load(1), loader.load(3)) },
        &loader,
        &(),
    )
    .now_or_never()
    .unwrap();
    let first = first.unwrap();
    let third = third.unwrap();
    let id = third.project(|value| &value.id);
    let optional_id = third.project_opt(|value| Some(&value.id)).unwrap();
    assert_send_sync(&id);
    assert_send_sync(&optional_id);
    assert!(std::ptr::eq(&raw const *id, &raw const third.id));
    assert!(std::ptr::eq(&raw const *optional_id, &raw const third.id));
    let clone = id.clone();
    let optional_clone = optional_id.clone();

    drop(first);
    drop(third);
    assert!(loader.invalidate(&3));
    assert_eq!(*id, 4);
    assert_eq!(*optional_id, 4);
    loader.reset();
    assert_eq!(*id, 4);
    assert_eq!(*optional_id, 4);
    drop(loader);
    assert_eq!(*clone, 4);
    assert_eq!(*optional_clone, 4);
    assert_eq!(dropped.load(Ordering::Relaxed), 0b00111);
    drop(id);
    assert_eq!(dropped.load(Ordering::Relaxed), 0b00111);
    drop(clone);
    drop(optional_id);
    assert_eq!(dropped.load(Ordering::Relaxed), 0b00111);
    drop(optional_clone);
    assert_eq!(dropped.load(Ordering::Relaxed), 0b11111);
}

#[test]
fn unit_context_source_ignores_the_driver_request() {
    loaders! {
        struct Mixed {
            independent: MappedLoader<Failing, usize>,
            contextual: Loader<Backend>,
        }
    }
    let loaders = Mixed {
        independent: Loader::without_context(Failing {
            batch: false,
            calls: AtomicUsize::new(0),
        }),
        contextual: loader(true),
    };
    let (independent, contextual) = drive(
        join(loaders.independent.load(2), loaders.contextual.load(1)),
        &loaders,
        &7,
    )
    .now_or_never()
    .unwrap();
    assert_eq!(*independent.unwrap(), 42);
    assert_eq!(*contextual.unwrap(), 7);
}

struct Failing {
    batch: bool,
    calls: AtomicUsize,
}

impl Source for Failing {
    type Context = ();
    type Key = u8;
    type Value = u8;
    type Error = BackendFailure;

    fn fetch(
        &self,
        (): &(),
        _: &[u8],
    ) -> impl Future<Output = SourceRows<u8, u8, Self::Error>> + Send {
        self.calls.fetch_add(1, Ordering::Relaxed);
        std::future::ready(if self.batch {
            Err(BackendFailure)
        } else {
            // Key 3 is intentionally absent; key 2 remains independently usable.
            Ok(vec![(2, Ok(42)), (1, Err(BackendFailure))])
        })
    }
}

fn backend_failure<V, E>(result: LoadResult<V, E>) -> Arc<E> {
    match result {
        Err(LoadError::Backend(error)) => error,
        _ => panic!("expected backend failure"),
    }
}

#[test]
fn omitted_keys_produce_missing_records_cached_until_invalidated() {
    let loader = Loader::new(Failing {
        batch: false,
        calls: AtomicUsize::new(0),
    });
    std::assert_matches!(
        drive(loader.load(3), &loader, &()).now_or_never().unwrap(),
        Err(LoadError::MissingRecord)
    );
    std::assert_matches!(
        loader.load(3).now_or_never().unwrap(),
        Err(LoadError::MissingRecord)
    );
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);

    assert!(loader.invalidate(&3));
    std::assert_matches!(
        drive(loader.load(3), &loader, &()).now_or_never().unwrap(),
        Err(LoadError::MissingRecord)
    );
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 2);
}

#[test]
fn non_clone_errors_are_shared_for_cached_per_key_and_batch_failures() {
    for batch in [false, true] {
        let mut loader = Loader::new(Failing {
            batch,
            calls: AtomicUsize::new(0),
        });
        let mut results = drive(rows([1, 2, 3, 1].map(|key| loader.load(key))), &loader, &())
            .now_or_never()
            .unwrap()
            .into_iter();
        let first = backend_failure(results.next().unwrap());
        if batch {
            for result in results.by_ref().take(2) {
                assert!(Arc::ptr_eq(&first, &backend_failure(result)));
            }
        } else {
            assert_eq!(*results.next().unwrap().unwrap(), 42);
            std::assert_matches!(results.next().unwrap(), Err(LoadError::MissingRecord));
        }
        assert!(Arc::ptr_eq(
            &first,
            &backend_failure(results.next().unwrap())
        ));
        let cached = backend_failure(loader.load(1).now_or_never().unwrap());
        assert!(Arc::ptr_eq(&first, &cached));
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);

        let error = LoadError::Backend(Arc::clone(&first));
        assert_eq!(error.to_string(), "backend unavailable");
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .downcast_ref::<BackendFailure>()
                .is_some()
        );
        assert!(Arc::ptr_eq(
            &first,
            &backend_failure::<(), _>(Err(error.clone()))
        ));
        loader.reset();
        let fresh = backend_failure(drive(loader.load(1), &loader, &()).now_or_never().unwrap());
        assert!(!Arc::ptr_eq(&first, &fresh));
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 2);
    }
}

struct OpaqueFailure<'a>(&'a AtomicUsize);
struct BorrowedFailure<'a>(&'a AtomicUsize);

impl<'a> Source for BorrowedFailure<'a> {
    type Context = ();
    type Key = u8;
    type Value = ();
    type Error = OpaqueFailure<'a>;

    fn fetch(
        &self,
        (): &(),
        _: &[u8],
    ) -> impl Future<Output = SourceRows<u8, (), Self::Error>> + Send {
        std::future::ready(Err(OpaqueFailure(self.0)))
    }
}

#[test]
fn backend_errors_can_borrow_and_need_no_clone_display_or_error_trait() {
    let identity = AtomicUsize::new(0);
    let loader = Loader::new(BorrowedFailure(&identity));
    let error = backend_failure(drive(loader.load(1), &loader, &()).now_or_never().unwrap());
    let cached = backend_failure(loader.load(1).now_or_never().unwrap());
    assert!(std::ptr::eq(
        std::ptr::from_ref(error.0),
        std::ptr::from_ref(&identity)
    ));
    assert!(Arc::ptr_eq(&error, &cached));
    let clone = LoadError::Backend(error).clone();
    assert!(Arc::ptr_eq(&cached, &backend_failure::<(), _>(Err(clone))));
}

#[test]
fn cancelled_batch_does_not_requeue_invalidated_keys() {
    struct PendOnce {
        batches: Mutex<Vec<Vec<u8>>>,
    }
    impl Source for PendOnce {
        type Context = ();
        type Key = u8;
        type Value = u8;
        type Error = !;
        async fn fetch(&self, (): &(), keys: &[u8]) -> SourceRows<u8, u8, !> {
            let first = {
                let mut batches = self.batches.lock().unwrap();
                batches.push(keys.to_vec());
                batches.len() == 1
            };
            if first {
                std::future::pending::<()>().await;
            }
            Ok(keys.iter().map(|&k| (k, Ok(k))).collect())
        }
    }

    let loader = Loader::new(PendOnce {
        batches: Mutex::new(Vec::new()),
    });
    let mut cx = Context::from_waker(Waker::noop());
    {
        // Drop the load future after queuing key 1 so `readers` drops to 0 while
        // the first batch is in flight, then invalidate key 1 before cancelling.
        let mut driver = pin!(drive(
            async {
                let mut inner_cx = Context::from_waker(Waker::noop());
                let mut first = Box::pin(loader.load(1));
                assert!(first.as_mut().poll(&mut inner_cx).is_pending());
                drop(first);
                std::future::pending::<()>().await;
            },
            &loader,
            &(),
        ));
        assert!(driver.as_mut().poll(&mut cx).is_pending());
        assert!(loader.invalidate(&1));
    }
    assert!(!loader.has_pending());

    let second = drive(loader.load(2), &loader, &())
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(*second, 2);
    assert_eq!(
        *loader.source.batches.lock().unwrap(),
        vec![vec![1], vec![2]]
    );
}
