use super::*;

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
