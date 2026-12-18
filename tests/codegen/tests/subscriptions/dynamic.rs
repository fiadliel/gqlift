//! Interpreted subscriptions and registered/runtime server dispatch.

use super::*;

#[test]
fn shared_runner_accepts_an_interpreted_plan_executor() {
    // A notification-triggered interpreted query proves lifecycle reuse without
    // claiming subscription-root planning or event injection is implemented.
    struct Interpreted<'a> {
        api: &'a Api,
        inputs: &'a schema::dynamic::Inputs<'a>,
        storage: schema::dynamic::Storage<Api>,
    }
    impl gqlift::wiring::subscription::Executor<()> for Interpreted<'_> {
        type Request = Request;
        type Loaders = Loader<Records>;
        type Event = ();
        fn prepare((): ()) {}
        async fn execute(
            &mut self,
            context: gqlift::BorrowedResolverContext<'_, Request, Loader<Records>>,
            _: &gqlift::Result<()>,
            _: Option<&gqlift::execution::ExecutionBudget>,
        ) -> Result<gqlift::subscription::EncodedResponse, gqlift::subscription::Error> {
            let response =
                schema::dynamic::execute(self.api, &context, self.inputs, &mut self.storage).await;
            let mut body = Vec::new();
            let status = response.encode_into(&mut body)?;
            Ok(gqlift::subscription::EncodedResponse {
                body,
                status: status.status,
            })
        }
        fn reset(&mut self) {
            self.storage.reset();
        }
    }
    block_on(async {
        let api = Api::default();
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare("query { runtimeAlias: ping }", None)
            .unwrap();
        let variables = serde_json::json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let source = stream::iter([SourceEvent::Event(Ok(())), SourceEvent::Event(Ok(()))]);
        let mut runner = gqlift::wiring::subscription::Runner::new(
            Box::pin(source),
            Interpreted {
                api: &api,
                inputs: &inputs,
                storage: schema::dynamic::Storage::default(),
            },
            || std::future::ready(Ok((Request::default(), Loader::new(Records)))),
        );
        for _ in 0..2 {
            let response = runner.next().await.unwrap().unwrap();
            assert_eq!(response.status, gqlift::operation::ExecutionStatus::Success);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
                serde_json::json!({"data":{"runtimeAlias":"pong"}})
            );
        }
        assert!(runner.next().await.unwrap().is_none());
    });
}

#[test]
fn dynamic_object_event_retries_without_cloning_models() {
    block_on(async {
        let api = Api::default();
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter.prepare(
            "subscription($id: Int!, $fail: Boolean!) { changed: events(id: $id) { title: label(prefix: \"Hi \") fresh fail @include(if: $fail) } }", None,
        ).unwrap();
        let variables = serde_json::json!({"id": 1, "fail": true});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let request = Request::default();
        let rejected = <schema::Definition as gqlift::schema::Executable<Api>>::run_dynamic_into(
            &api,
            gqlift::BorrowedResolverContext {
                options: gqlift::execution::ExecutionOptions::default(),
                request: &request,
                loaders: &Loader::new(Records),
            },
            &plan,
            &variables,
            &mut Vec::new(),
        )
        .await;
        std::assert_matches!(
            rejected,
            Err(gqlift::operation::Error::SubscriptionRequiresStream)
        );
        assert_eq!(api.setups.load(Ordering::SeqCst), 0);
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let dropped = Arc::new(AtomicUsize::new(0));
        let mut runner = schema::dynamic::subscription_events::run(
            &api,
            &request,
            &inputs,
            &Loader::new(Records),
            || {
                std::future::ready(Ok((
                    Request {
                        gate: Mutex::new(gate.take()),
                        _cleanup: Some(cleanup(Arc::clone(&dropped))),
                        ..Request::default()
                    },
                    Loader::new(Records),
                )))
            },
        )
        .await
        .unwrap();
        let mut next = Box::pin(runner.next());
        assert!(poll!(next.as_mut()).is_pending());
        drop(next);
        assert!(sender.send(()).is_err());
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 0);
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        let response = runner.next().await.unwrap().unwrap();
        let response: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            response["errors"][0]["path"],
            serde_json::json!(["changed", "fail"])
        );
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 1);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
        drop(runner);
        assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);

        let variables = serde_json::json!({"id": 1, "fail": false});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let mut runner = schema::dynamic::subscription_events::run(
            &api,
            &request,
            &inputs,
            &Loader::new(Records),
            || {
                std::future::ready(Ok((
                    Request {
                        value: Mutex::new("fresh context".into()),
                        ..Request::default()
                    },
                    Loader::new(Records),
                )))
            },
        )
        .await
        .unwrap();
        let response = runner.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
            serde_json::json!({
                "data": {"changed": {"title": "Hi first", "fresh": "fresh context"}}
            })
        );
        let response = runner.next().await.unwrap().unwrap();
        let response: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(response["data"], serde_json::Value::Null);
        assert_eq!(response["errors"][0]["extensions"]["code"], "event_failed");
        assert!(runner.next().await.unwrap().is_some());
        assert!(runner.next().await.unwrap().is_none());
    });
}

#[test]
fn dynamic_nullable_object_events_and_setup_validation() {
    block_on(async {
        let api = Api::default();
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare("subscription { changed: optional { label } }", None)
            .unwrap();
        let variables = serde_json::json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let request = Request::default();
        let mut runner = schema::dynamic::subscription_optional::run(
            &api,
            &request,
            &inputs,
            &Loader::new(Records),
            || std::future::ready(Ok((Request::default(), Loader::new(Records)))),
        )
        .await
        .unwrap();
        let first = runner.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&first.body).unwrap(),
            serde_json::json!({"data": {"changed": {"label": "optional"}}})
        );
        let second = runner.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&second.body).unwrap(),
            serde_json::json!({"data": {"changed": null}})
        );
        assert!(runner.next().await.unwrap().is_none());
        assert!(
            interpreter
                .prepare(
                    "subscription { a: optional { label } b: optional { label } }",
                    None
                )
                .is_err()
        );
        assert!(
            schema::dynamic::subscription_events::run(
                &api,
                &request,
                &inputs,
                &Loader::new(Records),
                || std::future::ready(Ok((Request::default(), Loader::new(Records))))
            )
            .await
            .is_err()
        );
        assert_eq!(api.setups.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn rejected_dynamic_execution_releases_previous_models_on_first_poll() {
    let api = Api {
        deny_introspection: true,
        ..Api::default()
    };
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let query = interpreter.prepare("{ latest { label } }", None).unwrap();
    let variables = serde_json::json!({});
    let inputs = schema::dynamic::decode(&query, &variables).unwrap();
    let request = Request::default();
    let loaders = Loader::new(Records);
    let context = ResolverContext::borrowed(&request, &loaders);
    let mut storage = schema::dynamic::Storage::default();

    for (document, code) in [
        (
            "{ __schema { queryType { name } } }",
            "introspection_disabled",
        ),
        (
            "subscription { events(id: 1) { label } }",
            "subscription_requires_stream",
        ),
    ] {
        let plan = interpreter.prepare(document, None).unwrap();
        let rejected = schema::dynamic::decode(&plan, &variables).unwrap();
        let before = api.model_drops.load(Ordering::SeqCst);
        let response = block_on(schema::dynamic::execute(
            &api,
            context,
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        drop(response);

        let work = schema::dynamic::execute(&api, context, &rejected, &mut storage);
        assert_eq!(api.model_drops.load(Ordering::SeqCst), before);
        let response = block_on(work);
        assert_eq!(response.request_error().unwrap().code(), Some(code));
        assert_eq!(api.model_drops.load(Ordering::SeqCst), before + 1);
    }
}

#[test]
fn direct_dynamic_execution_rejects_subscription_plans_without_panicking() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};

    block_on(async {
        let api = Api::default();
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter
            .prepare("subscription { events(id: 1) { label } }", None)
            .unwrap();
        let variables = serde_json::json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let request = Request::default();
        let loaders = Loader::new(Records);
        let context = ResolverContext::borrowed(&request, &loaders);
        let mut storage = schema::dynamic::Storage::default();
        let expected = serde_json::json!({"errors": [{
            "message": "Subscriptions require a streaming transport.",
            "extensions": {"code": "subscription_requires_stream"}
        }]});
        {
            let response = schema::dynamic::execute(&api, context, &inputs, &mut storage).await;
            assert!(response.request_error().is_some());
            let mut body = Vec::new();
            assert_eq!(
                response.encode_into(&mut body).unwrap().status,
                gqlift::operation::ExecutionStatus::RequestError
            );
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                expected
            );
        }
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
        {
            let response =
                schema::dynamic::execute(&api, context.with_budget(&budget), &inputs, &mut storage)
                    .await;
            assert!(response.request_error().is_some());
            let mut body = Vec::new();
            assert_eq!(
                response.encode_into(&mut body).unwrap().status,
                gqlift::operation::ExecutionStatus::RequestError
            );
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                expected
            );
        }
        assert_eq!(budget.stats().resolver_calls, 0);
        assert_eq!(api.setups.load(Ordering::SeqCst), 0);
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
        assert_eq!(request.fetches.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn dynamic_subscription_inputs_reject_different_schema_identity() {
    // Identical field indices and SDL must not permit crossing schema identities.
    static OTHER: gqlift::dynamic::Metadata = gqlift::dynamic::Metadata {
        ..schema::dynamic::METADATA
    };
    let interpreter = gqlift::interpreter::Interpreter::new(&OTHER).unwrap();
    let plan = interpreter
        .prepare("subscription { optional { label } }", None)
        .unwrap();
    let variables = serde_json::json!({});
    let error = schema::dynamic::decode(&plan, &variables)
        .err()
        .expect("foreign schema rejected");
    assert_eq!(error.code(), "schema_mismatch");
}

#[test]
fn dynamic_event_schedule_reuses_nested_conditional_spans_after_cancellation() {
    block_on(async {
        let api = Api::default();
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter.prepare(
            "subscription($skip: Boolean!) { changed: events(id: 1) { omitted: child @skip(if: $skip) { label } first: child { label fail } label last: child { fresh } } }", None,
        ).unwrap();
        let variables = serde_json::json!({"skip": true});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let setup = Request::default();
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let mut runner = schema::dynamic::subscription_events::run(
            &api,
            &setup,
            &inputs,
            &Loader::new(Records),
            || {
                std::future::ready(Ok((
                    Request {
                        gate: Mutex::new(gate.take()),
                        value: Mutex::new("fresh".into()),
                        ..Request::default()
                    },
                    Loader::new(Records),
                )))
            },
        )
        .await
        .unwrap();
        let mut next = Box::pin(runner.next());
        assert!(poll!(next.as_mut()).is_pending());
        drop(next);
        assert!(sender.send(()).is_err());
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 2);
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        let response = runner.next().await.unwrap().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            value["data"],
            serde_json::json!({"changed": {"first": null, "label": "first", "last": {"fresh": "fresh"}}})
        );
        assert_eq!(
            value["errors"][0]["path"],
            serde_json::json!(["changed", "first", "fail"])
        );
        assert_eq!(api.model_drops.load(Ordering::SeqCst), 5);
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
        // The same immutable schedule also handles an erroneous source item.
        let response = runner.next().await.unwrap().unwrap();
        let value: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(value["data"], serde_json::Value::Null);
        assert_eq!(value["errors"][0]["extensions"]["code"], "event_failed");
        assert!(runner.next().await.unwrap().is_some());
        assert!(runner.next().await.unwrap().is_none());
    });
}

#[test]
fn runtime_source_dispatch_supports_all_event_shapes() {
    block_on(async {
        let api = Api {
            borrowed: "borrowed".into(),
            ..Api::default()
        };
        let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .runtime_subscriptions(true)
            .build()
            .unwrap();
        for (document, expected) in [
            (
                "subscription { alias: nested { label } }",
                serde_json::json!([null, [null, {"label":"nested"}]]),
            ),
            (
                "subscription { alias: node { __typename child { label } } }",
                serde_json::json!({"__typename":"Event","child":{"label":"interface child"}}),
            ),
            (
                "subscription { alias: query { ping } }",
                serde_json::json!({"ping":"pong"}),
            ),
            (
                "subscription { alias: ticks }",
                serde_json::json!("borrowed"),
            ),
            (
                "subscription { alias: invariant }",
                serde_json::json!(["borrowed", null]),
            ),
            (
                "subscription { alias: matrix { label } }",
                serde_json::json!([{"label":"list item"}]),
            ),
            (
                "subscription { alias: notices { __typename ... on Event { label } ... on OtherEvent { text } } }",
                serde_json::json!([
                    {"__typename":"Event","label":"notice"}, {"__typename":"OtherEvent","text":"other"}
                ]),
            ),
            (
                "subscription { alias: optional { label } }",
                serde_json::json!({"label":"optional"}),
            ),
        ] {
            let operation = resolver
                .resolve(gqlift_server::OperationRequest {
                    document: gqlift_server::Document::Text(document),
                    operation_name: None,
                })
                .unwrap();
            std::assert_matches!(operation, gqlift_server::Resolved::Dynamic(_));
            let mut responses = Vec::new();
            Box::pin(operation.subscribe(
                &api,
                &serde_json::json!({}),
                || std::future::ready(Ok((Request::default(), Loader::new(Records)))),
                |response| {
                    responses
                        .push(serde_json::from_slice::<serde_json::Value>(&response.body).unwrap());
                    std::future::ready(std::ops::ControlFlow::Continue(()))
                },
            ))
            .await
            .unwrap();
            assert_eq!(
                responses[0],
                serde_json::json!({"data":{"alias":expected}}),
                "{document}"
            );
            if document.contains("optional") {
                assert_eq!(responses[1], serde_json::json!({"data":{"alias":null}}));
            }
        }
    });
}

#[test]
fn subscription_budgets_reset_per_event_for_both_dispatch_paths() {
    block_on(async {
        let api = Api::default();
        let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .runtime_subscriptions(true)
            .build()
            .unwrap();
        // The same source has successes separated by a field error. A fresh
        // budget lets the final event execute after either success or exhaustion.
        for selected in [
            gqlift_server::OperationRequest {
                document: gqlift_server::Document::Id(gqlift::operation::Registered::document_id(
                    schema::operations::events::OPERATION,
                )),
                operation_name: None,
            },
            gqlift_server::OperationRequest {
                document: gqlift_server::Document::Text(
                    "subscription ($id: Int!) { events(id: $id) { label fresh } }",
                ),
                operation_name: None,
            },
        ] {
            let operation = resolver.resolve(selected).unwrap();
            for calls in [0, 4] {
                let limits = gqlift::execution::ExecutionLimits::builder()
                    .max_resolver_calls(calls)
                    .build();
                let mut responses = Vec::new();
                Box::pin(
                    operation.subscribe_with_options(
                        &api,
                        &serde_json::json!({"id":1,"show":false}),
                        gqlift::subscription::Options::builder()
                            .limits(limits)
                            .build(),
                        || std::future::ready(Ok((Request::default(), Loader::new(Records)))),
                        |response| {
                            responses.push(
                                serde_json::from_slice::<serde_json::Value>(&response.body)
                                    .unwrap(),
                            );
                            std::future::ready(std::ops::ControlFlow::Continue(()))
                        },
                    ),
                )
                .await
                .unwrap();
                assert_eq!(responses.len(), 3);
                if calls == 0 {
                    for response in responses {
                        assert!(response["data"].is_null());
                        assert_eq!(
                            response["errors"][0]["extensions"]["code"],
                            "execution_limit"
                        );
                    }
                } else {
                    assert!(responses[0].get("errors").is_none(), "{:?}", responses[0]);
                    assert_eq!(
                        responses[1]["errors"][0]["extensions"]["code"],
                        "event_failed"
                    );
                    assert!(responses[2].get("errors").is_none());
                }
            }
        }
        let operation = resolver
            .resolve(gqlift_server::OperationRequest {
                document: gqlift_server::Document::Text("subscription { matrix { label } }"),
                operation_name: None,
            })
            .unwrap();
        let mut responses = Vec::new();
        Box::pin(
            operation.subscribe_with_options(
                &api,
                &serde_json::json!({}),
                gqlift::subscription::Options::builder()
                    .limits(
                        gqlift::execution::ExecutionLimits::builder()
                            .max_list_items(0)
                            .build(),
                    )
                    .build(),
                || std::future::ready(Ok((Request::default(), Loader::new(Records)))),
                |response| {
                    responses
                        .push(serde_json::from_slice::<serde_json::Value>(&response.body).unwrap());
                    std::future::ready(std::ops::ControlFlow::Continue(()))
                },
            ),
        )
        .await
        .unwrap();
        assert_eq!(
            responses[0]["errors"][0]["extensions"]["resource"],
            "list_items"
        );
    });
}

#[test]
fn runtime_abstract_events_retry_without_cloning_application_models() {
    block_on(async {
        let api = Api::default();
        let request = Request::default();
        let variables = serde_json::json!({});
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = interpreter.prepare("subscription { notices { __typename ... on Event { label fresh } ... on OtherEvent { text } } }", None).unwrap();
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let (sender, receiver) = oneshot::channel();
        let mut gate = Some(receiver);
        let mut subscription = schema::dynamic::subscription_notices::run(
            &api,
            &request,
            &inputs,
            &Loader::new(Records),
            || {
                std::future::ready(Ok((
                    Request {
                        value: Mutex::new("fresh notice".into()),
                        read_gate: Mutex::new(gate.take()),
                        ..Request::default()
                    },
                    Loader::new(Records),
                )))
            },
        )
        .await
        .unwrap()
        .with_options(
            gqlift::subscription::Options::builder()
                .limits(
                    gqlift::execution::ExecutionLimits::builder()
                        .max_resolver_calls(6)
                        .build(),
                )
                .build(),
        );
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
fn runtime_subscriptions_require_explicit_opt_in() {
    use gqlift_server::{Error, OperationRequest, Resolved, Resolver};
    for capacity in [0, 1] {
        let restricted = Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .capacity(capacity)
            .build()
            .unwrap();
        let enabled = Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .runtime_subscriptions(true)
            .capacity(capacity)
            .build()
            .unwrap();
        // Compiled subscriptions still work with runtime subscriptions disabled.
        for text in ["subscription Ticks { ticks }", "subscription Ticks{ticks}"] {
            std::assert_matches!(
                restricted.resolve(OperationRequest {
                    document: gqlift_server::Document::Text(text),
                    operation_name: None
                }),
                Ok(Resolved::Registered(_))
            );
        }
        assert!(
            restricted
                .resolve(OperationRequest {
                    document: gqlift_server::Document::Text("{ alias: ping }"),
                    operation_name: None
                })
                .is_ok()
        );
        for _ in 0..2 {
            let request = OperationRequest {
                document: gqlift_server::Document::Text("subscription { alias: ticks }"),
                operation_name: None,
            };
            std::assert_matches!(
                restricted.resolve(request),
                Err(Error::RuntimeSubscriptionsDisabled)
            );
            std::assert_matches!(enabled.resolve(request), Ok(Resolved::Dynamic(_)));
        }
    }
}

#[test]
fn subscription_max_response_bytes_emits_execution_limit_and_continues() {
    use gqlift_server::{OperationRequest, Resolver};

    block_on(async {
        let resolver = Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .runtime_subscriptions(true)
            .build()
            .unwrap();
        let api = Api::default();
        for selected in [
            OperationRequest {
                document: gqlift_server::Document::Id(gqlift::operation::Registered::document_id(
                    schema::operations::ticks::OPERATION,
                )),
                operation_name: None,
            },
            OperationRequest {
                document: gqlift_server::Document::Text("subscription { ticks }"),
                operation_name: None,
            },
        ] {
            let operation = resolver.resolve(selected).unwrap();
            let mut responses = Vec::new();
            Box::pin(
                operation.subscribe_with_options(
                    &api,
                    &serde_json::json!({}),
                    gqlift::subscription::Options::builder()
                        .limits(
                            gqlift::execution::ExecutionLimits::builder()
                                .max_response_bytes(10)
                                .build(),
                        )
                        .build(),
                    || std::future::ready(Ok((Request::default(), Loader::new(Records)))),
                    |response| {
                        responses.push(
                            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
                        );
                        std::future::ready(std::ops::ControlFlow::Continue(()))
                    },
                ),
            )
            .await
            .unwrap();
            assert_ne!(responses, [] as [serde_json::Value; 0]);
            for response in responses {
                assert!(response["data"].is_null());
                assert_eq!(
                    response["errors"][0]["extensions"]["code"],
                    "execution_limit"
                );
                assert_eq!(
                    response["errors"][0]["extensions"]["resource"],
                    "response_bytes"
                );
            }
        }
    });
}

#[test]
fn operation_selection_allows_excluded_subscriptions_only_through_runtime_opt_in() {
    use gqlift_server::{Error, OperationRequest, Resolved, Resolver};
    use schema::operations::{ping, ticks};

    for enabled in [false, true] {
        let resolver = Resolver::<schema::Definition>::builder()
            .registered_operations([ping::OPERATION])
            .runtime_documents(true)
            .runtime_subscriptions(enabled)
            .build()
            .unwrap();
        std::assert_matches!(
            resolver.resolve(OperationRequest {
                document: gqlift_server::Document::Id(gqlift::operation::Registered::document_id(
                    schema::operations::ticks::OPERATION
                )),
                operation_name: None
            }),
            Err(Error::UnknownDocument)
        );
        for text in [ticks::OPERATION.document(), "subscription Ticks{ticks}"] {
            let result = resolver.resolve(OperationRequest {
                document: gqlift_server::Document::Text(text),
                operation_name: None,
            });
            if enabled {
                std::assert_matches!(result, Ok(Resolved::Dynamic(plan)) if plan.kind() == gqlift::operation::Kind::Subscription);
            } else {
                std::assert_matches!(result, Err(Error::RuntimeSubscriptionsDisabled));
            }
        }
    }
}
