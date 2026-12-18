//! Client-selected error behavior across generated and interpreted execution.
#![allow(clippy::unused_async_trait_impl)]

use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::{executor::block_on, stream};
use gqlift::{
    ResolverContext, ResolverError,
    execution::{ErrorBehavior, ExecutionOptions},
    operation::Registered,
    subscription::{Source, SourceEvent},
};
use gqlift_server::{Resolved, Resolver};
use serde_json::{Value, json};

#[allow(dead_code)]
mod schema {
    gqlift::include_schema!("on-error.rs");
}

#[derive(Default)]
struct Api {
    fail: bool,
    deny_value: bool,
    argument_calls: AtomicUsize,
    second_calls: AtomicUsize,
}

struct Item {
    fail: bool,
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();

    fn authorize_field(
        &self,
        (): &(),
        field: &'static schema::FieldInfo,
        _: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if self.deny_value && field.coordinate == "Item.value" {
            Err(ResolverError::new("Denied", "forbidden"))
        } else {
            Ok(())
        }
    }
}

impl schema::Models for Api {
    type Item = Item;
}

fn failed() -> ResolverError {
    ResolverError::new("Unavailable", "unavailable")
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_required<'a>(
        &'a self,
        _: schema::objects::query::context::Required<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        if self.fail {
            Err(failed())
        } else {
            Ok("ok".into())
        }
    }
    async fn resolve_item<'a>(
        &'a self,
        _: schema::objects::query::context::Item<'a, Self>,
    ) -> gqlift::Result<Item> {
        Ok(Item { fail: self.fail })
    }
    async fn resolve_optional_item<'a>(
        &'a self,
        _: schema::objects::query::context::OptionalItem<'a, Self>,
    ) -> gqlift::Result<Option<Item>> {
        Ok(Some(Item { fail: self.fail }))
    }
    async fn resolve_items<'a>(
        &'a self,
        _: schema::objects::query::context::Items<'a, Self>,
    ) -> gqlift::Result<Vec<Item>> {
        Ok(vec![Item { fail: self.fail }, Item { fail: false }])
    }
    async fn resolve_values<'a>(
        &'a self,
        _: schema::objects::query::context::Values<'a, Self>,
    ) -> gqlift::Result<Vec<Vec<f64>>> {
        Ok(vec![
            vec![if self.fail { f64::NAN } else { 1.0 }, 2.0],
            vec![3.0],
        ])
    }
    async fn resolve_named<'a>(
        &'a self,
        _: schema::objects::query::context::Named<'a, Self>,
    ) -> gqlift::Result<schema::interfaces::Named<Self>> {
        Ok(schema::interfaces::Named::Item(Item { fail: self.fail }))
    }
    async fn resolve_semantic<'a>(
        &'a self,
        _: schema::objects::query::context::Semantic<'a, Self>,
    ) -> gqlift::Result<Item> {
        Ok(Item { fail: self.fail })
    }
    async fn resolve_argument<'a>(
        &'a self,
        _: schema::objects::query::context::Argument<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.argument_calls.fetch_add(1, Ordering::Relaxed);
        Ok("ok".into())
    }
}

impl schema::objects::item::Resolvers for Api {
    async fn resolve_value<'a>(
        &'a self,
        cx: schema::objects::item::context::Value<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        if cx.parent.fail {
            Err(failed())
        } else {
            Ok("ok".into())
        }
    }
    async fn resolve_score<'a>(
        &'a self,
        _: schema::objects::item::context::Score<'a, Self>,
    ) -> gqlift::Result<f64> {
        Ok(4.0)
    }
}

impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_first<'a>(
        &'a self,
        _: schema::objects::mutation::context::First<'a, Self>,
    ) -> gqlift::Result<Item> {
        Ok(Item { fail: self.fail })
    }
    async fn resolve_second<'a>(
        &'a self,
        _: schema::objects::mutation::context::Second<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.second_calls.fetch_add(1, Ordering::Relaxed);
        Ok("second".into())
    }
}

impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_item<'a>(
        &'a self,
        _: schema::objects::subscription::context::Item<'a, Self>,
        (): &(),
    ) -> gqlift::Result<Source<'a, Item>> {
        Ok(Box::pin(stream::iter([
            SourceEvent::Event(Ok(Item { fail: true })),
            SourceEvent::Event(Err(failed())),
            SourceEvent::Event(Ok(Item { fail: false })),
        ])))
    }
}

fn operations(name: &str) -> [Resolved<schema::Definition>; 2] {
    let registered = schema::registered::Operation::by_name(name).unwrap();
    let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = validator
        .prepare(registered.document(), Some(name))
        .unwrap();
    [
        Resolved::Registered(registered),
        Resolved::Dynamic(Arc::new(plan)),
    ]
}

fn execute(
    operation: &Resolved<schema::Definition>,
    api: &Api,
    on_error: ErrorBehavior,
    variables: &Value,
) -> Value {
    block_on(async {
        let resources = ResolverContext::empty();
        let context = resources.with_on_error(on_error);
        let mut output = Vec::new();
        operation
            .run_into(api, &context, variables, &mut output)
            .await
            .unwrap();
        serde_json::from_slice(&output).unwrap()
    })
}

#[test]
fn on_error_preserves_failed_positions_and_exact_paths_in_both_engines() {
    let api = Api {
        fail: true,
        ..Api::default()
    };
    for operation in operations("Read") {
        // Reuse the same operation/plan with alternating behaviors.
        for on_error in [
            ErrorBehavior::Propagate,
            ErrorBehavior::Null,
            ErrorBehavior::Propagate,
        ] {
            let response = execute(&operation, &api, on_error, &json!({}));
            assert_eq!(
                response["errors"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|error| error["path"].clone())
                    .collect::<Vec<_>>(),
                vec![
                    json!(["item", "value"]),
                    json!(["optionalItem", "value"]),
                    json!(["items", 0, "value"]),
                    json!(["values", 0, 0]),
                    json!(["named", "value"]),
                    json!(["semantic", "value"]),
                ]
            );
            if on_error == ErrorBehavior::Propagate {
                assert_eq!(response["data"], Value::Null);
            } else {
                assert_eq!(
                    response["data"],
                    json!({
                        "item": {"value": null, "score": 4.0}, "optionalItem": {"value": null, "score": 4.0},
                        "items": [{"value": null, "score": 4.0}, {"value": "ok", "score": 4.0}],
                        "values": [[null, 2.0], [3.0]], "named": {"value": null}, "semantic": {"value": null, "score": 4.0}
                    })
                );
            }
        }
    }
}

#[test]
fn on_error_handles_required_roots_wide_assembly_and_conditional_selections() {
    let api = Api {
        fail: true,
        ..Api::default()
    };
    for name in ["Required", "Wide", "ConditionalWide", "Conditional"] {
        for operation in operations(name) {
            for on_error in [ErrorBehavior::Propagate, ErrorBehavior::Null] {
                let response = execute(&operation, &api, on_error, &json!({"show": true}));
                if on_error == ErrorBehavior::Propagate {
                    assert!(response["data"].is_null());
                } else {
                    assert!(response["data"].is_object());
                    if name == "Conditional" {
                        assert_eq!(
                            response["data"],
                            json!({"x": {"value": null, "score": 4.0}})
                        );
                    } else {
                        assert!(
                            response["data"]
                                .as_object()
                                .unwrap()
                                .values()
                                .any(Value::is_null)
                        );
                    }
                }
            }
        }
    }
    for operation in operations("Conditional") {
        assert_eq!(
            execute(
                &operation,
                &api,
                ErrorBehavior::Null,
                &json!({"show": false})
            ),
            json!({"data": {}})
        );
    }
}

#[test]
fn on_error_null_continues_later_mutation_roots() {
    for operation in operations("Change") {
        for on_error in [ErrorBehavior::Propagate, ErrorBehavior::Null] {
            let api = Api {
                fail: true,
                ..Api::default()
            };
            let response = execute(&operation, &api, on_error, &json!({}));
            assert_eq!(response["errors"][0]["path"], json!(["first", "value"]));
            assert_eq!(
                api.second_calls.load(Ordering::Relaxed),
                usize::from(on_error == ErrorBehavior::Null)
            );
            if on_error == ErrorBehavior::Null {
                assert_eq!(
                    response["data"],
                    json!({"first": {"value": null, "score": 4.0}, "second": "second"})
                );
            } else {
                assert!(response["data"].is_null());
            }
        }
    }
}

#[test]
fn on_error_handles_guard_and_argument_errors_but_never_executes_invalid_variables() {
    for on_error in [ErrorBehavior::Propagate, ErrorBehavior::Null] {
        let api = Api {
            deny_value: true,
            ..Api::default()
        };
        for operation in operations("Conditional") {
            let response = execute(&operation, &api, on_error, &json!({"show": true}));
            assert_eq!(response["errors"][0]["path"], json!(["x", "value"]));
            assert_eq!(response["errors"][0]["extensions"]["code"], "forbidden");
            assert_eq!(
                response["data"],
                if on_error == ErrorBehavior::Null {
                    json!({"x": {"value": null, "score": 4.0}})
                } else {
                    Value::Null
                }
            );
        }
        let api = Api::default();
        for operation in operations("BadArgument") {
            let response = execute(&operation, &api, on_error, &json!({"value": null}));
            assert_eq!(response["errors"][0]["path"], json!(["bad"]));
            assert_eq!(
                response["data"],
                if on_error == ErrorBehavior::Null {
                    json!({"bad": null, "required": "ok"})
                } else {
                    Value::Null
                }
            );
            assert_eq!(api.argument_calls.load(Ordering::Relaxed), 0);
        }
        block_on(async {
            for operation in operations("Args") {
                let resources = ResolverContext::empty();
                let context = resources.with_on_error(on_error);
                let mut output = Vec::new();
                let error = operation
                    .run_into(&api, &context, &json!({"value": null}), &mut output)
                    .await
                    .unwrap_err();
                assert!(matches!(error, gqlift::operation::Error::Input { .. }));
                assert_eq!(output, [] as [u8; 0]);
                assert_eq!(api.argument_calls.load(Ordering::Relaxed), 0);
            }
        });
    }
}

#[test]
fn on_error_applies_to_context_factories_and_budgeted_execution() {
    block_on(async {
        let api = Api {
            fail: true,
            ..Api::default()
        };
        for operation in operations("Read") {
            let budget = gqlift::execution::ExecutionBudget::new(
                gqlift::execution::ExecutionLimits::default(),
            );
            let mut output = Vec::new();
            operation
                .run_into_with_context(
                    &api,
                    &json!({}),
                    ExecutionOptions::builder()
                        .budget(&budget)
                        .on_error(ErrorBehavior::Null)
                        .build(),
                    &mut output,
                    |_| Ok(ResolverContext::empty()),
                )
                .await
                .unwrap();
            let response: Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(
                response["data"]["item"],
                json!({"value": null, "score": 4.0})
            );
            let variables = json!({});
            let resources = |_: schema::OperationContext<'_>| Ok(ResolverContext::empty());
            let owned = operation
                .run_with_context(
                    &api,
                    &variables,
                    ExecutionOptions::builder()
                        .on_error(ErrorBehavior::Null)
                        .build(),
                    resources,
                )
                .await
                .unwrap();
            assert_eq!(owned.body, output);
            let encoded = match &operation {
                Resolved::Registered(_) => {
                    schema::operations::read::run_with_context(
                        &api,
                        &variables,
                        ExecutionOptions::builder()
                            .on_error(ErrorBehavior::Null)
                            .build(),
                        resources,
                    )
                    .await
                }
                Resolved::Dynamic(plan) => {
                    schema::dynamic::run_with_context(
                        &api,
                        plan,
                        &variables,
                        ExecutionOptions::builder()
                            .on_error(ErrorBehavior::Null)
                            .build(),
                        resources,
                    )
                    .await
                }
            }
            .unwrap();
            let response: Value = serde_json::from_slice(&encoded.body).unwrap();
            assert_eq!(
                response["data"]["item"],
                json!({"value": null, "score": 4.0})
            );
        }
    });
}

#[test]
fn on_error_subscription_events_retain_the_mode_without_ending_the_source() {
    block_on(async {
        for operation in operations("Watch") {
            for on_error in [ErrorBehavior::Propagate, ErrorBehavior::Null] {
                let mut responses = Vec::new();
                operation
                    .subscribe_with_options(
                        &Api::default(),
                        &json!({}),
                        gqlift::subscription::Options::builder()
                            .on_error(on_error)
                            .build(),
                        || async { Ok(((), ())) },
                        |response| {
                            responses
                                .push(serde_json::from_slice::<Value>(&response.body).unwrap());
                            std::future::ready(std::ops::ControlFlow::Continue(()))
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(responses.len(), 3);
                assert_eq!(responses[0]["errors"][0]["path"], json!(["item", "value"]));
                assert_eq!(responses[1]["errors"][0]["path"], json!(["item"]));
                if on_error == ErrorBehavior::Null {
                    assert_eq!(
                        responses[0]["data"],
                        json!({"item": {"value": null, "score": 4.0}})
                    );
                    assert_eq!(responses[1]["data"], json!({"item": null}));
                } else {
                    assert!(responses[0]["data"].is_null());
                    assert!(responses[1]["data"].is_null());
                }
                assert_eq!(
                    responses[2],
                    json!({"data": {"item": {"value": "ok", "score": 4.0}}})
                );
            }
        }
    });
}

#[tokio::test]
async fn on_error_http_honors_the_client_mode_and_defaults_to_propagate() {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
        routing::get,
    };
    use tower::ServiceExt;
    let resolver = Arc::new(
        Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .build()
            .unwrap(),
    );
    let router = Router::new().route(
        "/graphql",
        get(move |request: gqlift_axum::GraphqlRequest| {
            let resolver = Arc::clone(&resolver);
            async move {
                Box::pin(request.execute(
                    &*resolver,
                    &Api {
                        fail: true,
                        ..Api::default()
                    },
                    &ResolverContext::empty(),
                ))
                .await
            }
        })
        .post(move |request: gqlift_axum::GraphqlRequest| async move {
            let resolver = Resolver::<schema::Definition>::builder()
                .runtime_documents(true)
                .build()
                .unwrap();
            Box::pin(request.execute_with_context(
                &resolver,
                &Api {
                    fail: true,
                    ..Api::default()
                },
                |_| Ok(ResolverContext::empty()),
            ))
            .await
        }),
    );
    for (uri, body, null_mode) in [
        ("/graphql?query=%7Brequired%7D&onError=NULL", None, true),
        ("/graphql?query=%7Brequired%7D", None, false),
        (
            "/graphql",
            Some(json!({"query": "{required}", "onError": "NULL"})),
            true,
        ),
        (
            "/graphql",
            Some(json!({"query": "{required}", "onError": "PROPAGATE"})),
            false,
        ),
    ] {
        let mut request = Request::builder().uri(uri);
        let body = if let Some(body) = body {
            request = request
                .method("POST")
                .header("content-type", "application/json");
            Body::from(body.to_string())
        } else {
            Body::empty()
        };
        let response = router
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        assert!(response.status().is_success());
        let response: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(
            response["data"],
            if null_mode {
                json!({"required": null})
            } else {
                Value::Null
            }
        );
        assert_eq!(response["errors"][0]["path"], json!(["required"]));
    }
}

#[tokio::test]
async fn on_error_sse_forwards_the_mode_for_queries_and_subscriptions() {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
        routing::post,
    };
    use tower::ServiceExt;
    let resolver = Arc::new(
        Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .build()
            .unwrap(),
    );
    let api = Arc::new(Api {
        fail: true,
        ..Api::default()
    });
    let router = Router::new().route(
        "/graphql",
        post(move |request: gqlift_axum::GraphqlSseRequest| {
            let resolver = Arc::clone(&resolver);
            let api = Arc::clone(&api);
            async move { request.execute(resolver, api, || async { Ok(((), ())) }) }
        }),
    );
    for query in ["{required}", "subscription Watch {item{value score}}"] {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/graphql")
                    .header("content-type", "application/json")
                    .header("accept", "text/event-stream")
                    .body(Body::from(
                        json!({"query": query, "onError": "NULL"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = String::from_utf8(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        let responses = body
            .lines()
            .filter_map(|line| {
                line.strip_prefix("data:")
                    .and_then(|data| serde_json::from_str::<Value>(data).ok())
            })
            .filter(Value::is_object)
            .collect::<Vec<_>>();
        assert_eq!(
            responses.len(),
            if query.starts_with("subscription") {
                3
            } else {
                1
            }
        );
        assert!(responses[0]["data"].is_object(), "{body}");
        assert!(responses[0]["errors"].is_array(), "{body}");
    }
}

#[test]
fn operation_runners_agree_on_bytes_metadata_and_budget_enforcement() {
    use gqlift::{
        execution::{ExecutionBudget, ExecutionLimits},
        operation::ExecutionStatus,
    };
    let api = Api::default();
    let context = ResolverContext::empty();
    let vars = json!({});
    let budget = || ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(1).build());
    block_on(async {
        for operation in operations("Read") {
            let owned = operation.run(&api, &context, &vars).await.unwrap();
            let mut output = b"prefix".to_vec();
            let result = operation
                .run_into(&api, &context, &vars, &mut output)
                .await
                .unwrap();
            assert!(output.starts_with(b"prefix"));
            assert_eq!(owned.body, &output[6..]);
            assert_eq!(owned.status, result.status);
            assert_eq!(owned.cache_policy, result.cache_policy);
            assert_eq!(owned.vary, result.vary);

            let limited = operation
                .run(&api, context.with_budget(&budget()), &vars)
                .await
                .unwrap();
            assert_eq!(limited.status, ExecutionStatus::FieldErrors);
            let body: Value = serde_json::from_slice(&limited.body).unwrap();
            assert_eq!(
                body["errors"][0]["extensions"]["resource"],
                "response_bytes"
            );
            if let Resolved::Registered(registered) = operation {
                assert_eq!(
                    registered.run(&api, &context, &vars).await.unwrap().body,
                    owned.body
                );
                assert_eq!(
                    registered
                        .run(&api, context.with_budget(&budget()), &vars)
                        .await
                        .unwrap()
                        .body,
                    limited.body
                );
            }
        }
        for operation in operations("Watch") {
            assert!(matches!(
                operation.run(&api, &context, &vars).await,
                Err(gqlift::operation::Error::SubscriptionRequiresStream)
            ));
        }
    });
}

#[test]
fn execution_options_are_local_and_apply_through_factory_encoding() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    let api = Api {
        fail: true,
        ..Api::default()
    };
    let context = ResolverContext::empty();
    let variables = json!({});
    block_on(async {
        for operation in operations("Read") {
            let budget = ExecutionBudget::new(ExecutionLimits::default());
            let options = ExecutionOptions::builder()
                .on_error(ErrorBehavior::Null)
                .budget(&budget)
                .build();
            let response = operation
                .run(&api, context.with_options(options), &variables)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(body["data"]["item"], json!({"value":null,"score":4.0}));
            let stats = budget.stats();
            assert!(stats.resolver_calls > 0);
            assert_eq!(stats.response_bytes, response.body.len());

            let plain = operation.run(&api, &context, &variables).await.unwrap();
            let body: Value = serde_json::from_slice(&plain.body).unwrap();
            assert!(body["data"]["item"].is_null());
            assert_eq!(budget.stats(), stats);

            let tight =
                ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(1).build());
            let response = operation
                .run_with_context(
                    &api,
                    &variables,
                    ExecutionOptions::builder().budget(&tight).build(),
                    |_| Err(ResolverError::from_code("denied")),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status,
                gqlift::operation::ExecutionStatus::RequestError
            );
            let body: Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(
                body["errors"][0]["extensions"]["resource"],
                "response_bytes"
            );
            assert!(tight.stats().stopped);
            assert_eq!(tight.stats().resolver_calls, 0);
        }
    });
}
