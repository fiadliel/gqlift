use super::*;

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
