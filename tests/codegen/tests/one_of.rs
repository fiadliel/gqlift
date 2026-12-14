//! `OneOf` enums use the same coercion for native, registered, and interpreted inputs.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "Exercise generated async contracts."
)]

use std::{
    borrow::Cow,
    sync::atomic::{AtomicUsize, Ordering},
};

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    input::{Input, InputError},
};
use serde_json::{Value, json};

#[path = "support/execution.rs"]
mod execution;

mod schema {
    gqlift::include_schema!("one-of.rs");
}

struct Api;
impl schema::Schema for Api {
    type Request = AtomicUsize;
    type Loaders = ();
}

fn choice(value: &schema::inputs::values::Choice<'_>) -> Value {
    use schema::inputs::values::Choice;
    match value {
        Choice::Id(value) => json!({"id": value}),
        Choice::DisplayName(value) => json!({"displayName": value}),
        Choice::Count(value) => json!({"count": value}),
        Choice::Numbers(value) => json!({"numbers": value}),
        Choice::Status(value) => json!({"status": value.as_str()}),
        Choice::Details(value) => json!({"details": {"name": value.name, "size": value.size}}),
        Choice::Next(value) => json!({"next": choice(value)}),
        Choice::Children(value) => {
            json!({"children": value.iter().map(choice).collect::<Vec<_>>()})
        }
        Choice::Positive(value) => json!({"positive": value.get()}),
    }
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::query::context::Echo<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        let input = cx.args.input;
        let numeric = match &input.numeric {
            Input::Value(schema::inputs::values::NumericChoice::Count(value)) => {
                json!({"count": value})
            }
            Input::Value(schema::inputs::values::NumericChoice::Enabled(value)) => {
                json!({"enabled": value})
            }
            _ => Value::Null,
        };
        let choices = match &input.choices {
            Input::Value(values) => values.iter().map(choice).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        Ok(Cow::Owned(
            json!({
                "choice": choice(&input.choice), "numeric": numeric, "choices": choices,
                "defaultChoice": choice(&input.default_choice),
            })
            .to_string(),
        ))
    }
    async fn resolve_optional<'a>(
        &'a self,
        cx: schema::objects::query::context::Optional<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(Cow::Owned(match cx.args.choice {
            Input::Missing => "missing".into(),
            Input::Null => "null".into(),
            Input::Value(value) => choice(value).to_string(),
        }))
    }
}

fn run(
    interpreted: bool,
    name: &str,
    variables: &impl gqlift::input::VariableValues,
    calls: &AtomicUsize,
) -> Result<Value, InputError> {
    let bytes = block_on(execution::run::<schema::Definition, _>(
        &Api,
        ResolverContext::borrowed(calls, &()),
        interpreted,
        include_str!("../one-of-operations.graphql"),
        name,
        variables,
    ))?;
    Ok(serde_json::from_slice(&bytes).unwrap())
}

#[rstest::rstest]
#[case::id(json!({"id": 123}), json!({"id": "123"}))]
#[case::name(json!({"displayName": "Ada"}), json!({"displayName": "Ada"}))]
#[case::zero(json!({"count": 0}), json!({"count": 0}))]
#[case::list(json!({"numbers": [1, null, 2]}), json!({"numbers": [1, null, 2]}))]
#[case::singleton_list(json!({"numbers": 1}), json!({"numbers": [1]}))]
#[case::status(json!({"status": "ARCHIVED"}), json!({"status": "ARCHIVED"}))]
#[case::object_default(json!({"details": {"name": "Ada"}}), json!({"details": {"name": "Ada", "size": 5}}))]
#[case::recursive(json!({"next": {"id": "1"}}), json!({"next": {"id": "1"}}))]
#[case::recursive_singleton(json!({"children": {"count": 2}}), json!({"children": [{"count": 2}]}))]
#[case::custom_scalar(json!({"positive": 1}), json!({"positive": 1}))]
fn one_of_payloads_defaults_and_wrappers_match_on_both_paths(
    #[case] input: Value,
    #[case] expected: Value,
    #[values(false, true)] interpreted: bool,
) {
    let calls = AtomicUsize::new(0);
    let result = run(
        interpreted,
        "Choose",
        &json!({"choice": input, "numeric": {"enabled": false}, "choices": {"id": "2"}}),
        &calls,
    )
    .unwrap();
    let result: Value = serde_json::from_str(result["data"]["echo"].as_str().unwrap()).unwrap();
    assert_eq!(
        result,
        json!({"choice": expected, "numeric": {"enabled": false}, "choices": [{"id": "2"}], "defaultChoice": {"count": 7}})
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[rstest::rstest]
fn one_of_literals_defaults_and_nullable_presence(#[values(false, true)] interpreted: bool) {
    let calls = AtomicUsize::new(0);
    let literal = run(interpreted, "Literal", &json!({"id": "1"}), &calls).unwrap();
    let literal: Value = serde_json::from_str(literal["data"]["echo"].as_str().unwrap()).unwrap();
    assert_eq!(literal["choice"], json!({"id": "1"}));
    let defaults = run(interpreted, "Defaults", &json!({}), &calls).unwrap();
    let defaults: Value = serde_json::from_str(defaults["data"]["echo"].as_str().unwrap()).unwrap();
    assert_eq!(defaults["choice"], json!({"count": 3}));
    assert_eq!(
        run(interpreted, "Nullable", &json!({}), &calls).unwrap()["data"]["optional"],
        "missing"
    );
    assert_eq!(
        run(interpreted, "Nullable", &json!({"choice": null}), &calls).unwrap()["data"]["optional"],
        "null"
    );
}

#[test]
fn one_of_native_enum_binding_matches_wire_decoding() {
    use schema::{
        inputs::{Choice, Details, NumericChoice},
        operations::choose,
    };
    let native = Choice::Next(Box::new(Choice::Details(
        Details::builder().name("Ada").build(),
    )));
    let inputs = choose::bind(
        choose::Variables::builder()
            .choice(native)
            .numeric(NumericChoice::Count(2))
            .choices(vec![Choice::Numbers(vec![Some(1), None])])
            .build(),
    )
    .unwrap();
    let calls = AtomicUsize::new(0);
    let mut storage = choose::Storage::default();
    let context = ResolverContext::borrowed(&calls, &());
    let response = block_on(choose::execute(&Api, context, &inputs, &mut storage));
    let mut output = Vec::new();
    response.encode_into(&mut output).unwrap();
    let output: Value = serde_json::from_slice(&output).unwrap();
    let expected = run(true, "Choose", &json!({"choice": {"next": {"details": {"name": "Ada"}}}, "numeric": {"count": 2}, "choices": [{"numbers": [1, null]}]}), &calls).unwrap();
    assert_eq!(output, expected);
}

#[test]
fn one_of_introspection_reports_nullable_fields_and_one_of_flag() {
    for interpreted in [false, true] {
        let result = run(interpreted, "OneOfTypes", &json!({}), &AtomicUsize::new(0)).unwrap();
        assert_eq!(result["data"]["__type"]["isOneOf"], true);
        assert_eq!(result["data"]["ordinary"]["isOneOf"], false);
        for field in result["data"]["__type"]["inputFields"].as_array().unwrap() {
            assert_ne!(field["type"]["kind"], "NON_NULL");
        }
    }
}

#[test]
fn one_of_selected_variable_uses_non_null_default_and_rejects_explicit_null() {
    for interpreted in [false, true] {
        let calls = AtomicUsize::new(0);
        let result = run(interpreted, "DefaultedLiteral", &json!({}), &calls).unwrap();
        let value: Value = serde_json::from_str(result["data"]["echo"].as_str().unwrap()).unwrap();
        assert_eq!(value["choice"], json!({"id": "default"}));
        let result = run(
            interpreted,
            "DefaultedLiteral",
            &json!({"id": null}),
            &calls,
        )
        .unwrap();
        assert_eq!(result["data"], Value::Null);
        assert_eq!(result["errors"][0]["extensions"]["code"], "input_non_null");
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}

#[rstest::rstest]
#[case::empty(json!({}), "input_one_of", json!(["choice"]))]
#[case::multiple_values(json!({"id": "1", "count": 2}), "input_one_of", json!(["choice"]))]
#[case::extra_null(json!({"id": "1", "count": null}), "input_one_of", json!(["choice"]))]
#[case::null_field(json!({"id": null}), "input_non_null", json!(["choice", "id"]))]
#[case::unknown_field(json!({"unknown": "1"}), "input_unknown_field", json!(["choice", "unknown"]))]
#[case::wrong_field_type(json!({"id": true}), "input_type", json!(["choice", "id"]))]
#[case::recursive_empty(json!({"next": {}}), "input_one_of", json!(["choice", "next"]))]
#[case::recursive_list(json!({"children": [{"id": "1"}, {}]}), "input_one_of", json!(["choice", "children", 1]))]
#[case::list_item_type(json!({"numbers": ["bad"]}), "input_type", json!(["choice", "numbers", 0]))]
#[case::required_object_field(json!({"details": {}}), "input_required", json!(["choice", "details", "name"]))]
#[case::wrong_type(json!([]), "input_type", json!(["choice"]))]
#[case::null(json!(null), "input_non_null", json!(["choice"]))]
fn invalid_one_of_variables_fail_before_execution_with_nested_paths(
    #[case] input: Value,
    #[case] code: &str,
    #[case] path: Value,
    #[values(false, true)] interpreted: bool,
) {
    let calls = AtomicUsize::new(0);
    let error = run(interpreted, "Choose", &json!({"choice": input}), &calls).unwrap_err();
    assert_eq!(error.code(), code);
    assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[rstest::rstest]
fn invalid_one_of_custom_scalar_fails_before_execution(#[values(false, true)] interpreted: bool) {
    let calls = AtomicUsize::new(0);
    assert!(
        run(
            interpreted,
            "Choose",
            &json!({"choice": {"positive": 0}}),
            &calls
        )
        .is_err()
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn one_of_counts_supplied_keys_before_omitting_missing_variable_values() {
    use gqlift::wiring::input::{Type, Value, coerce_input};
    let descriptor = Type::Object(|| {
        schema::dynamic::METADATA
            .input_objects
            .iter()
            .copied()
            .find(|object| object.name == "Choice")
            .unwrap()
    });
    for (fields, code, path) in [
        (
            vec![(Cow::Borrowed("id"), Input::Missing)],
            "input_non_null",
            json!(["choice", "id"]),
        ),
        (
            vec![
                (
                    Cow::Borrowed("id"),
                    Input::Value(Value::Text(Cow::Borrowed("1"))),
                ),
                (Cow::Borrowed("count"), Input::Missing),
            ],
            "input_one_of",
            json!(["choice"]),
        ),
        (
            vec![
                (
                    Cow::Borrowed("id"),
                    Input::Value(Value::Text(Cow::Borrowed("1"))),
                ),
                (
                    Cow::Borrowed("id"),
                    Input::Value(Value::Text(Cow::Borrowed("2"))),
                ),
            ],
            "input_duplicate_field",
            json!(["choice", "id"]),
        ),
    ] {
        let error = coerce_input(
            "choice",
            &descriptor,
            Input::Value(Value::Object(fields)),
            || Input::Missing,
        )
        .unwrap_err();
        assert_eq!(error.code(), code);
        assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
    }
}

#[test]
fn standalone_one_of_decode_shares_conversion_with_cached_binding() {
    use gqlift::wiring::input;
    let definition = schema::dynamic::METADATA
        .input_objects
        .iter()
        .copied()
        .find(|definition| definition.name == "Choice")
        .unwrap();
    let variables = json!({"next":{"positive":7}});
    let value = input::coerce_input(
        "choice",
        &gqlift::dynamic::InputType::Object(definition),
        Input::Value(input::from_json(&variables)),
        || Input::Missing,
    )
    .unwrap();
    let decoded =
        input::required_with::<schema::inputs::values::Codec_Choice>("choice", value).unwrap();
    assert_eq!(choice(&decoded), variables);
}
