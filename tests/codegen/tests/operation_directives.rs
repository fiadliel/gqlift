//! Operation directive binding and resolver visibility across execution paths.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Exercise generated contracts."
)]

use std::{
    borrow::Cow,
    marker::PhantomData,
    sync::atomic::{AtomicUsize, Ordering},
};

use futures::executor::block_on;
use gqlift::ResolverContext;
use serde_json::json;

mod schema {
    gqlift::include_schema!("operation-directives.rs");
}
#[path = "support/execution.rs"]
mod execution;
#[path = "support/providers.rs"]
mod providers;
#[path = "support/response.rs"]
mod response;

/// A custom directive scalar with an invariant value lifetime.
pub struct Label;
/// Parsed custom scalar data retained by the prepared operation.
#[derive(Clone, Debug)]
pub struct LabelValue<'a> {
    value: Cow<'a, str>,
    invariant: PhantomData<fn(&'a ()) -> &'a ()>,
}
impl gqlift::scalar::Scalar for Label {
    type Value<'a> = LabelValue<'a>;
    fn parse(value: gqlift::scalar::Value<'_>) -> Result<Self::Value<'_>, gqlift::scalar::Error> {
        match value {
            gqlift::scalar::Value::String(value) => Ok(LabelValue {
                value,
                invariant: PhantomData,
            }),
            value => Err(gqlift::scalar::Error::Type {
                expected: gqlift::scalar::Kind::String,
                actual: value.kind(),
            }),
        }
    }
    fn serialize(
        value: Self::Value<'_>,
    ) -> Result<gqlift::scalar::Value<'_>, gqlift::scalar::Error> {
        Ok(gqlift::scalar::Value::String(value.value))
    }
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        LabelValue {
            value: Cow::Borrowed(&value.value),
            invariant: PhantomData,
        }
    }
}
impl gqlift::contract::ScalarContract for Label {
    fn json_input() -> serde_json::Value {
        json!({"type":"string"})
    }
    fn json_output() -> serde_json::Value {
        Self::json_input()
    }
}

struct Api;
impl schema::Schema for Api {
    type Request = AtomicUsize;
    type Loaders = ();
}

impl schema::Models for Api {
    type Row = ();
}
fn describe(operation: schema::OperationContext<'_>) -> String {
    let directives = operation.directives();
    let ordered = directives
        .iter()
        .map(|application| application.directive.name())
        .collect::<Vec<_>>()
        .join(",");
    let tags = directives
        .tag
        .iter()
        .map(|tag| tag.value.as_ref())
        .collect::<Vec<_>>()
        .join(",");
    let level = directives
        .consistency
        .map_or("none", |value| value.level.as_str());
    let label = directives
        .label
        .map_or("none", |value| value.value.value.as_ref());
    if let Some(options) = directives.options {
        assert_eq!(options.value.tags, ["one", "two"]);
    }
    format!(
        "{}:{level}:{tags}:{label}:{ordered}",
        operation.name().unwrap_or("anonymous")
    )
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_render<'a>(
        &'a self,
        cx: schema::objects::query::context::Render<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        let tag = cx
            .operation
            .directives()
            .tag
            .iter()
            .next()
            .unwrap()
            .value
            .as_ref();
        Ok(Some(
            format!(
                "{tag}:{}:{}:{}",
                cx.args.gate,
                cx.args.value,
                cx.args.options.tags.join(",")
            )
            .into(),
        ))
    }

    async fn resolve_row<'a>(
        &'a self,
        _: schema::objects::query::context::Row<'a, Self>,
    ) -> gqlift::Result<()> {
        Ok(())
    }
    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::query::context::Echo<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.fetch_add(1, Ordering::SeqCst);
        assert!(cx.directives()?.is_empty());
        if matches!(
            cx.operation.name(),
            Some("Selections" | "LiteralField" | "Unannotated")
        ) {
            return Ok(cx
                .selections()
                .map(|selection| {
                    let directives = selection.directives();
                    if let Some(marker) = directives.marker {
                        assert_eq!(marker.text, "fallback");
                        assert_eq!(
                            directives
                                .iter()
                                .map(|a| a.directive.name())
                                .collect::<Vec<_>>(),
                            ["tag", "marker", "tag"]
                        );
                    }
                    directives
                        .tag
                        .iter()
                        .map(|tag| tag.value.as_ref())
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .collect::<Vec<_>>()
                .join("|")
                .into());
        }
        Ok(describe(cx.operation).into())
    }
}
impl schema::objects::row::Resolvers for Api {
    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::row::context::Echo<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let selection = cx.selections().next().unwrap().directives();
        match cx.operation.name() {
            Some("Rows") => {
                assert_eq!(cx.selections().len(), 1);
                assert!(
                    cx.operation
                        .variable("value")
                        .unwrap()
                        .directives()
                        .secret
                        .is_some()
                );
                assert_eq!(selection.label.unwrap().value.value, "watch");
            }
            Some("Selections") => assert_eq!(selection.tag.iter().next().unwrap().value, "nested"),
            _ => assert!(selection.is_empty()),
        }
        Ok(describe(cx.operation).into())
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::mutation::context::Echo<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(describe(cx.operation).into())
    }
}
impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_rows<'a>(
        &'a self,
        cx: schema::objects::subscription::context::Rows<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, ()>> {
        assert_eq!(
            cx.selections()
                .next()
                .unwrap()
                .directives()
                .tag
                .iter()
                .next()
                .unwrap()
                .value,
            "source"
        );
        assert_eq!(
            cx.operation.directives().label.unwrap().value.value,
            "watch"
        );
        Ok(Box::pin(futures::stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(())),
            gqlift::subscription::SourceEvent::Event(Ok(())),
        ])))
    }
    async fn subscribe_echo<'a>(
        &'a self,
        cx: schema::objects::subscription::context::Echo<'a, Self>,
        (): &Self::Loaders,
    ) -> gqlift::Result<gqlift::subscription::Source<'a, Cow<'a, str>>> {
        Ok(Box::pin(futures::stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(describe(cx.operation).into())),
        ])))
    }
}

#[test]
fn registered_and_interpreted_directives_share_defaults_variables_and_order() {
    for interpreted in [false, true] {
        for (name, vars, expected) in [
            (
                "Read",
                json!({}),
                "Read:STRONG:first,variable:none:tag,consistency,tag,options",
            ),
            (
                "Read",
                json!({"level":"EVENTUAL","tag":"other"}),
                "Read:EVENTUAL:first,other:none:tag,consistency,tag,options",
            ),
            ("Defaults", json!({}), "Defaults:EVENTUAL::none:consistency"),
            ("Plain", json!({}), "Plain:none::none:"),
            (
                "Write",
                json!({}),
                "Write:STRONG:write:none:tag,consistency",
            ),
            (
                "Borrowed",
                json!({"value":"borrowed"}),
                "Borrowed:none::borrowed:label",
            ),
        ] {
            let request = AtomicUsize::new(0);
            let output = block_on(execution::run::<schema::Definition, _>(
                &Api,
                ResolverContext::borrowed(&request, &()),
                interpreted,
                include_str!("../operation-directive-operations.graphql"),
                name,
                &vars,
            ))
            .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(value, json!({"data":{"echo":expected}}));
        }
    }
}

#[test]
fn shared_variable_survives_directives_argument_errors_and_conditional_aliases() {
    // The first active spread determines order. Selecting both still binds and
    // executes one field. An earlier argument failure must leave later uses intact.
    for (early, skip_late, gated) in [
        (false, true, &["first"][..]),
        (false, false, &["first", "spread"]),
        (true, true, &["spread", "first"]),
        (true, false, &["spread", "first"]),
    ] {
        for show in [false, true] {
            for gate in [None, Some(json!(null)), Some(json!(2))] {
                let mut vars =
                    json!({"value":"x", "early":early, "skipLate":skip_late, "show":show});
                if let Some(value) = gate {
                    vars["gate"] = value;
                }
                check_shared_argument(&vars, gated, show);
            }
        }
    }
}

fn check_shared_argument(vars: &serde_json::Value, gated: &[&str], show: bool) {
    let mut expected = json!({"data":{"middle":"x:1:x:middle,x"}});
    if show {
        expected["data"]["last"] = json!("x:1:x:x,x");
    }
    let mut errors = Vec::new();
    for &alias in gated {
        if vars.get("gate").is_some_and(serde_json::Value::is_null) {
            expected["data"][alias] = json!(null);
            errors.push(json!({
                "message":"A non-null input cannot accept null.",
                "path":[alias], "extensions":{"code":"input_non_null"}
            }));
        } else {
            let gate = vars["gate"].as_i64().unwrap_or(1);
            let tags = if alias == "first" { "x" } else { "x,spread" };
            expected["data"][alias] = json!(format!("x:{gate}:x:{tags}"));
        }
    }
    let calls = 1 + usize::from(show) + gated.len() - errors.len();
    if !errors.is_empty() {
        expected["errors"] = json!(errors);
    }

    // Force JSON readers to decode an owned string even for this short value.
    let text = vars.to_string().replace(r#""x""#, r#""\u0078""#);
    for provider in providers::Providers::parse(&text).all() {
        let [registered, interpreted] = [false, true].map(|dynamic| {
            let request = AtomicUsize::new(0);
            let output = block_on(execution::run::<schema::Definition, _>(
                &Api,
                ResolverContext::borrowed(&request, &()),
                dynamic,
                include_str!("../operation-directive-operations.graphql"),
                "SharedArgument",
                provider,
            ))
            .unwrap();
            assert_eq!(
                request.load(Ordering::Relaxed),
                calls,
                "dynamic={dynamic}, vars={vars}"
            );
            output
        });
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&registered).unwrap(),
            expected,
            "vars={vars}"
        );
        response::assert_equivalent(&registered, &interpreted);
    }
}

#[test]
fn directive_errors_reject_the_request_before_resolvers() {
    for (name, vars, expected_path) in [
        (
            "Read",
            json!({"level":null}),
            ["Read", "@consistency", "level"],
        ),
        ("Invalid", json!({}), ["Invalid", "@positive", "value"]),
        (
            "InvalidField",
            json!({"skip":false}),
            ["InvalidField", "@positive", "value"],
        ),
        (
            "InvalidVariable",
            json!({}),
            ["InvalidVariable", "@positive", "value"],
        ),
    ] {
        let mut errors = Vec::new();
        for interpreted in [false, true] {
            let request = AtomicUsize::new(0);
            let result = block_on(execution::run::<schema::Definition, _>(
                &Api,
                ResolverContext::borrowed(&request, &()),
                interpreted,
                include_str!("../operation-directive-operations.graphql"),
                name,
                &vars,
            ));
            let error = result.unwrap_err();
            assert_eq!(error.path(), expected_path);
            errors.push((error.code(), error.path().to_vec()));
            assert_eq!(request.load(Ordering::SeqCst), 0);
        }
        assert_eq!(errors[0], errors[1]);
    }
}

#[test]
fn native_binding_exposes_prepared_operation_directives() {
    assert_eq!(
        std::mem::size_of::<schema::OperationContext<'_>>(),
        std::mem::size_of::<usize>()
    );
    let inputs =
        schema::operations::read::bind(schema::operations::read::Variables::builder().build())
            .unwrap();
    assert_eq!(
        describe(inputs.operation()),
        "Read:STRONG:first,variable:none:tag,consistency,tag,options"
    );
}

#[test]
fn optional_directive_arguments_preserve_omission_null_and_defaults() {
    for variables in [json!({}), json!({"value":null}), json!({"value":"present"})] {
        let check = |operation: schema::OperationContext<'_>| {
            let directive = operation.directives().optional.unwrap();
            assert_eq!(directive.with_default.as_deref(), Some("default"));
            match variables.get("value") {
                None => assert!(matches!(directive.value, gqlift::input::Input::Missing)),
                Some(serde_json::Value::Null) => {
                    assert!(matches!(directive.value, gqlift::input::Input::Null));
                }
                Some(value) => match &directive.value {
                    gqlift::input::Input::Value(actual) => {
                        assert_eq!(actual.as_ref(), value.as_str().unwrap());
                    }
                    other => panic!("expected supplied argument, got {other:?}"),
                },
            }
        };
        let inputs = schema::operations::optional::decode(&variables).unwrap();
        check(inputs.operation());
        let compiler = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        let plan = compiler
            .prepare(
                include_str!("../operation-directive-operations.graphql"),
                Some("Optional"),
            )
            .unwrap();
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        check(inputs.operation());
    }
}

#[tokio::test]
async fn rest_http_factory_observes_route_policy_and_coerced_directives() {
    use tower::ServiceExt;
    let router = axum::Router::new().route(
        "/read",
        axum::routing::post(|request: gqlift_axum::EndpointRequest| async move {
            let endpoint =
                gqlift_openapi::Endpoint::<schema::operations::read::Op>::new("/read", &[])
                    .unwrap();
            request
                .execute_with_context(&endpoint, &Api, |operation| {
                    assert_eq!(request.parts().method, axum::http::Method::POST);
                    assert_eq!(
                        operation.directives().consistency.unwrap().level,
                        schema::enums::Consistency::Strong
                    );
                    Ok(ResolverContext::new(AtomicUsize::new(0), ()))
                })
                .await
        }),
    );
    let request = axum::http::Request::builder()
        .method("POST")
        .uri("/read")
        .header("content-type", "application/json")
        .body(axum::body::Body::from("{}"))
        .unwrap();
    let output = router.oneshot(request).await.unwrap();
    assert_eq!(output.status(), axum::http::StatusCode::OK);
}

#[test]
fn context_factory_runs_after_coercion_and_observes_resolver_values() {
    for interpreted in [false, true] {
        let factory_calls = AtomicUsize::new(0);
        let vars = json!({});
        let context = |operation: schema::OperationContext<'_>| {
            assert_eq!(
                describe(operation),
                "Read:STRONG:first,variable:none:tag,consistency,tag,options"
            );
            factory_calls.fetch_add(1, Ordering::SeqCst);
            Ok(ResolverContext::new(AtomicUsize::new(0), ()))
        };
        let output = if interpreted {
            let compiler =
                gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = compiler
                .prepare(
                    include_str!("../operation-directive-operations.graphql"),
                    Some("Read"),
                )
                .unwrap();
            block_on(schema::dynamic::run_with_context(
                &Api,
                &plan,
                &vars,
                gqlift::execution::ExecutionOptions::default(),
                context,
            ))
            .unwrap()
        } else {
            block_on(schema::operations::read::run_with_context(
                &Api,
                &vars,
                gqlift::execution::ExecutionOptions::default(),
                context,
            ))
            .unwrap()
        };
        assert_eq!(factory_calls.load(Ordering::SeqCst), 1);
        let value: serde_json::Value = serde_json::from_slice(&output.body).unwrap();
        assert_eq!(
            value["data"]["echo"],
            "Read:STRONG:first,variable:none:tag,consistency,tag,options"
        );
    }
    let result = block_on(schema::operations::invalid::run_with_context(
        &Api,
        &json!({}),
        gqlift::execution::ExecutionOptions::default(),
        |_| panic!("invalid directive must reject before factory"),
    ));
    assert!(result.is_err());
    let rejected = block_on(schema::operations::read::run_with_context(
        &Api,
        &json!({}),
        gqlift::execution::ExecutionOptions::default(),
        |_| Err(gqlift::ResolverError::from_code("context_denied")),
    ))
    .unwrap();
    assert_eq!(
        rejected.status,
        gqlift::operation::ExecutionStatus::RequestError
    );
    assert_eq!(rejected.cache_policy, gqlift::CachePolicy::NoStore);
}

#[test]
fn rest_and_mcp_factories_receive_typed_operation_directives() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits, ExecutionOptions};
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    let endpoint =
        gqlift_openapi::Endpoint::<schema::operations::read::Op>::new("/read", &[]).unwrap();
    let output = block_on(
        endpoint
            .run_with_context(&Api, |operation| {
                assert_eq!(
                    operation.directives().consistency.unwrap().level,
                    schema::enums::Consistency::Strong
                );
                Ok(ResolverContext::new(AtomicUsize::new(0), ()))
            })
            .options(ExecutionOptions::builder().budget(&budget).build())
            .call(),
    )
    .unwrap();
    assert!(budget.stats().resolver_calls > 0);
    assert_eq!(budget.stats().response_bytes, output.body.len());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.body).unwrap()["echo"],
        "Read:STRONG:first,variable:none:tag,consistency,tag,options"
    );
    let mut server = gqlift_mcp::McpServer::builder("directives", "1")
        .tool_with_context(
            gqlift_mcp::Tool::<schema::operations::read::Op>::new(),
            |_, operation| {
                assert_eq!(operation.directives().tag.len(), 2);
                Ok(ResolverContext::new(AtomicUsize::new(0), ()))
            },
        )
        .unwrap()
        .build();
    assert!(matches!(
        server.register(gqlift_mcp::Tool::<schema::operations::read::Op>::new()),
        Err(gqlift_mcp::Error::DuplicateTool { .. })
    ));
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let denied = ExecutionBudget::new(ExecutionLimits::builder().max_resolver_calls(0).build());
    assert!(
        block_on(server.call_tool("Read", &json!({}), &Api, context.with_budget(&denied))).is_err()
    );
    assert!(denied.stats().stopped);
    let output = block_on(server.call_tool("Read", &json!({}), &Api, &context)).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.body).unwrap()["echo"],
        "Read:STRONG:first,variable:none:tag,consistency,tag,options"
    );
}

#[tokio::test]
async fn graphql_factory_receives_selected_operation_and_http_metadata() {
    use axum::extract::FromRequest;
    use gqlift::operation::Registered;
    let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    for query in [
        json!({"query":schema::registered::Operation::by_name("Read").unwrap().document(), "operationName":"Read"}),
        json!({"query":"query Runtime @tag(value: \"runtime\") { echo }"}),
    ] {
        let request = axum::http::Request::builder()
            .method("POST")
            .header("content-type", "application/json")
            .header("x-tenant", "demo")
            .body(axum::body::Body::from(query.to_string()))
            .unwrap();
        let request = gqlift_axum::GraphqlRequest::from_request(request, &())
            .await
            .unwrap();
        let response = request
            .execute_with_context(&resolver, &Api, |operation| {
                assert_eq!(request.parts().headers["x-tenant"], "demo");
                assert!(!operation.directives().tag.is_empty());
                Ok(ResolverContext::new(AtomicUsize::new(0), ()))
            })
            .await
            .into_inner();
        assert!(
            response.status.is_success(),
            "{}",
            String::from_utf8_lossy(&response.body)
        );
    }
}

#[test]
fn nested_resolvers_and_subscription_events_retain_operation_directives() {
    for interpreted in [false, true] {
        let request = AtomicUsize::new(0);
        let output = block_on(execution::run::<schema::Definition, _>(
            &Api,
            ResolverContext::borrowed(&request, &()),
            interpreted,
            include_str!("../operation-directive-operations.graphql"),
            "Nested",
            &json!({}),
        ))
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
            json!({"data":{"row":{"echo":"Nested:none:nested:none:tag"}}})
        );
        let responses = std::sync::Mutex::new(Vec::new());
        let resources = |operation: schema::OperationContext<'_>| {
            assert_eq!(operation.directives().label.unwrap().value.value, "watch");
            async { Ok((AtomicUsize::new(0), ())) }
        };
        let send = |response: gqlift::subscription::EncodedResponse| {
            responses
                .lock()
                .unwrap()
                .push(serde_json::from_slice::<serde_json::Value>(&response.body).unwrap());
            async { std::ops::ControlFlow::Continue(()) }
        };
        if interpreted {
            let compiler =
                gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = compiler
                .prepare(
                    include_str!("../operation-directive-operations.graphql"),
                    Some("Rows"),
                )
                .unwrap();
            block_on(schema::dynamic::stream_with_context(
                &Api,
                &plan,
                &json!({}),
                gqlift::subscription::Options::default(),
                resources,
                send,
            ))
            .unwrap();
        } else {
            block_on(schema::operations::rows::stream_with_context(
                &Api,
                &json!({}),
                gqlift::subscription::Options::default(),
                resources,
                send,
            ))
            .unwrap();
        }
        let expected = json!({"data":{"rows":{"echo":"Rows:none:event:watch:label,tag"}}});
        assert_eq!(*responses.lock().unwrap(), [expected.clone(), expected]);
    }
}

#[test]
fn header_binding_reaches_context_factory_and_output_vary() {
    let endpoint = gqlift_openapi::Endpoint::<schema::operations::read::Op>::new(
        "/read",
        &[gqlift_openapi::Binding::Header {
            variable: "level",
            name: "X-Level",
        }],
    )
    .unwrap();
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-level", "EVENTUAL".parse().unwrap());
    let output = block_on(
        endpoint
            .run_with_context(&Api, |operation| {
                assert_eq!(
                    operation.directives().consistency.unwrap().level,
                    schema::enums::Consistency::Eventual
                );
                Ok(ResolverContext::new(AtomicUsize::new(0), ()))
            })
            .headers(&headers)
            .call(),
    )
    .unwrap();
    assert_eq!(output.vary.iter().collect::<Vec<_>>(), ["x-level"]);
}

#[test]
fn operation_selection_accepts_mixed_generated_identifiers() {
    use gqlift::operation::{Kind, Registered};
    use gqlift_server::{OperationRequest, Resolved, Resolver};
    use schema::operations::{read, watch, write};
    let resolver = Resolver::<schema::Definition>::builder()
        .registered_operations([watch::OPERATION, write::OPERATION, read::OPERATION])
        .build()
        .unwrap();
    for (name, kind, expected) in [
        ("Read", Kind::Query, read::OPERATION),
        ("Write", Kind::Mutation, write::OPERATION),
        ("Watch", Kind::Subscription, watch::OPERATION),
    ] {
        assert_eq!(expected.name(), name);
        assert_eq!(expected.kind(), kind);
        for request in [
            OperationRequest {
                document: gqlift_server::Document::Id(expected.document_id()),
                operation_name: None,
            },
            OperationRequest {
                document: gqlift_server::Document::Text(expected.document()),
                operation_name: Some(name),
            },
        ] {
            std::assert_matches!(resolver.resolve(request), Ok(Resolved::Registered(actual)) if actual == expected);
        }
    }
}

#[test]
fn active_field_occurrences_and_variable_annotations() {
    for interpreted in [false, true] {
        for (early, late, expected) in [
            (true, true, "spread|default,second|"),
            (true, false, "spread|default,second|"),
            (false, true, "default,second||spread"),
            (false, false, "default,second|"),
        ] {
            let vars = json!({"early":early, "late":late});
            let request = AtomicUsize::new(0);
            let output = block_on(execution::run::<schema::Definition, _>(
                &Api,
                ResolverContext::borrowed(&request, &()),
                interpreted,
                include_str!("../operation-directive-operations.graphql"),
                "Selections",
                &vars,
            ))
            .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&output).unwrap();
            assert_eq!(value["data"]["echo"], expected);
            assert_eq!(value["data"]["other"], "other");
            assert_eq!(request.load(Ordering::SeqCst), 2);
            let check = |operation: schema::OperationContext<'_>| {
                assert_eq!(
                    operation
                        .variables()
                        .map(schema::directives::VariableDefinition::name)
                        .collect::<Vec<_>>(),
                    ["tag", "early", "late"]
                );
                let d = operation.variable("tag").unwrap().directives();
                assert!(d.secret.is_some());
                assert_eq!(d.tag.iter().next().unwrap().value, "variable");
                assert!(operation.variable("late").unwrap().directives().is_empty());
                assert!(operation.variable("unknown").is_none());
                assert!(operation.directives().is_empty());
            };
            if interpreted {
                let plan = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
                    .unwrap()
                    .prepare(
                        include_str!("../operation-directive-operations.graphql"),
                        Some("Selections"),
                    )
                    .unwrap();
                check(schema::dynamic::decode(&plan, &vars).unwrap().operation());
            } else {
                check(
                    schema::operations::selections::decode(&vars)
                        .unwrap()
                        .operation(),
                );
            }
        }
        for (name, vars, expected) in [
            ("InvalidField", json!({"skip":true}), json!({"data":{}})),
            (
                "Unannotated",
                json!({"show": true}),
                json!({"data":{"echo":"|"}}),
            ),
            (
                "Unannotated",
                json!({"show": false}),
                json!({"data":{"echo":""}}),
            ),
            (
                "LiteralField",
                json!({}),
                json!({"data":{"echo":"literal"}}),
            ),
        ] {
            let output = block_on(execution::run::<schema::Definition, _>(
                &Api,
                ResolverContext::borrowed(&AtomicUsize::new(0), &()),
                interpreted,
                include_str!("../operation-directive-operations.graphql"),
                name,
                &vars,
            ))
            .unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
                expected
            );
        }
    }
}
