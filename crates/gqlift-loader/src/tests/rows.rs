use super::*;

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
