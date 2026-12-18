//! Introspection uses the same selection and completion machinery on both paths.

#![deny(closure_returning_async_block)]
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Fixtures implement asynchronous resolver contracts."
)]

use std::{
    borrow::Cow,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

use futures::executor::block_on;
use gqlift::ResolverContext;
use serde_json::{Value, json};

#[path = "support/response.rs"]
mod response;

mod schema {
    gqlift::include_schema!("introspection.rs");
}
mod registered_schema {
    gqlift::include_schema!("introspection-registered.rs");
}
mod disabled_schema {
    gqlift::include_schema!("introspection-disabled.rs");
}

struct Api;

struct Request {
    calls: AtomicUsize,
    introspection: AtomicBool,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            calls: AtomicUsize::new(0),
            introspection: AtomicBool::new(true),
        }
    }
}

macro_rules! implement {
    ($schema:ident) => {
        impl $schema::Schema for Api {
            type Request = Request;
            type Loaders = ();

            fn allow_introspection(&self, request: &Request) -> bool {
                request.introspection.load(Ordering::Relaxed)
            }
        }
        impl $schema::objects::root::Resolvers for Api {
            async fn resolve_greeting<'a>(
                &'a self,
                cx: $schema::objects::root::context::Greeting<'a, Self>,
            ) -> gqlift::Result<Cow<'a, str>> {
                cx.request.calls.fetch_add(1, Ordering::Relaxed);
                Ok(Cow::Borrowed("hello"))
            }
            async fn resolve_schema<'a>(
                &'a self,
                _: $schema::objects::root::context::Schema<'a, Self>,
            ) -> gqlift::Result<Cow<'a, str>> {
                Ok(Cow::Borrowed("application schema field"))
            }
            async fn resolve_type<'a>(
                &'a self,
                _: $schema::objects::root::context::Type<'a, Self>,
            ) -> gqlift::Result<Cow<'a, str>> {
                Ok(Cow::Borrowed("application type field"))
            }
        }
        impl $schema::objects::writes::Resolvers for Api {
            async fn resolve_reset<'a>(
                &'a self,
                _: $schema::objects::writes::context::Reset<'a, Self>,
            ) -> gqlift::Result<bool> {
                Ok(true)
            }
        }
    };
}
implement!(schema);
implement!(registered_schema);
implement!(disabled_schema);

fn assert_denied(bytes: &[u8]) {
    assert_eq!(
        serde_json::from_slice::<Value>(bytes).unwrap(),
        json!({"errors":[{
            "message":"Schema introspection is disabled for this request.",
            "extensions":{"code":"introspection_disabled"}
        }]})
    );
}

#[test]
fn request_policy_covers_registered_execution_and_registered_only_generation() {
    let request = Request::default();
    request.introspection.store(false, Ordering::Relaxed);
    let variables = json!({"name":"Root"});
    for name in ["IntrospectionQuery", "Probe", "SkippedIntrospection"] {
        assert_denied(&registered(name, &variables, &request));
        let mut output = Vec::new();
        let status = block_on(
            registered_schema::registered::Operation::by_name(name)
                .unwrap()
                .run_into(
                    &Api,
                    ResolverContext::borrowed(&request, &()),
                    &variables,
                    &mut output,
                ),
        )
        .unwrap();
        assert_eq!(
            status.status,
            gqlift::operation::ExecutionStatus::RequestError
        );
        assert_denied(&output);
    }
    // The direct operation API must enforce the same policy without registry dispatch.
    let inputs = schema::operations::probe::decode(&variables).unwrap();
    let mut storage = schema::operations::probe::Storage::default();
    let context = ResolverContext::borrowed(&request, &());
    let result = block_on(schema::operations::probe::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    assert_eq!(
        result.request_error().unwrap().code(),
        Some("introspection_disabled")
    );
    assert!(result.errors().is_empty());
    let mut output = Vec::new();
    assert_eq!(
        result.encode_into(&mut output).unwrap().status,
        gqlift::operation::ExecutionStatus::RequestError
    );
    assert_denied(&output);
    assert_eq!(request.calls.load(Ordering::Relaxed), 0);

    let ordinary: Value =
        serde_json::from_slice(&registered("Ordinary", &json!({}), &request)).unwrap();
    assert_eq!(
        ordinary,
        json!({"data":{
            "__typename":"Root", "greeting":"hello", "schema":"application schema field", "type":"application type field"
        }})
    );
    assert_eq!(request.calls.load(Ordering::Relaxed), 1);
}

#[test]
fn request_policy_is_rechecked_when_reusing_dynamic_plans_inputs_and_storage() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let variables = json!({"skip":true});
    for document in [
        "{ greeting __schema { queryType { name } } }",
        "{ greeting t: __type(name: \"Root\") { name } }",
        "{ greeting ...F } fragment F on Root { hidden: __schema @skip(if: true) { queryType { name } } }",
        "query($skip: Boolean!) { greeting __type(name: \"Root\") @skip(if: $skip) { name } }",
    ] {
        let plan = interpreter.prepare(document, None).unwrap();
        assert!(plan.uses_introspection());
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let mut storage = schema::dynamic::Storage::default();
        let request = Request::default();
        for allowed in [true, false, true] {
            request.introspection.store(allowed, Ordering::Relaxed);
            let context = ResolverContext::borrowed(&request, &());
            let response = block_on(schema::dynamic::execute(
                &Api,
                context,
                &inputs,
                &mut storage,
            ));
            let mut output = Vec::new();
            let status = response.encode_into(&mut output).unwrap();
            if allowed {
                assert_eq!(status.status, gqlift::operation::ExecutionStatus::Success);
                assert!(response.request_error().is_none());
            } else {
                assert_eq!(
                    status.status,
                    gqlift::operation::ExecutionStatus::RequestError
                );
                assert_denied(&output);
            }
        }
        assert_eq!(request.calls.load(Ordering::Relaxed), 2);
    }
    let request = Request::default();
    request.introspection.store(false, Ordering::Relaxed);
    assert_eq!(
        serde_json::from_slice::<Value>(&dynamic(
            "{ __typename greeting }",
            None,
            &json!({}),
            &request
        ))
        .unwrap(),
        json!({"data":{"__typename":"Root","greeting":"hello"}})
    );
}

#[test]
fn cached_registered_and_dynamic_operations_do_not_cache_request_permissions() {
    use gqlift::operation::Registered;
    use gqlift_server::{OperationRequest, Resolved, Resolver};

    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    let registered_document = schema::registered::Operation::by_name("SkippedIntrospection")
        .unwrap()
        .document();
    // Exercise normalized registry matching through the preparation cache.
    // Exact registered text bypasses preparation and this cache.
    let registered_document = format!("# formatting variant\n{registered_document}");
    for (document, registered) in [
        (registered_document.as_str(), true),
        ("{ greeting t: __type(name: \"Root\") { name } }", false),
    ] {
        for allowed in [true, false, true] {
            let operation = resolver
                .resolve(OperationRequest {
                    document: gqlift_server::Document::Text(document),
                    operation_name: None,
                })
                .unwrap();
            assert_eq!(matches!(operation, Resolved::Registered(_)), registered);
            let request = Request::default();
            request.introspection.store(allowed, Ordering::Relaxed);
            let mut output = Vec::new();
            let status = block_on(operation.run_into(
                &Api,
                ResolverContext::borrowed(&request, &()),
                &json!({}),
                &mut output,
            ))
            .unwrap();
            if allowed {
                assert_eq!(status.status, gqlift::operation::ExecutionStatus::Success);
                assert_eq!(request.calls.load(Ordering::Relaxed), 1);
            } else {
                assert_eq!(
                    status.status,
                    gqlift::operation::ExecutionStatus::RequestError
                );
                assert_denied(&output);
                assert_eq!(request.calls.load(Ordering::Relaxed), 0);
            }
        }
    }
    assert_eq!(resolver.cache_stats().hits, 4);
    assert_eq!(resolver.cache_stats().misses, 2);
}

#[test]
fn introspection_can_be_disabled_without_disabling_typename_or_application_fields() {
    assert!(!disabled_schema::dynamic::METADATA.introspection);
    assert!(
        !disabled_schema::dynamic::METADATA
            .objects
            .iter()
            .any(|name| name.starts_with("__"))
    );
    assert!(
        !include_str!(concat!(env!("OUT_DIR"), "/introspection-disabled.rs"))
            .contains("__GQLIFT_INTROSPECTION")
    );
    let interpreter =
        gqlift::interpreter::Interpreter::new(&disabled_schema::dynamic::METADATA).unwrap();
    for document in [
        "{ __schema { queryType { name } } }",
        "{ __type(name: \"Root\") { name } }",
        "{ aliased: __schema @skip(if: true) { queryType { name } } }",
        "query Q { ...F } fragment F on Root { aliased: __type(name: \"Root\") { name } }",
    ] {
        std::assert_matches!(
            interpreter.prepare(document, None),
            Err(gqlift::interpreter::Error::IntrospectionDisabled)
        );
    }
    let calls = Request::default();
    let variables = json!({});
    let mut registered = Vec::new();
    block_on(
        disabled_schema::registered::Operation::by_name("Ordinary")
            .unwrap()
            .run_into(
                &Api,
                ResolverContext::borrowed(&calls, &()),
                &variables,
                &mut registered,
            ),
    )
    .unwrap();
    let plan = interpreter
        .prepare("{ __typename greeting }", None)
        .unwrap();
    let inputs = disabled_schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = disabled_schema::dynamic::Storage::default();
    let context = ResolverContext::borrowed(&calls, &());
    let response = block_on(disabled_schema::dynamic::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let mut dynamic = Vec::new();
    response.encode_into(&mut dynamic).unwrap();
    assert_eq!(registered, dynamic);
    assert_eq!(
        serde_json::from_slice::<Value>(&dynamic).unwrap(),
        json!({"data":{"__typename":"Root","greeting":"hello"}})
    );
    assert_eq!(calls.calls.load(Ordering::Relaxed), 2);
}

#[test]
fn introspection_policy_uses_the_explicit_flag_even_when_meta_fields_exist() {
    static DISABLED: gqlift::dynamic::Metadata = gqlift::dynamic::Metadata {
        introspection: false,
        ..schema::dynamic::METADATA
    };
    assert!(schema::dynamic::METADATA.introspection);
    assert!(DISABLED.fields.iter().any(|field| field.name == "__schema"));
    let interpreter = gqlift::interpreter::Interpreter::new(&DISABLED).unwrap();
    std::assert_matches!(
        interpreter.prepare("{ __schema { queryType { name } } }", None),
        Err(gqlift::interpreter::Error::IntrospectionDisabled)
    );
    assert!(interpreter.prepare("{ __typename }", None).is_ok());
}

fn registered(name: &str, variables: &Value, calls: &Request) -> Vec<u8> {
    let mut output = Vec::new();
    block_on(
        schema::registered::Operation::by_name(name)
            .unwrap()
            .run_into(
                &Api,
                ResolverContext::borrowed(calls, &()),
                variables,
                &mut output,
            ),
    )
    .unwrap();
    output
}

fn dynamic(document: &str, name: Option<&str>, variables: &Value, calls: &Request) -> Vec<u8> {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(document, name).unwrap();
    let inputs = schema::dynamic::decode(&plan, variables).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let context = ResolverContext::borrowed(calls, &());
    let result = block_on(schema::dynamic::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let mut output = Vec::new();
    result.encode_into(&mut output).unwrap();
    output
}

#[test]
fn introspection_full_schema_matches_apollo_and_registered_only_execution() {
    let calls = Request::default();
    let document = include_str!("../introspection-operations.graphql");
    let actual = registered("IntrospectionQuery", &json!({}), &calls);
    assert_eq!(
        actual,
        dynamic(document, Some("IntrospectionQuery"), &json!({}), &calls)
    );

    let mut registered_only = Vec::new();
    block_on(
        registered_schema::registered::Operation::by_name("IntrospectionQuery")
            .unwrap()
            .run_into(
                &Api,
                ResolverContext::borrowed(&calls, &()),
                &json!({}),
                &mut registered_only,
            ),
    )
    .unwrap();
    assert_eq!(actual, registered_only);
    // Budget support must also execute full introspection on the default thread stack.
    let budget = gqlift::execution::ExecutionBudget::new(
        gqlift::execution::ExecutionLimits::builder()
            .max_resolver_calls(1_000_000)
            .max_list_items(1_000_000)
            .build(),
    );
    let mut budgeted = Vec::new();
    block_on(
        registered_schema::registered::Operation::by_name("IntrospectionQuery")
            .unwrap()
            .run_into(
                &Api,
                ResolverContext::borrowed(&calls, &()).with_budget(&budget),
                &json!({}),
                &mut budgeted,
            ),
    )
    .unwrap();
    assert_eq!(actual, budgeted);
    assert_eq!(calls.calls.load(Ordering::Relaxed), 0);

    // The compiler's independent executor is the oracle for schema metadata,
    // including its own introspection schema and built-in directive definitions.
    let apollo = apollo_compiler::Schema::parse_and_validate(
        include_str!("../introspection.graphql"),
        "schema",
    )
    .unwrap();
    let document =
        apollo_compiler::ExecutableDocument::parse_and_validate(&apollo, document, "query")
            .unwrap();
    let operation = document.operations.get(Some("IntrospectionQuery")).unwrap();
    let variables = apollo_compiler::request::coerce_variable_values(
        &apollo,
        operation,
        &apollo_compiler::response::JsonMap::new(),
    )
    .unwrap();
    let expected = apollo_compiler::introspection::partial_execute(
        &apollo,
        &apollo.implementers_map(),
        &document,
        operation,
        &variables,
    )
    .unwrap();
    let actual: Value = serde_json::from_slice(&actual).unwrap();
    assert_eq!(actual, serde_json::to_value(expected).unwrap());

    let types = actual["data"]["__schema"]["types"].as_array().unwrap();
    for name in ["Person", "Filter", "URL", "__Type", "__Schema"] {
        assert!(types.iter().any(|ty| ty["name"] == name));
    }
    let person = types.iter().find(|ty| ty["name"] == "Person").unwrap();
    assert_eq!(
        person["description"],
        "A person, intentionally unreachable from the root."
    );
    assert!(
        person["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["name"] == "extension")
    );
    let search = types.iter().find(|ty| ty["name"] == "Search").unwrap();
    assert_eq!(search["possibleTypes"][0]["name"], "Team");
    assert_eq!(search["possibleTypes"][1]["name"], "Person");
}

#[test]
fn introspection_mixed_queries_preserve_aliases_conditions_defaults_and_deprecations() {
    let document = include_str!("../introspection-operations.graphql");
    let calls = Request::default();
    for variables in [
        json!({"name":"Person"}),
        json!({"name":"Missing", "deprecated":true, "show":false}),
        json!({"name":"Status", "deprecated":false}),
    ] {
        let output = registered("Probe", &variables, &calls);
        assert_eq!(output, dynamic(document, Some("Probe"), &variables, &calls));
        let value: Value = serde_json::from_slice(&output).unwrap();
        let data = &value["data"];
        assert_eq!(data["before"], "hello");
        assert_eq!(data["after"], "application type field");
        assert_eq!(data["schema"], "application schema field");
        let include_deprecated = variables["deprecated"] == true;
        let directives = data["directives"]["directives"].as_array().unwrap();
        assert_eq!(
            directives
                .iter()
                .any(|directive| directive["name"] == "legacy"),
            include_deprecated
        );
        let label = directives
            .iter()
            .find(|directive| directive["name"] == "label")
            .unwrap();
        assert_eq!(
            label["args"].as_array().unwrap().len(),
            if include_deprecated { 2 } else { 1 }
        );
        assert_eq!(
            data["input"]["inputFields"].as_array().unwrap().len(),
            if include_deprecated { 5 } else { 3 }
        );
        assert_eq!(
            data["status"]["enumValues"].as_array().unwrap().len(),
            if include_deprecated { 3 } else { 1 }
        );
        assert_eq!(
            data["input"]["inputFields"][0]["defaultValue"],
            "\"a\\\"b\""
        );
        assert_eq!(data["input"]["inputFields"][1]["defaultValue"], "ACTIVE");
        assert_eq!(data["input"]["inputFields"][2]["defaultValue"], "[]");
        let person_fields = data["person"]["fields"].as_array().unwrap();
        let name = person_fields
            .iter()
            .find(|field| field["name"] == "name")
            .unwrap();
        assert_eq!(
            name["args"].as_array().unwrap().len(),
            if include_deprecated { 2 } else { 1 }
        );
        assert_eq!(
            person_fields.iter().any(|field| field["name"] == "oldName"),
            include_deprecated
        );
        if variables["show"] == false {
            assert!(data.get("__schema").is_none());
            assert_eq!(data["selected"], Value::Null);
        } else {
            assert_eq!(data["__schema"]["__typename"], "__Schema");
            assert_eq!(data["__schema"]["queryType"]["name"], "Root");
        }
        let text = std::str::from_utf8(&output).unwrap();
        assert!(text.find("\"before\"").unwrap() < text.find("\"selected\"").unwrap());
        assert!(text.find("\"person\"").unwrap() < text.find("\"after\"").unwrap());
    }
    assert_eq!(calls.calls.load(Ordering::Relaxed), 6);

    let variables = json!({"name":"Person", "deprecated":null});
    let output = registered("Probe", &variables, &calls);
    response::assert_equivalent(
        &output,
        &dynamic(document, Some("Probe"), &variables, &calls),
    );
    let value: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(value["data"]["input"]["inputFields"], Value::Null);
    assert_ne!(
        value["errors"].as_array().unwrap().as_slice(),
        &[] as &[Value]
    );
}

#[test]
fn introspection_runtime_only_shapes_merge_fields_and_validate_before_execution() {
    let calls = Request::default();
    let output = dynamic(
        "{ t: __type(name: \"Root\") { name } ... on Root { t: __type(name: \"Root\") { kind fields { __typename name } } } }",
        None,
        &json!({}),
        &calls,
    );
    let value: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(value["data"]["t"]["kind"], "OBJECT");
    assert_eq!(value["data"]["t"]["fields"][0]["__typename"], "__Field");
    assert_eq!(value["data"]["t"]["fields"].as_array().unwrap().len(), 3);

    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    for query in [
        "{ __type { name } }",
        "{ __schema { missing } }",
        "{ __schema { __type(name: \"Root\") { name } } }",
        "{ __type(name: \"Person\") { __schema { queryType { name } } } }",
        "mutation { __schema { queryType { name } } }",
    ] {
        assert!(interpreter.prepare(query, None).is_err());
    }
    let plan = interpreter
        .prepare(
            "query Q($name: String!) { greeting __type(name: $name) { name } }",
            None,
        )
        .unwrap();
    assert!(schema::dynamic::decode(&plan, &json!({})).is_err());
    assert_eq!(calls.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn rejected_responses_retain_the_execution_budget() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    use schema::{dynamic, operations::probe};

    let request = Request::default();
    request.introspection.store(false, Ordering::Relaxed);
    let context = ResolverContext::borrowed(&request, &());
    let variables = json!({"name":"Root"});
    for interpreted in [false, true] {
        let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(1).build());
        let mut output = Vec::new();
        let result = if interpreted {
            let plan = gqlift::interpreter::Interpreter::new(&dynamic::METADATA)
                .unwrap()
                .prepare("{ __schema { queryType { name } } }", None)
                .unwrap();
            let inputs = dynamic::decode(&plan, &variables).unwrap();
            let mut storage = dynamic::Storage::default();
            block_on(dynamic::execute(
                &Api,
                context.with_budget(&budget),
                &inputs,
                &mut storage,
            ))
            .encode_into(&mut output)
            .unwrap()
        } else {
            let inputs = probe::decode(&variables).unwrap();
            let mut storage = probe::Storage::default();
            block_on(probe::execute(
                &Api,
                context.with_budget(&budget),
                &inputs,
                &mut storage,
            ))
            .encode_into(&mut output)
            .unwrap()
        };
        assert_eq!(
            result.status,
            gqlift::operation::ExecutionStatus::RequestError
        );
        let body: Value = serde_json::from_slice(&output).unwrap();
        assert!(body.get("data").is_none());
        assert_eq!(
            body["errors"][0]["extensions"]["resource"],
            "response_bytes"
        );
        assert!(budget.stats().stopped);
        assert_eq!(budget.stats().resolver_calls, 0);
    }
}

#[test]
#[ignore = "release timing probe, run alone with --ignored --nocapture --test-threads=1"]
fn cached_introspection() {
    use std::{hint::black_box, time::Instant};

    use schema::operations::introspection_query as registered;

    let request = Request::default();
    let variables = json!({});
    let plan = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
        .unwrap()
        .prepare(
            include_str!("../introspection-operations.graphql"),
            Some("IntrospectionQuery"),
        )
        .unwrap();
    let compiled = registered::decode(&variables).unwrap();
    let bound = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut columns = registered::Storage::default();
    let mut dynamic = schema::dynamic::Storage::default();
    let mut output = Vec::new();
    let expected = registered("IntrospectionQuery", &variables, &request);
    for encode in [false, true] {
        let mut samples = [Vec::new(), Vec::new()];
        for round in 0..9 {
            for turn in 0..2 {
                let mode = (turn + round) % 2;
                let start = Instant::now();
                for _ in 0..100 {
                    output.clear();
                    let cx = ResolverContext::borrowed(&request, &());
                    if mode == 0 {
                        let result =
                            block_on(registered::execute(&Api, cx, &compiled, &mut columns));
                        if encode {
                            result.encode_into(&mut output).unwrap();
                        }
                        black_box(&result);
                    } else {
                        let result =
                            block_on(schema::dynamic::execute(&Api, cx, &bound, &mut dynamic));
                        if encode {
                            result.encode_into(&mut output).unwrap();
                        }
                        black_box(&result);
                    }
                }
                samples[mode].push(start.elapsed() / 100);
                if encode {
                    assert_eq!(output, expected);
                }
            }
        }
        for times in &mut samples {
            times.sort_unstable();
        }
        eprintln!(
            "encode={encode} registered {:?}, dynamic {:?}",
            samples[0][4], samples[1][4]
        );
    }
}

#[test]
fn introspection_charges_each_metadata_row_and_cancels_before_partial_publication() {
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    use schema::operations::introspection_query as registered;
    let request = Request::default();
    let variables = json!({});
    let plan = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
        .unwrap()
        .prepare(
            include_str!("../introspection-operations.graphql"),
            Some("IntrospectionQuery"),
        )
        .unwrap();
    let bound = schema::dynamic::decode(&plan, &variables).unwrap();
    let reference = ExecutionBudget::new(ExecutionLimits::default());
    let mut dynamic = schema::dynamic::Storage::default();
    let response = block_on(schema::dynamic::execute(
        &Api,
        ResolverContext::borrowed(&request, &()).with_budget(&reference),
        &bound,
        &mut dynamic,
    ));
    let expected = response::encode(&response);
    let stats = reference.stats();
    assert!(!stats.stopped);
    let compiled = registered::decode(&variables).unwrap();
    let mut columns = registered::Storage::default();
    for (calls, items, exhausted) in [
        (
            stats.resolver_calls - 1,
            stats.list_items,
            Some("resolver_calls"),
        ),
        (
            stats.resolver_calls,
            stats.list_items - 1,
            Some("list_items"),
        ),
        (stats.resolver_calls, stats.list_items, None),
    ] {
        let budget = ExecutionBudget::new(
            ExecutionLimits::builder()
                .max_resolver_calls(calls)
                .max_list_items(items)
                .build(),
        );
        let response = block_on(registered::execute(
            &Api,
            ResolverContext::borrowed(&request, &()).with_budget(&budget),
            &compiled,
            &mut columns,
        ));
        let bytes = response::encode(&response);
        if let Some(resource) = exhausted {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(budget.stats().stopped);
            assert!(body["data"].is_null());
            assert_eq!(body["errors"][0]["extensions"]["resource"], resource);
        } else {
            assert_eq!(bytes, expected);
            assert_eq!(budget.stats(), stats);
        }
    }
}
