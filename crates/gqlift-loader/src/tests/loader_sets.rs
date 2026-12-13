use super::*;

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
