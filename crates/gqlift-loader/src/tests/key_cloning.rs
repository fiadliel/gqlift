use super::*;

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
