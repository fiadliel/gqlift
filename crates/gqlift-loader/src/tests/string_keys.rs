use super::*;

fn assert_send(_: &impl Send) {}

#[test]
fn load_many_futures_are_send_for_owned_and_borrowed_keys() {
    let loader = string_loader(true);
    let keys = vec![String::from("a"), String::from("b")];
    assert_send(&loader.load_many_ref(keys.as_slice()));
    assert_send(&loader.load_many_ref(["a", "b"]));
    assert_send(&loader.load_many(keys));
}

#[test]
fn load_many_preserves_order_duplicates_and_cached_rows() {
    let loader = string_loader(true);
    let keys = ["b", "a", "b"].map(String::from);
    let rows = drive(loader.load_many(keys), &loader, &7)
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert!(std::ptr::eq(&raw const *rows[0], &raw const *rows[2]));
    assert!(!std::ptr::eq(&raw const *rows[0], &raw const *rows[1]));
    let cached = loader
        .load_many_ref(["a", "b"])
        .now_or_never()
        .unwrap()
        .unwrap();
    assert_eq!(cached.len(), 2);
    assert!(std::ptr::eq(&raw const *cached[0], &raw const *rows[1]));
    assert!(std::ptr::eq(&raw const *cached[1], &raw const *rows[0]));
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn load_many_waits_for_all_keys_and_returns_first_error_in_input_order() {
    let loader = string_loader(true);
    let result = drive(
        loader.load_many_ref(["missing", "failed", "ok"]),
        &loader,
        &7,
    )
    .now_or_never()
    .unwrap();
    std::assert_matches!(result, Err(LoadError::MissingRecord));
    let cached = loader
        .load_many(["failed", "missing"].map(String::from))
        .now_or_never();
    std::assert_matches!(cached, Some(Err(LoadError::Backend(_))));
    assert_eq!(*loader.load_ref("ok").now_or_never().unwrap().unwrap(), 8);
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn load_many_empty_inputs_need_no_driver() {
    let loader = string_loader(true);
    assert!(
        loader
            .load_many([])
            .now_or_never()
            .unwrap()
            .unwrap()
            .is_empty()
    );
    assert!(
        loader
            .load_many_ref(std::iter::empty::<&str>())
            .now_or_never()
            .unwrap()
            .unwrap()
            .is_empty()
    );
    assert_eq!(loader.source.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn borrowed_string_keys_share_owned_demands_and_cached_outcomes() {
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
        async { futures_util::join!(loader.load_ref("ok"), loader.load_many_ref(&ids)) },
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
