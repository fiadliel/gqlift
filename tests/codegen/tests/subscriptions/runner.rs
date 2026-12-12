//! Owned event resources, backpressure, and cancellation retries.

use super::*;

#[test]
fn runner_owns_event_resources_and_yields_independent_encoded_responses() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1,"show":false});
        let inputs = events::decode(&variables).unwrap();
        let resources_dropped = Arc::new(AtomicUsize::new(0));
        let calls = AtomicUsize::new(0);
        let mut subscription = {
            let setup_loaders = Loader::new(Records);
            events::run(&api, &request, &inputs, &setup_loaders, || async {
                let index = calls.fetch_add(1, Ordering::SeqCst);
                let request = Request {
                    value: Mutex::new(format!("value {index}")),
                    _cleanup: Some(cleanup(Arc::clone(&resources_dropped))),
                    ..Request::default()
                };
                Ok((request, Loader::new(Records)))
            })
            .await
            .unwrap()
        };
        assert_eq!(request.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let first = subscription.next().await.unwrap().unwrap();
        assert_eq!(first.status, gqlift::operation::ExecutionStatus::Success);
        assert_eq!(resources_dropped.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 1);
        let second = subscription.next().await.unwrap().unwrap();
        assert_eq!(
            second.status,
            gqlift::operation::ExecutionStatus::FieldErrors
        );
        let third = subscription.next().await.unwrap().unwrap();
        let first: serde_json::Value = serde_json::from_slice(&first.body).unwrap();
        let third: serde_json::Value = serde_json::from_slice(&third.body).unwrap();
        assert_eq!(first["data"]["changed"]["fresh"], "value 0");
        assert_eq!(first["data"]["changed"]["again"], "value 0");
        assert_eq!(third["data"]["changed"]["fresh"], "value 2");
        assert_eq!(resources_dropped.load(Ordering::SeqCst), 3);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 2);
        assert!(subscription.next().await.unwrap().is_none());
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
        let polls = api.source_polls.load(Ordering::SeqCst);
        assert!(subscription.next().await.unwrap().is_none());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), polls);
    });
}

#[test]
fn terminal_source_failure_is_reported_once_without_executing_later_items() {
    use schema::operations::events;
    block_on(async {
        let api = Api {
            terminal: true,
            ..Api::default()
        };
        let request = Request::default();
        let variables = serde_json::json!({"id":1,"show":false});
        let inputs = events::decode(&variables).unwrap();
        let calls = AtomicUsize::new(0);
        let mut subscription =
            events::run(&api, &request, &inputs, &Loader::new(Records), || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok((Request::default(), Loader::new(Records)))
            })
            .await
            .unwrap();
        subscription.next().await.unwrap().unwrap();
        assert_eq!(
            subscription.next().await.unwrap().unwrap().status,
            gqlift::operation::ExecutionStatus::FieldErrors
        );
        let gqlift::subscription::Error::Stream { source } = subscription.next().await.unwrap_err()
        else {
            panic!("expected terminal source failure");
        };
        assert_eq!(source.code(), Some("source_failed"));
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
        assert!(subscription.next().await.unwrap().is_none());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 3);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    });
}

#[test]
fn failed_event_context_terminates_and_unregisters_the_source() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1});
        let inputs = events::decode(&variables).unwrap();
        let calls = AtomicUsize::new(0);
        let mut subscription =
            events::run(&api, &request, &inputs, &Loader::new(Records), || async {
                calls.fetch_add(1, Ordering::SeqCst);
                Err(ResolverError::new("Authorization expired", "unauthorized"))
            })
            .await
            .unwrap();
        let gqlift::subscription::Error::Context { source } =
            subscription.next().await.unwrap_err()
        else {
            panic!("expected context failure");
        };
        assert_eq!(source.code(), Some("unauthorized"));
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
        assert!(subscription.next().await.unwrap().is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(request.fetches.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn cancelling_next_retries_the_same_event_with_fresh_resources() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1});
        let inputs = events::decode(&variables).unwrap();
        let resources_dropped = Arc::new(AtomicUsize::new(0));
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let mut subscription = events::run(&api, &request, &inputs, &Loader::new(Records), || {
            let request = Request {
                gate: Mutex::new(gate.take()),
                _cleanup: Some(cleanup(Arc::clone(&resources_dropped))),
                ..Request::default()
            };
            std::future::ready(Ok((request, Loader::new(Records))))
        })
        .await
        .unwrap();
        let mut next = Box::pin(subscription.next());
        assert!(poll!(next.as_mut()).is_pending());
        drop(next);
        assert!(sender.send(()).is_err());
        assert_eq!(resources_dropped.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 0);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 0);
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        let response = subscription.next().await.unwrap().unwrap();
        let response: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(response["errors"][0]["extensions"]["code"], "child_failed");
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 1);
        assert_eq!(resources_dropped.load(Ordering::SeqCst), 2);
        let following = subscription.next().await.unwrap().unwrap();
        let following: serde_json::Value = serde_json::from_slice(&following.body).unwrap();
        assert_eq!(following["errors"][0]["extensions"]["code"], "event_failed");
        drop(subscription);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn runner_handles_borrowed_scalar_events_without_event_lifetime_leaks() {
    use schema::operations::ticks;
    block_on(async {
        let api = Api {
            borrowed: "source-owned text".into(),
            ..Api::default()
        };
        let request = Request::default();
        let mut subscription = ticks::run(&api, &request, &Loader::new(Records), || {
            std::future::ready(Ok((Request::default(), Loader::new(Records))))
        })
        .await
        .unwrap();
        let response = subscription.next().await.unwrap().unwrap();
        drop(subscription);
        drop(api);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
            serde_json::json!({"data":{"ticks":"source-owned text"}})
        );
    });
}

#[test]
fn setup_drives_async_reads_and_its_loaders_do_not_escape_into_the_source() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1});
        let inputs = events::decode(&variables).unwrap();
        let (sender, receiver) = oneshot::channel();
        *request.read_gate.lock().unwrap() = Some(receiver);
        let setup_loaders = Loader::new(Records);
        let mut setup = Box::pin(events::subscribe(&api, &request, &inputs, &setup_loaders));
        assert!(poll!(setup.as_mut()).is_pending());
        assert_eq!(request.fetches.load(Ordering::SeqCst), 1);
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
        sender.send(()).unwrap();
        let source = setup.await.unwrap();
        drop(setup_loaders);
        drop(source);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn cancelling_setup_cancels_the_backend_read_before_creating_a_source() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1});
        let inputs = events::decode(&variables).unwrap();
        let (sender, receiver) = oneshot::channel();
        *request.read_gate.lock().unwrap() = Some(receiver);
        let setup_loaders = Loader::new(Records);
        let mut setup = Box::pin(events::subscribe(&api, &request, &inputs, &setup_loaders));
        assert!(poll!(setup.as_mut()).is_pending());
        drop(setup);
        assert!(sender.send(()).is_err());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn runner_reborrows_invariant_custom_scalar_values_for_each_event() {
    use schema::operations::invariant;
    block_on(async {
        let api = Api {
            borrowed: "custom source text".into(),
            ..Api::default()
        };
        let request = Request::default();
        let mut subscription = invariant::run(&api, &request, &Loader::new(Records), || {
            std::future::ready(Ok((Request::default(), Loader::new(Records))))
        })
        .await
        .unwrap();
        let response = subscription.next().await.unwrap().unwrap();
        drop(subscription);
        drop(api);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
            serde_json::json!({"data":{"invariant":["custom source text",null]}})
        );
    });
}

#[test]
fn encoding_failure_releases_models_and_terminates_the_runner() {
    struct FailingEncoder(Arc<AtomicUsize>);
    impl gqlift::wiring::subscription::Executor<()> for FailingEncoder {
        type Request = ();
        type Loaders = ();
        type Event = ();
        fn prepare((): ()) {}
        async fn execute(
            &mut self,
            _: gqlift::BorrowedResolverContext<'_, (), ()>,
            _: &gqlift::Result<()>,
            _: Option<&gqlift::execution::ExecutionBudget>,
        ) -> Result<gqlift::subscription::EncodedResponse, gqlift::subscription::Error> {
            Err(serde_json::Error::io(std::io::Error::other("encoding failed")).into())
        }
        fn reset(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    block_on(async {
        let resets = Arc::new(AtomicUsize::new(0));
        let source_drops = Arc::new(AtomicUsize::new(0));
        let cleanup = cleanup(Arc::clone(&source_drops));
        let source = stream::unfold(cleanup, |cleanup| {
            std::future::ready(Some((SourceEvent::Event(Ok(())), cleanup)))
        });
        let mut runner = gqlift::wiring::subscription::Runner::new(
            Box::pin(source),
            FailingEncoder(Arc::clone(&resets)),
            || std::future::ready(Ok(((), ()))),
        );
        std::assert_matches!(
            runner.next().await,
            Err(gqlift::subscription::Error::Encoding { .. })
        );
        assert_eq!(resets.load(Ordering::SeqCst), 1);
        assert_eq!(source_drops.load(Ordering::SeqCst), 1);
        assert!(runner.next().await.unwrap().is_none());
    });
}

#[test]
fn cancelling_event_context_creation_retains_the_received_item() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1,"show":false});
        let inputs = events::decode(&variables).unwrap();
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let calls = AtomicUsize::new(0);
        let mut subscription = events::run(&api, &request, &inputs, &Loader::new(Records), || {
            let gate = gate.take();
            let index = calls.fetch_add(1, Ordering::SeqCst);
            async move {
                if let Some(gate) = gate {
                    let _ = gate.await;
                }
                Ok((
                    Request {
                        value: Mutex::new(format!("attempt {index}")),
                        ..Request::default()
                    },
                    Loader::new(Records),
                ))
            }
        })
        .await
        .unwrap();
        let mut next = Box::pin(subscription.next());
        assert!(poll!(next.as_mut()).is_pending());
        drop(next);
        assert!(sender.send(()).is_err());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 0);
        let response = subscription.next().await.unwrap().unwrap();
        let response: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(response["data"]["changed"]["label"], "Hi first");
        assert_eq!(response["data"]["changed"]["fresh"], "attempt 1");
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn dropping_runner_after_cancellation_releases_the_pending_event() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1});
        let inputs = events::decode(&variables).unwrap();
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let mut subscription = events::run(&api, &request, &inputs, &Loader::new(Records), || {
            std::future::ready(Ok((
                Request {
                    gate: Mutex::new(gate.take()),
                    ..Request::default()
                },
                Loader::new(Records),
            )))
        })
        .await
        .unwrap();
        let mut next = Box::pin(subscription.next());
        assert!(poll!(next.as_mut()).is_pending());
        drop(next);
        assert!(sender.send(()).is_err());
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 0);
        drop(subscription);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 2);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn abstract_list_events_retry_without_cloning_application_models() {
    use schema::operations::notices;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({});
        let inputs = notices::decode(&variables).unwrap();
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let mut subscription = notices::run(&api, &request, &inputs, &Loader::new(Records), || {
            std::future::ready(Ok((
                Request {
                    value: Mutex::new("fresh notice".into()),
                    read_gate: Mutex::new(gate.take()),
                    ..Request::default()
                },
                Loader::new(Records),
            )))
        })
        .await
        .unwrap();
        let mut next = Box::pin(subscription.next());
        assert!(poll!(next.as_mut()).is_pending());
        drop(next);
        assert!(sender.send(()).is_err());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 0);
        let response = subscription.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
            serde_json::json!({"data":{"notices":[
                {"__typename":"Event","label":"notice","fresh":"fresh notice"},
                {"__typename":"OtherEvent","text":"other"}
            ]}})
        );
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 1);
        assert!(subscription.next().await.unwrap().is_none());
    });
}

#[test]
fn slow_events_hold_later_items_without_prefetch_or_reordering() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1,"show":false});
        let inputs = events::decode(&variables).unwrap();
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let mut subscription = events::run(&api, &request, &inputs, &Loader::new(Records), || {
            std::future::ready(Ok((
                Request {
                    read_gate: Mutex::new(gate.take()),
                    ..Request::default()
                },
                Loader::new(Records),
            )))
        })
        .await
        .unwrap();
        let mut next = Box::pin(subscription.next());
        assert!(poll!(next.as_mut()).is_pending());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        sender.send(()).unwrap();
        let first = next.await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&first.body).unwrap()["data"]["changed"]["label"],
            "Hi first"
        );
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(
            subscription.next().await.unwrap().unwrap().status,
            gqlift::operation::ExecutionStatus::FieldErrors
        );
        let last = subscription.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&last.body).unwrap()["data"]["changed"]["label"],
            "Hi last"
        );
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 3);
    });
}
