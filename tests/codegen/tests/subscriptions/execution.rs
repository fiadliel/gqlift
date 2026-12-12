//! Low-level event execution, input binding, and cancellation.

use super::*;

#[test]
fn events_bind_once_batch_children_and_refresh_caches() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id": 1, "show": false});
        let inputs = events::decode(&variables).unwrap();
        let mut source = events::subscribe(&api, &request, &inputs, &Loader::new(Records))
            .await
            .unwrap();
        let mut storage = events::Storage::default();
        for (value, label) in [("before", "first"), ("unused", "error"), ("after", "last")] {
            *request.value.lock().unwrap() = value.into();
            let loaders = Loader::new(Records);
            let event = next_event(&mut source).await;
            let context = ResolverContext::borrowed(&request, &loaders);
            let result =
                json(events::execute_event(&api, context, &inputs, event, &mut storage).await);
            if label == "error" {
                assert!(result["data"].is_null());
                assert_eq!(result["errors"][0]["path"], serde_json::json!(["changed"]));
                assert_eq!(result["errors"][0]["extensions"]["code"], "event_failed");
            } else {
                assert_eq!(
                    result,
                    serde_json::json!({"data":{"changed":{"label":format!("Hi {label}"),"fresh":value,"again":value}}})
                );
            }
        }
        assert!(source.next().await.is_none());
        assert_eq!(api.setups.load(Ordering::SeqCst), 1);
        assert_eq!(request.fetches.load(Ordering::SeqCst), 3);
    });
}

#[test]
fn low_level_events_apply_fresh_call_and_list_budgets() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    use schema::operations::{matrix, ticks};
    block_on(async {
        let api = Api {
            borrowed: "budgeted tick".into(),
            ..Api::default()
        };
        let request = Request::default();
        let loaders = Loader::new(Records);
        let context = ResolverContext::borrowed(&request, &loaders);
        let mut tick_storage = ticks::Storage::default();
        for maximum in [0, 1] {
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(maximum)
                    .build(),
            );
            let output = json(
                ticks::execute_event(
                    &api,
                    context.with_budget(&budget),
                    Ok(Cow::Borrowed(api.borrowed.as_str())),
                    &mut tick_storage,
                )
                .await,
            );
            assert_eq!(budget.stats().resolver_calls, maximum);
            if maximum == 1 {
                assert_eq!(
                    output,
                    serde_json::json!({"data":{"ticks":"budgeted tick"}})
                );
            } else {
                assert!(output["data"].is_null());
                assert_eq!(output["errors"].as_array().unwrap().len(), 1);
                assert_eq!(output["errors"][0]["extensions"]["code"], "execution_limit");
                assert!(output["errors"][0].get("path").is_none());
            }
        }
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(1).build());
        let output = json(
            ticks::execute_event(
                &api,
                context.with_budget(&budget),
                Ok(Cow::Borrowed(&api.borrowed)),
                &mut tick_storage,
            )
            .await,
        );
        assert_eq!(
            output["errors"][0]["extensions"]["resource"],
            "response_bytes"
        );
        assert!(budget.stats().stopped);

        let variables = serde_json::json!({});
        let inputs = matrix::decode(&variables).unwrap();
        let mut storage = matrix::Storage::default();
        for maximum in [0, 1] {
            let budget =
                ExecutionBudget::new(ExecutionLimits::builder().max_list_items(maximum).build());
            let event = Event {
                id: 1,
                label: "event".into(),
                _cleanup: None,
            };
            let output = json(
                matrix::execute_event(
                    &api,
                    context.with_budget(&budget),
                    &inputs,
                    Ok(vec![event]),
                    &mut storage,
                )
                .await,
            );
            assert_eq!(budget.stats().list_items, maximum);
            if maximum == 1 {
                assert_eq!(
                    output,
                    serde_json::json!({"data":{"matrix":[{"label":"event"}]}})
                );
            } else {
                assert!(output["data"].is_null());
                assert_eq!(output["errors"].as_array().unwrap().len(), 1);
                assert_eq!(output["errors"][0]["extensions"]["resource"], "list_items");
                assert!(output["errors"][0].get("path").is_none());
            }
        }
        // Event execution never establishes a source; the application owns that lifecycle.
        assert_eq!(api.setups.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn nullable_root_contains_child_error_and_accepts_null_events() {
    use schema::operations::optional;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let mut source = optional::subscribe(&api, &request, &Loader::new(Records))
            .await
            .unwrap();
        let mut storage = optional::Storage::default();
        let loaders = Loader::new(Records);
        let context = ResolverContext::borrowed(&request, &loaders);
        let result = json(
            optional::execute_event(&api, context, next_event(&mut source).await, &mut storage)
                .await,
        );
        assert_eq!(result["data"], serde_json::json!({"optional":null}));
        assert_eq!(
            result["errors"][0]["path"],
            serde_json::json!(["optional", "fail"])
        );
        let loaders = Loader::new(Records);
        assert_eq!(
            json(
                optional::execute_event(
                    &api,
                    ResolverContext::borrowed(&request, &loaders),
                    next_event(&mut source).await,
                    &mut storage
                )
                .await
            ),
            serde_json::json!({"data":{"optional":null}})
        );
    });
}

#[test]
fn scalar_events_borrow_source_data_and_lists_publish_models() {
    use schema::operations::{matrix, ticks};
    block_on(async {
        let api = Api {
            borrowed: "borrowed tick".into(),
            ..Api::default()
        };
        let request = Request::default();
        let mut source = ticks::subscribe(&api, &request, &Loader::new(Records))
            .await
            .unwrap();
        let loaders = Loader::new(Records);
        let mut storage = ticks::Storage::default();
        assert_eq!(
            json(
                ticks::execute_event(
                    &api,
                    ResolverContext::borrowed(&request, &loaders),
                    next_event(&mut source).await,
                    &mut storage
                )
                .await
            ),
            serde_json::json!({"data":{"ticks":"borrowed tick"}})
        );
        let variables = serde_json::json!({});
        let inputs = matrix::decode(&variables).unwrap();
        let mut source = matrix::subscribe(&api, &request, &inputs, &Loader::new(Records))
            .await
            .unwrap();
        let loaders = Loader::new(Records);
        let mut storage = matrix::Storage::default();
        assert_eq!(
            json(
                matrix::execute_event(
                    &api,
                    ResolverContext::borrowed(&request, &loaders),
                    &inputs,
                    next_event(&mut source).await,
                    &mut storage
                )
                .await
            ),
            serde_json::json!({"data":{"matrix":[{"label":"list item"}]}})
        );
    });
}

#[test]
fn wide_events_use_flat_execution_without_resubscribing() {
    use schema::operations::wide;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({});
        let inputs = wide::decode(&variables).unwrap();
        let mut source = wide::subscribe(&api, &request, &inputs, &Loader::new(Records))
            .await
            .unwrap();
        let loaders = Loader::new(Records);
        let mut storage = wide::Storage::default();
        let context = ResolverContext::borrowed(&request, &loaders);
        let result = json(
            wide::execute_event(
                &api,
                context,
                &inputs,
                next_event(&mut source).await,
                &mut storage,
            )
            .await,
        );
        assert_eq!(result["data"]["events"].as_object().unwrap().len(), 40);
        assert_eq!(result["data"]["events"]["a39"], "first");
        assert_eq!(api.setups.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn setup_and_variable_failures_precede_events() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        assert!(events::decode(&serde_json::json!({"id":"invalid"})).is_err());
        assert_eq!(api.setups.load(Ordering::SeqCst), 0);
        let variables = serde_json::json!({"id":-1});
        let inputs = events::decode(&variables).unwrap();
        std::assert_matches!(
            events::subscribe(&api, &request, &inputs, &Loader::new(Records))
                .await
                .err(),
            Some(gqlift::subscription::Error::Source { .. })
        );
    });
}

#[test]
fn single_response_bridge_rejects_subscriptions() {
    use gqlift::schema::Executable;
    let operation = schema::registered::Operation::by_name("Ticks").unwrap();
    assert_eq!(operation.kind(), gqlift::operation::Kind::Subscription);
    let request = Request::default();
    let loaders = Loader::new(Records);
    let mut bytes = Vec::new();
    std::assert_matches!(
        block_on(schema::Definition::run_registered_into(
            operation,
            &Api::default(),
            gqlift::BorrowedResolverContext {
                options: gqlift::execution::ExecutionOptions::default(),
                request: &request,
                loaders: &loaders,
            },
            &serde_json::json!({}),
            &mut bytes
        )),
        Err(gqlift::operation::Error::SubscriptionRequiresStream)
    );
    assert_eq!(bytes, Vec::<u8>::new());
}

#[test]
fn subscription_bridge_owns_inputs_and_refreshes_resources_with_backpressure() {
    use std::ops::ControlFlow;

    use gqlift::subscription::Executable;
    block_on(async {
        let api = Api::default();
        let variables = serde_json::json!({"id": 1, "prefix": "Borrowed ", "show": false});
        let resources = AtomicUsize::new(0);
        let received = Mutex::new(Vec::new());
        let operation = schema::registered::Operation::by_name("Events").unwrap();
        Box::pin(schema::Definition::execute_subscription(
            operation,
            &api,
            &variables,
            || {
                let index = resources.fetch_add(1, Ordering::SeqCst);
                std::future::ready(Ok((
                    Request {
                        value: Mutex::new(format!("resource {index}")),
                        ..Request::default()
                    },
                    Loader::new(Records),
                )))
            },
            |response| {
                received.lock().unwrap().push(response);
                std::future::ready(ControlFlow::Continue(()))
            },
        ))
        .await
        .unwrap();
        let responses = received.into_inner().unwrap();
        assert_eq!(resources.load(Ordering::SeqCst), 4); // Setup plus three events.
        assert_eq!(responses.len(), 3);
        let first: serde_json::Value = serde_json::from_slice(&responses[0].body).unwrap();
        let last: serde_json::Value = serde_json::from_slice(&responses[2].body).unwrap();
        assert_eq!(first["data"]["changed"]["label"], "Borrowed first");
        assert_eq!(first["data"]["changed"]["fresh"], "resource 1");
        assert_eq!(last["data"]["changed"]["fresh"], "resource 3");
        assert_eq!(
            responses[1].status,
            gqlift::operation::ExecutionStatus::FieldErrors
        );
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);

        let api = Api::default();
        let mut execution = Box::pin(schema::Definition::execute_subscription(
            operation,
            &api,
            &variables,
            || std::future::ready(Ok((Request::default(), Loader::new(Records)))),
            |_| std::future::pending::<ControlFlow<()>>(),
        ));
        assert!(poll!(execution.as_mut()).is_pending());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert!(poll!(execution.as_mut()).is_pending());
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        drop(execution);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn subscription_bridge_cancellation_errors_and_no_input_operations() {
    use std::ops::ControlFlow;

    use gqlift::subscription::{Error, Executable};
    block_on(async {
        let resources = || std::future::ready(Ok((Request::default(), Loader::new(Records))));
        let api = Api::default();
        let operation = schema::registered::Operation::by_name("Events").unwrap();
        Box::pin(schema::Definition::execute_subscription(
            operation,
            &api,
            &serde_json::json!({"id":1}),
            resources,
            |_| std::future::ready(ControlFlow::Break(())),
        ))
        .await
        .unwrap();
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);

        let api = Api::default();
        std::assert_matches!(
            Box::pin(schema::Definition::execute_subscription(
                operation,
                &api,
                &serde_json::json!({}),
                || std::future::ready(Err(ResolverError::from_code("must_not_run"))),
                |_| std::future::ready(ControlFlow::Continue(())),
            ))
            .await,
            Err(Error::Input { .. })
        );
        assert_eq!(api.setups.load(Ordering::SeqCst), 0);

        let empty = serde_json::json!({});
        for name in ["Ticks", "Invariant", "Wide"] {
            Box::pin(schema::Definition::execute_subscription(
                schema::registered::Operation::by_name(name).unwrap(),
                &api,
                &empty,
                resources,
                |_| std::future::ready(ControlFlow::Continue(())),
            ))
            .await
            .unwrap();
        }
        std::assert_matches!(
            Box::pin(schema::Definition::execute_subscription(
                schema::registered::Operation::by_name("Ping").unwrap(),
                &api,
                &empty,
                resources,
                |_| std::future::ready(ControlFlow::Continue(())),
            ))
            .await,
            Err(Error::NotSubscription)
        );

        let api = Api {
            terminal: true,
            ..Api::default()
        };
        std::assert_matches!(
            Box::pin(schema::Definition::execute_subscription(
                operation,
                &api,
                &serde_json::json!({"id":1}),
                resources,
                |_| { std::future::ready(ControlFlow::Continue(())) },
            ))
            .await,
            Err(Error::Stream { .. })
        );
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn dropping_an_event_cancels_its_children_and_preserves_the_source() {
    use schema::operations::events;
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({"id":1});
        let inputs = events::decode(&variables).unwrap();
        let mut source = events::subscribe(&api, &request, &inputs, &Loader::new(Records))
            .await
            .unwrap();
        let mut storage = events::Storage::default();
        let (sender, receiver) = oneshot::channel();
        *request.gate.lock().unwrap() = Some(receiver);
        let loaders = Loader::new(Records);
        let execution_context = ResolverContext::borrowed(&request, &loaders);
        let mut execution = Box::pin(events::execute_event(
            &api,
            &execution_context,
            &inputs,
            next_event(&mut source).await,
            &mut storage,
        ));
        assert!(poll!(execution.as_mut()).is_pending());
        drop(execution);
        assert_eq!(request.cancelled.load(Ordering::SeqCst), 1);
        assert!(sender.send(()).is_err());
        assert!(next_event(&mut source).await.is_err());
        let loaders = Loader::new(Records);
        let context = ResolverContext::borrowed(&request, &loaders);
        let result = json(
            events::execute_event(
                &api,
                context,
                &inputs,
                next_event(&mut source).await,
                &mut storage,
            )
            .await,
        );
        assert!(result["data"].is_null());
        assert_eq!(
            result["errors"][0]["path"],
            serde_json::json!(["changed", "fail"])
        );
    });
}

#[test]
fn runtime_queries_and_all_subscription_shapes_prepare() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare("query { pong: ping }", None).unwrap();
    let request = Request::default();
    let loaders = Loader::new(Records);
    let mut output = Vec::new();
    block_on(
        <schema::Definition as gqlift::schema::Executable<Api>>::run_dynamic_into(
            &Api::default(),
            gqlift::BorrowedResolverContext {
                options: gqlift::execution::ExecutionOptions::default(),
                request: &request,
                loaders: &loaders,
            },
            &plan,
            &serde_json::json!({}),
            &mut output,
        ),
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        serde_json::json!({"data":{"pong":"pong"}})
    );
    std::assert_matches!(
        interpreter.prepare("subscription { tikcs }", None),
        Err(gqlift::interpreter::Error::Validation { .. })
    );
    for document in [
        "subscription { ticks }",
        "subscription { matrix { label } }",
        "subscription { notices { __typename } }",
        "subscription { invariant }",
    ] {
        interpreter.prepare(document, None).unwrap();
    }
}
