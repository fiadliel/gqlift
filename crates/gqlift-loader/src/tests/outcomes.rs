use super::*;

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
fn collect_batch_rows_handles_in_order_permuted_duplicate_and_extra_same_length_batches() {
    use crate::batch::collect_batch_rows;

    let tracked = |id, dropped: &Arc<AtomicUsize>| TrackedValue {
        id,
        dropped: Arc::clone(dropped),
    };

    // In-order fast path: all values retained in demand order.
    let dropped = Arc::new(AtomicUsize::new(0));
    let (values, results) = collect_batch_rows::<u8, _, BackendFailure>(
        &[1, 2],
        vec![(1, Ok(tracked(0, &dropped))), (2, Ok(tracked(1, &dropped)))],
    );
    assert_eq!(values.iter().map(|v| v.id).collect::<Vec<_>>(), [0, 1]);
    assert!(results.iter().all(Option::is_none));
    assert_eq!(dropped.load(Ordering::Relaxed), 0);

    // In-order fast path with a per-key backend error.
    let dropped = Arc::new(AtomicUsize::new(0));
    let (values, results) = collect_batch_rows::<u8, _, BackendFailure>(
        &[1, 2],
        vec![(1, Err(BackendFailure)), (2, Ok(tracked(1, &dropped)))],
    );
    assert_eq!(values.iter().map(|v| v.id).collect::<Vec<_>>(), [1]);
    std::assert_matches!(results[0], Some(Err(LoadError::Backend(_))));
    assert!(results[1].is_none());

    // Same length, permuted order: falls back and aligns values to requested key order.
    let dropped = Arc::new(AtomicUsize::new(0));
    let (values, results) = collect_batch_rows::<u8, _, BackendFailure>(
        &[1, 2],
        vec![(2, Ok(tracked(1, &dropped))), (1, Ok(tracked(0, &dropped)))],
    );
    assert_eq!(values.iter().map(|v| v.id).collect::<Vec<_>>(), [0, 1]);
    assert!(results.iter().all(Option::is_none));
    assert_eq!(dropped.load(Ordering::Relaxed), 0);

    // Same length, duplicate key: later row wins, superseded value drops, missing key is MissingRecord.
    let dropped = Arc::new(AtomicUsize::new(0));
    let (values, results) = collect_batch_rows::<u8, _, BackendFailure>(
        &[1, 2],
        vec![(1, Ok(tracked(0, &dropped))), (1, Ok(tracked(1, &dropped)))],
    );
    assert_eq!(values.iter().map(|v| v.id).collect::<Vec<_>>(), [1]);
    assert!(results[0].is_none());
    std::assert_matches!(results[1], Some(Err(LoadError::MissingRecord)));
    assert_eq!(dropped.load(Ordering::Relaxed), 0b01);

    // Same length, unrequested key swapped in: extra value drops, missing key is MissingRecord.
    let dropped = Arc::new(AtomicUsize::new(0));
    let (values, results) = collect_batch_rows::<u8, _, BackendFailure>(
        &[1, 2],
        vec![(1, Ok(tracked(0, &dropped))), (3, Ok(tracked(1, &dropped)))],
    );
    assert_eq!(values.iter().map(|v| v.id).collect::<Vec<_>>(), [0]);
    assert!(results[0].is_none());
    std::assert_matches!(results[1], Some(Err(LoadError::MissingRecord)));
    assert_eq!(dropped.load(Ordering::Relaxed), 0b10);
}
