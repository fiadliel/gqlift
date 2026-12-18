//! Query roots in mutation payloads use the ordinary object execution paths.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Fixture resolvers model asynchronous backends."
)]

use std::sync::{
    Mutex,
    atomic::{AtomicI32, Ordering},
};

use futures::executor::block_on;
use gqlift::ResolverContext;
use gqlift_loader::{Loader, Source, SourceRows};
use serde_json::{Value, json};

#[path = "support/response.rs"]
mod response;

mod enabled {
    gqlift::include_schema!("query-root.rs");
}
mod disabled {
    gqlift::include_schema!("query-root-disabled.rs");
}
mod registered_only {
    gqlift::include_schema!("query-root-registered.rs");
}

const OPERATIONS: &str = concat!(
    include_str!("../query-root-operations.graphql"),
    include_str!("../query-root-task-operations.graphql"),
);
const INTROSPECTION: &str = include_str!("../query-root-introspection-operations.graphql");

#[derive(Default)]
struct State {
    value: AtomicI32,
    events: Mutex<Vec<String>>,
    deny_introspection: bool,
}

struct Records;
impl Source for Records {
    type Error = gqlift::ResolverError;
    type Context = State;
    type Key = ();
    type Value = i32;

    async fn fetch(&self, state: &State, keys: &[()]) -> SourceRows<(), i32, Self::Error> {
        let value = state.value.load(Ordering::Relaxed);
        state.events.lock().unwrap().push(format!("read:{value}"));
        Ok(keys.iter().map(|&key| (key, Ok(value))).collect())
    }
}

fn write(state: &State, loads: &Loader<Records>, value: i32) {
    state.value.store(value, Ordering::Relaxed);
    state.events.lock().unwrap().push(format!("write:{value}"));
    loads.invalidate(&());
}

struct Api;
macro_rules! impl_api {
    ($schema:ident) => {
        impl $schema::Schema for Api {
            type Request = State;
            type Loaders = Loader<Records>;

            fn allow_introspection(&self, request: &State) -> bool {
                !request.deny_introspection
            }
        }

        impl $schema::Models for Api {
            type Payload = ();
        }

        impl $schema::objects::root::Resolvers for Api {
            async fn resolve_value<'a>(
                &'a self,
                cx: $schema::objects::root::context::Value<'a, Self>,
            ) -> gqlift::Result<i32> {
                Ok(*cx.loaders.load(()).await? + cx.args.offset)
            }
            async fn resolve_current<'a>(
                &'a self,
                cx: $schema::objects::root::context::Current<'a, Self>,
            ) -> gqlift::Result<i32> {
                Ok(cx.request.value.load(Ordering::Relaxed))
            }
            async fn resolve_again<'a>(
                &'a self,
                _: $schema::objects::root::context::Again<'a, Self>,
            ) -> gqlift::Result<()> {
                Ok(())
            }
            async fn resolve_payload<'a>(
                &'a self,
                _: $schema::objects::root::context::Payload<'a, Self>,
            ) -> gqlift::Result<()> {
                Ok(())
            }
            async fn resolve_only<'a>(
                &'a self,
                _: $schema::objects::root::context::Only<'a, Self>,
            ) -> gqlift::Result<$schema::unions::RootOnly<Self>> {
                Ok($schema::unions::RootOnly::Root(()))
            }
            async fn resolve_broken<'a>(
                &'a self,
                _: $schema::objects::root::context::Broken<'a, Self>,
            ) -> gqlift::Result<()> {
                Err(gqlift::ResolverError::new(
                    "Broken query root.",
                    "broken_root",
                ))
            }
        }

        impl $schema::objects::payload::Resolvers for Api {
            async fn resolve_query<'a>(
                &'a self,
                _: $schema::objects::payload::context::Query<'a, Self>,
            ) -> gqlift::Result<()> {
                Ok(())
            }
            async fn resolve_roots<'a>(
                &'a self,
                _: $schema::objects::payload::context::Roots<'a, Self>,
            ) -> gqlift::Result<Option<Vec<Option<()>>>> {
                Ok(Some(vec![Some(()), None, Some(())]))
            }
            async fn resolve_views<'a>(
                &'a self,
                _: $schema::objects::payload::context::Views<'a, Self>,
            ) -> gqlift::Result<Vec<$schema::interfaces::RootView<Self>>> {
                Ok(vec![
                    $schema::interfaces::RootView::Root(()),
                    $schema::interfaces::RootView::Root(()),
                ])
            }
            async fn resolve_mixed<'a>(
                &'a self,
                _: $schema::objects::payload::context::Mixed<'a, Self>,
            ) -> gqlift::Result<Vec<$schema::unions::RootOrPayload<Self>>> {
                Ok(vec![
                    $schema::unions::RootOrPayload::Root(()),
                    $schema::unions::RootOrPayload::Payload(()),
                ])
            }
        }

        impl $schema::objects::mutation::Resolvers for Api {
            async fn resolve_set<'a>(
                &'a self,
                cx: $schema::objects::mutation::context::Set<'a, Self>,
            ) -> gqlift::Result<()> {
                write(cx.request, cx.loaders, cx.args.value);
                Ok(())
            }
            async fn resolve_query<'a>(
                &'a self,
                cx: $schema::objects::mutation::context::Query<'a, Self>,
            ) -> gqlift::Result<()> {
                write(cx.request, cx.loaders, cx.args.value);
                Ok(())
            }
        }

        impl $schema::objects::subscription::Resolvers for Api {
            async fn subscribe_root<'a>(
                &'a self,
                cx: $schema::objects::subscription::context::Root<'a, Self>,
                _: &Self::Loaders,
            ) -> gqlift::Result<gqlift::subscription::Source<'a, ()>> {
                cx.request
                    .events
                    .lock()
                    .unwrap()
                    .push("subscribe".to_owned());
                Ok(Box::pin(futures::stream::iter([
                    gqlift::subscription::SourceEvent::Event(Ok(())),
                ])))
            }
            async fn subscribe_roots<'a>(
                &'a self,
                _: $schema::objects::subscription::context::Roots<'a, Self>,
                _: &Self::Loaders,
            ) -> gqlift::Result<gqlift::subscription::Source<'a, Option<Vec<Option<()>>>>> {
                Ok(Box::pin(futures::stream::empty()))
            }
            async fn subscribe_abstract_root<'a>(
                &'a self,
                _: $schema::objects::subscription::context::AbstractRoot<'a, Self>,
                _: &Self::Loaders,
            ) -> gqlift::Result<gqlift::subscription::Source<'a, $schema::unions::RootOnly<Self>>>
            {
                Ok(Box::pin(futures::stream::empty()))
            }
            async fn subscribe_mixed<'a>(
                &'a self,
                _: $schema::objects::subscription::context::Mixed<'a, Self>,
                _: &Self::Loaders,
            ) -> gqlift::Result<
                gqlift::subscription::Source<'a, $schema::unions::RootOrPayload<Self>>,
            > {
                Ok(Box::pin(futures::stream::empty()))
            }
        }
    };
}
impl_api!(enabled);
impl_api!(disabled);
impl_api!(registered_only);

macro_rules! registered {
    ($schema:ident, $name:expr, $variables:expr, $state:expr) => {{
        let mut output = Vec::new();
        block_on(
            $schema::registered::Operation::by_name($name)
                .unwrap()
                .run_into(
                    &Api,
                    ResolverContext::borrowed($state, &Loader::new(Records)),
                    $variables,
                    &mut output,
                ),
        )
        .unwrap();
        output
    }};
}

macro_rules! interpreted {
    ($schema:ident, $document:expr, $name:expr, $variables:expr, $state:expr) => {{
        let variables = $variables;
        let state = $state;
        let interpreter =
            gqlift::interpreter::Interpreter::new(&$schema::dynamic::METADATA).unwrap();
        let plan = interpreter.prepare($document, $name).unwrap();
        let inputs = $schema::dynamic::decode(&plan, variables).unwrap();
        let mut storage = $schema::dynamic::Storage::default();
        let loads = Loader::new(Records);
        let context = ResolverContext::borrowed(state, &loads);
        let result = block_on($schema::dynamic::execute(
            &Api,
            context,
            &inputs,
            &mut storage,
        ));
        let mut output = Vec::new();
        result.encode_into(&mut output).unwrap();
        output
    }};
}

fn json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn mutation_readback_finishes_before_the_next_write_and_refreshes_loaders() {
    macro_rules! check {
        ($schema:ident) => {
            for include in [true, false] {
                let variables = json!({"include": include});
                let registered_state = State::default();
                let compiled = registered!($schema, "Readback", &variables, &registered_state);
                let interpreted_state = State::default();
                let dynamic = interpreted!($schema, OPERATIONS, Some("Readback"), &variables, &interpreted_state);
                assert_eq!(compiled, dynamic);
                assert_eq!(json(&compiled), json!({"data":{
                    "first":{"query":{"value":1,"again":{"current":1,"value":3}}},
                    "second":{"current":2,"value":2},
                    "third": if include { json!({"query":{"value":3}}) } else { json!({}) }
                }}));
                let mut events = vec!["write:1", "read:1", "write:2", "read:2", "write:3"];
                if include { events.push("read:3"); }
                assert_eq!(*registered_state.events.lock().unwrap(), events);
                assert_eq!(*interpreted_state.events.lock().unwrap(), events);
            }
        };
    }
    check!(enabled);
    check!(disabled);
    assert_eq!(
        registered!(enabled, "Readback", &json!({}), &State::default()),
        registered!(registered_only, "Readback", &json!({}), &State::default()),
    );
}

#[test]
fn query_roots_keep_list_rows_and_abstract_types() {
    let expected = json!({"data":{
        "payload":{
            "query":{"__typename":"Root","value":0},
            "roots":[{"current":0,"value":1},null,{"current":0,"value":1}],
            "views":[{"value":0,"again":{"current":0}},{"value":0,"again":{"current":0}}],
            "mixed":[{"__typename":"Root","value":0},{"__typename":"Payload","query":{"value":0}}]
        },
        "only":{"value":0}
    }});
    let compiled = registered!(enabled, "Shapes", &json!({}), &State::default());
    assert_eq!(json(&compiled), expected);
    assert_eq!(
        compiled,
        interpreted!(
            enabled,
            OPERATIONS,
            Some("Shapes"),
            &json!({}),
            &State::default()
        )
    );
    assert_eq!(
        compiled,
        registered!(disabled, "Shapes", &json!({}), &State::default())
    );
    assert_eq!(
        compiled,
        interpreted!(
            disabled,
            OPERATIONS,
            Some("Shapes"),
            &json!({}),
            &State::default()
        )
    );
    assert_eq!(
        compiled,
        registered!(registered_only, "Shapes", &json!({}), &State::default())
    );
}

#[test]
fn query_root_errors_preserve_list_paths_and_null_propagation() {
    let compiled = registered!(enabled, "Errors", &json!({}), &State::default());
    let dynamic = interpreted!(
        enabled,
        OPERATIONS,
        Some("Errors"),
        &json!({}),
        &State::default()
    );
    response::assert_equivalent(&compiled, &dynamic);
    let result = json(&compiled);
    assert_eq!(
        result["data"],
        json!({"payload":{"roots":[null,null,null]}})
    );
    assert_eq!(
        result["errors"][0]["path"],
        json!(["payload", "roots", 0, "broken"])
    );
    assert_eq!(
        result["errors"][1]["path"],
        json!(["payload", "roots", 2, "broken"])
    );
    assert_eq!(result["errors"].as_array().unwrap().len(), 2);
}

#[test]
fn deep_and_wide_query_root_selections_use_the_generated_task_paths() {
    let mut deep = json!({"value":0});
    for _ in 0..18 {
        deep = json!({"again":deep});
    }
    let wide = Value::Object(
        (0..33)
            .map(|index| (format!("q{index}"), json!({"value":0})))
            .collect(),
    );
    for (name, expected) in [("Deep", deep), ("Wide", wide)] {
        let compiled = registered!(enabled, name, &json!({}), &State::default());
        assert_eq!(json(&compiled), json!({"data":expected}));
        assert_eq!(
            compiled,
            interpreted!(
                enabled,
                OPERATIONS,
                Some(name),
                &json!({}),
                &State::default()
            )
        );
    }
}

#[test]
fn ready_only_text_shape_executes_typename_without_loading_application_data() {
    // Application outputs are Ints and objects, so Text has only ready meta-fields.
    let state = State::default();
    let document = "{ first: __typename second: __typename }";
    let expected = json!({"data":{"first":"Root","second":"Root"}});
    for result in [
        interpreted!(enabled, document, None, &json!({}), &state),
        interpreted!(disabled, document, None, &json!({}), &state),
    ] {
        assert_eq!(json(&result), expected);
    }
    assert!(state.events.lock().unwrap().is_empty());
}

#[test]
fn nested_introspection_works_without_a_top_level_meta_field_or_runtime_dispatch() {
    for (name, expected) in [
        (
            "NestedIntrospection",
            json!({"data":{"payload":{"query":{
                "schema":{"queryType":{"name":"Root"}},"type":{"name":"Root"}
            }}}}),
        ),
        (
            "MutationIntrospection",
            json!({"data":{"query":{"__schema":{"queryType":{"name":"Root"}}}}}),
        ),
    ] {
        let compiled = registered!(enabled, name, &json!({}), &State::default());
        assert_eq!(json(&compiled), expected);
        assert_eq!(
            compiled,
            registered!(registered_only, name, &json!({}), &State::default())
        );
        assert_eq!(
            compiled,
            interpreted!(
                enabled,
                INTROSPECTION,
                Some(name),
                &json!({}),
                &State::default()
            )
        );
    }
}

#[test]
fn disabled_introspection_cannot_be_reached_through_a_nested_query_root() {
    let interpreter = gqlift::interpreter::Interpreter::new(&disabled::dynamic::METADATA).unwrap();
    for document in [
        "{ payload { query { __schema { queryType { name } } } } }",
        "{ again { t: __type(name: \"Root\") { name } } }",
        "query Q { payload { query { ...F @skip(if: true) } } } fragment F on Root { alias: __type(name: \"Root\") { name } }",
        "mutation { query(value: 1) { __schema @skip(if: true) { queryType { name } } } }",
    ] {
        std::assert_matches!(
            interpreter.prepare(document, None),
            Err(gqlift::interpreter::Error::IntrospectionDisabled)
        );
    }
}

#[test]
fn request_policy_rejects_nested_introspection_before_mutation_side_effects() {
    let state = State {
        deny_introspection: true,
        ..State::default()
    };
    let variables = json!({});
    for name in [
        "NestedIntrospection",
        "MutationIntrospection",
        "SkippedMutationIntrospection",
    ] {
        for output in [
            registered!(enabled, name, &variables, &state),
            registered!(registered_only, name, &variables, &state),
            interpreted!(enabled, INTROSPECTION, Some(name), &variables, &state),
        ] {
            let response = json(&output);
            assert!(response.get("data").is_none());
            assert_eq!(
                response["errors"][0]["extensions"]["code"],
                "introspection_disabled"
            );
        }
    }
    assert_eq!(state.value.load(Ordering::Relaxed), 0);
    assert!(state.events.lock().unwrap().is_empty());
}

#[test]
fn subscription_introspection_checks_setup_and_each_events_request() {
    use enabled::operations::subscription_introspection as operation;

    let denied = State {
        deny_introspection: true,
        ..State::default()
    };
    let allowed = State::default();
    let loads = Loader::new(Records);
    let variables = json!({});
    let inputs = operation::decode(&variables).unwrap();
    std::assert_matches!(
        block_on(operation::subscribe(&Api, &denied, &inputs, &loads)).err(),
        Some(gqlift::subscription::Error::Request { source })
            if source.code() == Some("introspection_disabled")
    );
    assert!(denied.events.lock().unwrap().is_empty());
    drop(block_on(operation::subscribe(&Api, &allowed, &inputs, &loads)).unwrap());
    assert_eq!(*allowed.events.lock().unwrap(), ["subscribe"]);

    // The runner calls the same guarded work function with fresh event resources.
    let mut runner = block_on(operation::run(&Api, &allowed, &inputs, &loads, || async {
        Ok((
            State {
                deny_introspection: true,
                ..State::default()
            },
            Loader::new(Records),
        ))
    }))
    .unwrap();
    let event = block_on(runner.next()).unwrap().unwrap();
    assert_eq!(
        event.status,
        gqlift::operation::ExecutionStatus::RequestError
    );
    assert_eq!(
        json(&event.body)["errors"][0]["extensions"]["code"],
        "introspection_disabled"
    );
    assert!(block_on(runner.next()).unwrap().is_none());
    let mut storage = operation::Storage::default();
    let context = ResolverContext::borrowed(&denied, &loads);
    let response = block_on(operation::execute_event(
        &Api,
        context,
        &inputs,
        Ok(()),
        &mut storage,
    ));
    assert_eq!(
        response.request_error().unwrap().code(),
        Some("introspection_disabled")
    );
}

#[test]
fn subscription_events_can_carry_direct_and_abstract_query_roots() {
    macro_rules! event {
        ($operation:ident, $value:expr, $expected:expr) => {{
            use enabled::operations::$operation;
            let variables = json!({});
            let inputs = $operation::decode(&variables).unwrap();
            let state = State::default();
            let loads = Loader::new(Records);
            let mut storage = $operation::Storage::default();
            let context = ResolverContext::borrowed(&state, &loads);
            let result = block_on($operation::execute_event(
                &Api,
                context,
                &inputs,
                Ok($value),
                &mut storage,
            ));
            let mut output = Vec::new();
            result.encode_into(&mut output).unwrap();
            assert_eq!(json(&output), $expected);
        }};
    }
    event!(
        root_event,
        (),
        json!({"data":{"root":{"value":0,"again":{"current":0}}}})
    );
    event!(
        roots_event,
        Some(vec![Some(()), None, Some(())]),
        json!({"data":{"roots":[{"value":0},null,{"value":0}]}})
    );
    event!(
        abstract_event,
        enabled::unions::RootOnly::Root(()),
        json!({"data":{"abstractRoot":{"value":0}}})
    );
    event!(
        mixed_event,
        enabled::unions::RootOrPayload::Root(()),
        json!({"data":{"mixed":{"value":0}}})
    );
    event!(
        mixed_event,
        enabled::unions::RootOrPayload::Payload(()),
        json!({"data":{"mixed":{"query":{"value":0}}}})
    );
}
