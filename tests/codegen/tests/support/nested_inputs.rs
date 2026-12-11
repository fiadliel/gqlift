//! Exercise omission, null and supplied values independently at each level.

use std::sync::{LazyLock, atomic::Ordering};

use futures::executor::block_on;
use gqlift::{
    ResolverContext, input::VariableValues, schema::Executable, wiring::IntoResolverContext,
};
use proptest::prelude::*;
use serde_json::{Value, json};

use super::{Api, State, inspect, schema};

static PLAN: LazyLock<gqlift::dynamic::Plan> = LazyLock::new(|| {
    gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
        .unwrap()
        .prepare(
            include_str!("../../input-object-operations.graphql"),
            Some("Inspect"),
        )
        .unwrap()
});

#[derive(Clone, Copy, Debug)]
enum Presence {
    Missing,
    Null,
    Supplied,
}

impl Presence {
    fn insert(self, object: &mut Value, key: &str, value: Value) {
        match self {
            Self::Missing => {}
            Self::Null => object[key] = Value::Null,
            Self::Supplied => object[key] = value,
        }
    }
}

fn presence() -> impl Strategy<Value = Presence> {
    prop_oneof![
        Just(Presence::Missing),
        Just(Presence::Null),
        Just(Presence::Supplied)
    ]
}

fn check(variables: &Value) {
    let text = variables.to_string();
    let raw: gqlift_server::JsonVariables = serde_json::from_str(&text).unwrap();
    for provider in [&raw as &dyn VariableValues, variables] {
        for dynamic in [false, true] {
            let state = State::default();
            let context = ResolverContext::new(&state, &());
            let mut output = Vec::new();
            let result = if dynamic {
                block_on(schema::Definition::execute_dynamic(
                    &Api,
                    (&context).into_resolver_context(),
                    &PLAN,
                    provider,
                    &mut output,
                ))
            } else {
                block_on(schema::Definition::execute_registered(
                    schema::registered::Operation::by_name("Inspect").unwrap(),
                    &Api,
                    (&context).into_resolver_context(),
                    provider,
                    &mut output,
                ))
            };
            let invalid_path = if variables.get("input") == Some(&Value::Null) {
                Some(json!(["input"]))
            } else if variables["input"]["related"][0].get("requiredDefault") == Some(&Value::Null)
            {
                Some(json!(["input", "related", 0, "requiredDefault"]))
            } else {
                None
            };
            if let Some(path) = invalid_path {
                let Err(gqlift::operation::Error::Input { source }) = result else {
                    panic!("expected input rejection for {variables}");
                };
                assert_eq!(source.code(), "input_non_null");
                assert_eq!(serde_json::to_value(source.path()).unwrap(), path);
                assert_eq!(state.calls.load(Ordering::Relaxed), 0);
                assert!(output.is_empty());
                continue;
            }
            result.unwrap();
            assert_eq!(state.calls.load(Ordering::Relaxed), 1);
            let actual = inspect(&output);
            let input = &variables["input"];
            let ids = if input.is_null() {
                json!(["default"])
            } else {
                json!(["root", "child"])
            };
            assert_eq!(actual["ids"], ids);
            assert_eq!(actual["requiredDefault"], 7);
            if !input.is_null() {
                let expected = input["related"][0]
                    .get("requiredDefault")
                    .cloned()
                    .unwrap_or(json!(7));
                assert_eq!(actual["relatedDefaults"], json!([expected]));
            }
            let name = match input.get("name") {
                None => "missing",
                Some(Value::Null) => "null",
                Some(_) => "value",
            };
            assert_eq!(actual["name"], name);
            let home = match input.get("home") {
                None => json!({"postcode":"H1","country":"UK"}),
                Some(Value::Null) => Value::Null,
                Some(address) => {
                    json!({"postcode":"P1","country":address.get("country").unwrap_or(&json!("UK"))})
                }
            };
            assert_eq!(actual.get("home"), Some(&home));
            assert_eq!(
                actual.get("tags"),
                Some(input.get("tags").unwrap_or(&json!([])))
            );
            assert_eq!(
                actual.get("status"),
                Some(input.get("status").unwrap_or(&json!("ACTIVE")))
            );
        }
    }
}

proptest! {
    #[test]
    fn nested_presence_and_defaults(
        root in prop_oneof![1 => Just(Presence::Missing), 1 => Just(Presence::Null), 8 => Just(Presence::Supplied)],
        name in presence(), home in presence(), country in presence(),
        tags in presence(), status in presence(), required in presence(),
        number in any::<i32>(),
    ) {
        let mut address = json!({"postcode":"P1"});
        country.insert(&mut address, "country", json!("DK"));
        let mut child = json!({"id":"child"});
        required.insert(&mut child, "requiredDefault", json!(number));
        let mut input = json!({"id":"root", "related":[child]});
        name.insert(&mut input, "name", json!("Ada"));
        home.insert(&mut input, "home", address);
        tags.insert(&mut input, "tags", json!(["one","two"]));
        status.insert(&mut input, "status", json!("ARCHIVED"));
        let mut variables = json!({});
        root.insert(&mut variables, "input", input);
        check(&variables);
    }
}
