//! Operation and async field guards on registered and interpreted operations.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "In-memory guards and resolvers."
)]

use futures::executor::block_on;
use gqlift::{ResolverContext, ResolverError, operation::ExecutionStatus};
use serde_json::{Value, json};
use std::{future::ready, ops::ControlFlow, sync::Mutex};

mod schema {
    gqlift::include_schema!("operation-guards.rs");
}
#[path = "support/execution.rs"]
mod execution;

const DOCUMENT: &str = include_str!("../operation-guard-queries.graphql");

#[derive(Default)]
struct Api(Mutex<Vec<&'static str>>);

impl Api {
    fn record(&self, step: &'static str) {
        self.0.lock().unwrap().push(step);
    }
    fn count(&self, step: &str) -> usize {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|s| **s == step)
            .count()
    }
    fn run(&self, interpreted: bool, name: &str, vars: &Value) -> Value {
        let bytes = block_on(execution::run::<schema::Definition, _>(
            self,
            ResolverContext::borrowed(&true, &()),
            interpreted,
            DOCUMENT,
            name,
            vars,
        ))
        .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }
}

impl schema::Schema for Api {
    type Request = bool;
    type Loaders = ();

    fn authorize_operation(
        &self,
        cx: schema::OperationAuthorizationContext<'_, Self>,
    ) -> gqlift::Result<()> {
        self.record("operation");
        if !*cx.request || cx.operation.directives().deny.is_some() {
            return Err(ResolverError::new("Operation denied", "denied"));
        }
        if cx.operation.name() == Some("Check") {
            assert!(
                cx.operation
                    .variable("blocked")
                    .unwrap()
                    .directives()
                    .classified
                    .is_some()
            );
        }
        cx.response.vary("Accept-Language")?;
        Ok(())
    }

    fn authorize_field(
        &self,
        _: &bool,
        _: &'static schema::FieldInfo,
        _: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        self.record("static");
        Ok(())
    }

    async fn authorize_field_async(
        &self,
        cx: schema::AuthorizationContext<'_, Self>,
    ) -> gqlift::Result<()> {
        self.record("async");
        assert!(cx.operation.name().is_some());
        if cx.selections().any(|s| s.directives().deny.is_some()) {
            if cx.operation.name() == Some("Check") {
                assert_eq!(cx.selections().len(), 2);
            }
            return Err(ResolverError::new("Field denied", "denied"));
        }
        if cx.selections().any(|s| s.directives().audit.is_some()) {
            self.record("audit");
        }
        Ok(())
    }
}

impl schema::Models for Api {
    type Item = ();
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_value<'a>(
        &'a self,
        _: schema::objects::query::context::Value<'a, Self>,
    ) -> gqlift::Result<Option<i32>> {
        self.record("resolver");
        Ok(Some(1))
    }
    async fn resolve_items<'a>(
        &'a self,
        _: schema::objects::query::context::Items<'a, Self>,
    ) -> gqlift::Result<Vec<()>> {
        Ok(vec![(), ()])
    }
}
impl schema::objects::item::Resolvers for Api {
    async fn resolve_value<'a>(
        &'a self,
        _: schema::objects::item::context::Value<'a, Self>,
    ) -> gqlift::Result<Option<i32>> {
        Ok(Some(2))
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_write<'a>(
        &'a self,
        _: schema::objects::mutation::context::Write<'a, Self>,
    ) -> gqlift::Result<i32> {
        panic!("operation denial must precede mutation side effects")
    }
}
impl schema::objects::subscription::Resolvers for Api {
    async fn subscribe_event<'a>(
        &'a self,
        _: schema::objects::subscription::context::Event<'a, Self>,
        (): &(),
    ) -> gqlift::Result<gqlift::subscription::Source<'a, i32>> {
        self.record("source");
        Ok(Box::pin(futures::stream::iter([
            gqlift::subscription::SourceEvent::Event(Ok(3)),
        ])))
    }
}

#[test]
fn operation_denial_precedes_all_field_work() {
    for interpreted in [false, true] {
        for name in ["Rejected", "Denied"] {
            let api = Api::default();
            let value = api.run(interpreted, name, &json!({}));
            assert_eq!(value["errors"][0]["message"], "Operation denied");
            assert!(value.get("data").is_none());
            assert_eq!(*api.0.lock().unwrap(), ["operation"]);
        }
    }
}

#[test]
fn async_guard_observes_aliases_and_active_merged_fields() {
    for interpreted in [false, true] {
        for blocked in [true, false] {
            let api = Api::default();
            let value = api.run(interpreted, "Check", &json!({"blocked":blocked}));
            assert_eq!(value["data"]["ok"], 1);
            assert_eq!(value["data"]["kind"], "Query");
            assert_eq!(api.count("operation"), 1);
            assert_eq!(api.count("audit"), 1);
            assert_eq!(api.count("resolver"), if blocked { 1 } else { 2 });
            if blocked {
                assert_eq!(value["errors"][0]["path"], json!(["merged"]));
                assert_eq!(value["data"]["merged"], Value::Null);
            } else {
                assert_eq!(value["data"]["merged"], 1);
                assert!(value.get("errors").is_none());
            }
        }
        let api = Api::default();
        let value = api.run(interpreted, "Flat", &json!({}));
        for row in value["data"]["items"].as_array().unwrap() {
            assert_eq!(row["ok"], 2);
            assert_eq!(row["denied"], Value::Null);
        }
        assert_eq!(value["errors"].as_array().unwrap().len(), 2);
        assert!(api.count("audit") > 0);
    }
}

#[test]
fn subscription_setup_and_each_fresh_request_pass_through_policy() {
    for interpreted in [false, true] {
        for allowed in [true, false] {
            let api = Api::default();
            let mut setup = true;
            let resources = || ready(Ok((std::mem::take(&mut setup) || allowed, ())));
            let mut statuses = Vec::new();
            let send = |response: gqlift::subscription::EncodedResponse| {
                statuses.push(response.status);
                ready(ControlFlow::Continue(()))
            };
            if interpreted {
                let plan = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
                    .unwrap()
                    .prepare(DOCUMENT, Some("Listen"))
                    .unwrap();
                block_on(schema::dynamic::stream(
                    &api,
                    &plan,
                    &json!({}),
                    resources,
                    send,
                ))
                .unwrap();
            } else {
                block_on(schema::operations::listen::stream(
                    &api,
                    &json!({}),
                    resources,
                    send,
                ))
                .unwrap();
            }
            let mut expected = vec![
                "operation",
                "static",
                "async",
                "audit",
                "source",
                "operation",
            ];
            if allowed {
                expected.extend(["static", "async", "audit"]);
            }
            assert_eq!(*api.0.lock().unwrap(), expected);
            assert_eq!(
                statuses,
                [if allowed {
                    ExecutionStatus::Success
                } else {
                    ExecutionStatus::RequestError
                }]
            );
        }
    }
}

mod guards_only {
    use super::*;

    mod schema {
        gqlift::include_schema!("guards-only.rs");
    }

    struct Policy;

    impl schema::Schema for Policy {
        type Request = usize;
        type Loaders = ();

        fn authorize_operation(
            &self,
            cx: schema::OperationAuthorizationContext<'_, Self>,
        ) -> gqlift::Result<()> {
            assert_eq!(cx.operation.name(), Some("Read"));
            assert!(cx.operation.variable("show").is_some());
            assert!(cx.operation.directives().is_empty());
            Ok(())
        }
    }

    impl schema::objects::query::Resolvers for Policy {
        async fn resolve_value<'a>(
            &'a self,
            cx: schema::objects::query::context::Value<'a, Self>,
        ) -> gqlift::Result<Option<i32>> {
            assert_eq!(cx.selections().len(), *cx.request);
            Ok(Some(1))
        }
    }

    #[test]
    fn guards_preserve_directive_rejection_and_active_counts() {
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        for document in [
            "query Read @tag { value }",
            "query Read { value @tag }",
            "query Read($show: Boolean! @tag) { value @include(if: $show) }",
        ] {
            assert!(interpreter.prepare(document, Some("Read")).is_err());
        }
        for interpreted in [false, true] {
            for show in [false, true] {
                let count = 1 + usize::from(show);
                let body = block_on(execution::run::<schema::Definition, _>(
                    &Policy,
                    ResolverContext::borrowed(&count, &()),
                    interpreted,
                    include_str!("../guards-only-operations.graphql"),
                    "Read",
                    &json!({"show":show}),
                ))
                .unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&body).unwrap(),
                    json!({"data":{"value":1}})
                );
            }
        }
    }
}
