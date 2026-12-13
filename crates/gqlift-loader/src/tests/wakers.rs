use super::*;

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
