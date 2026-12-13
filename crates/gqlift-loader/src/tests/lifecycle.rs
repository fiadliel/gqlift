use super::*;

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
