//! Custom codecs share exact numeric boundaries, borrowing, and completion.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Exercise generated asynchronous resolver contracts."
)]

#[path = "support/providers.rs"]
mod providers;

use std::{
    assert_matches,
    borrow::Cow,
    num::NonZeroU32,
    sync::atomic::{AtomicUsize, Ordering},
};

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    input::Input,
    scalar::{self, Scalar},
    scalars::{BoundedI32, BoundedU32, BoundedU64},
};
use serde_json::{Value, json};

#[path = "support/execution.rs"]
mod execution;
#[path = "support/response.rs"]
mod response;

pub(crate) mod schema {
    gqlift::include_schema!("custom-scalars.rs");

    #[cfg(test)]
    pub(crate) fn decode_cached_filter_without_its_store() -> Result<(), gqlift::input::InputError>
    {
        use gqlift::wiring::input::{self, Input};
        let mut scalars = __gqlift_scalar_inputs::Store::default();
        let value = input::coerce_input_cached(
            "input",
            &input::Type::Object(inputs::TYPE_Filter),
            Input::Value(input::Value::Object(vec![])),
            || Input::Missing,
            &mut scalars,
        )?;
        input::required_with::<inputs::values::Codec_Filter>("input", value).map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn decode_reference_with_the_wrong_scalar() -> Result<(), gqlift::input::InputError>
    {
        use gqlift::wiring::input::{self, CachedDecode as _, Input};
        let mut scalars = __gqlift_scalar_inputs::Store::default();
        let percentage = dynamic::METADATA
            .scalars
            .iter()
            .find(|scalar| scalar.name == "Percentage")
            .unwrap();
        let value = input::coerce_input_cached(
            "value",
            &input::Type::Custom(percentage),
            Input::Value(input::Value::Int(50)),
            || Input::Missing,
            &mut scalars,
        )?;
        let Input::Value(value) = value else {
            unreachable!("provided scalar")
        };
        __gqlift_scalar_inputs::Codec_PositiveU32::decode_cached(value, &scalars).map(|_| ())
    }
}

/// A text codec retaining borrowed input and output.
pub struct Label;
#[derive(Debug)]
struct EmptyLabel;
impl std::fmt::Display for EmptyLabel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Label must not be empty.")
    }
}
impl std::error::Error for EmptyLabel {}

impl Scalar for Label {
    type Value<'a> = Cow<'a, str>;
    fn parse(value: scalar::Value<'_>) -> Result<Cow<'_, str>, scalar::Error> {
        match value {
            scalar::Value::String(value) if !value.is_empty() => Ok(value),
            scalar::Value::String(_) => Err(scalar::Error::Custom {
                source: Box::new(EmptyLabel),
            }),
            value => Err(scalar::Error::Type {
                expected: scalar::Kind::String,
                actual: value.kind(),
            }),
        }
    }
    fn serialize(value: Self::Value<'_>) -> Result<scalar::Value<'_>, scalar::Error> {
        Self::parse(scalar::Value::String(value)).map(scalar::Value::String)
    }
    fn borrow<'a, 'input: 'a>(value: &'a Cow<'input, str>) -> Cow<'a, str> {
        Cow::Borrowed(value.as_ref())
    }
}

/// An unchecked Rust value whose codec enforces its output domain.
pub struct RejectNegative;
impl Scalar for RejectNegative {
    type Value<'a> = i64;
    fn parse(value: scalar::Value<'_>) -> Result<i64, scalar::Error> {
        let value = value.integer()?;
        i64::try_from(value)
            .ok()
            .filter(|value| *value >= 0)
            .ok_or(scalar::Error::Range {
                value,
                minimum: 0,
                maximum: i64::MAX.into(),
            })
    }
    fn serialize<'a>(value: i64) -> Result<scalar::Value<'a>, scalar::Error> {
        Self::parse(scalar::Value::Integer(value.into()))
            .map(|value| scalar::Value::Integer(value.into()))
    }
    fn borrow<'a, 'input: 'a>(value: &'a i64) -> i64 {
        *value
    }
}

/// An object scalar retaining nested text and key borrows.
pub struct JsonObject;
thread_local! {
    static OBJECT_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
pub(crate) fn reset_object_parses() {
    OBJECT_PARSES.set(0);
}
pub(crate) fn object_parses() -> usize {
    OBJECT_PARSES.get()
}

impl Scalar for JsonObject {
    type Value<'a> = scalar::Value<'a>;
    fn parse(value: scalar::Value<'_>) -> Result<Self::Value<'_>, scalar::Error> {
        OBJECT_PARSES.set(OBJECT_PARSES.get() + 1);
        if matches!(value, scalar::Value::Object(_)) {
            Ok(value)
        } else {
            Err(scalar::Error::Type {
                expected: scalar::Kind::Object,
                actual: value.kind(),
            })
        }
    }
    fn serialize(value: Self::Value<'_>) -> Result<scalar::Value<'_>, scalar::Error> {
        if matches!(value, scalar::Value::Object(_)) {
            Ok(value)
        } else {
            Err(scalar::Error::Type {
                expected: scalar::Kind::Object,
                actual: value.kind(),
            })
        }
    }
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        value.as_borrowed()
    }
}

/// A scalar whose wire representation is exactly two bounded integers.
pub struct Coordinates;
impl Scalar for Coordinates {
    type Value<'a> = [i128; 2];
    fn parse(value: scalar::Value<'_>) -> Result<Self::Value<'_>, scalar::Error> {
        let scalar::Value::List(values) = value else {
            return Err(scalar::Error::Type {
                expected: scalar::Kind::List,
                actual: value.kind(),
            });
        };
        let values: [scalar::Value<'_>; 2] =
            values.try_into().map_err(|_| scalar::Error::Custom {
                source: Box::new(std::io::Error::other("Expected exactly two coordinates.")),
            })?;
        let mut result = [0; 2];
        for (index, value) in values.into_iter().enumerate() {
            let coordinate = value
                .integer()
                .and_then(|value| {
                    if (-90..=90).contains(&value) {
                        Ok(value)
                    } else {
                        Err(scalar::Error::Range {
                            value,
                            minimum: -90,
                            maximum: 90,
                        })
                    }
                })
                .map_err(|error| error.under(gqlift::PathSegment::Index(index)))?;
            result[index] = coordinate;
        }
        Ok(result)
    }
    fn serialize(value: Self::Value<'_>) -> Result<scalar::Value<'_>, scalar::Error> {
        let value = scalar::Value::List(value.into_iter().map(scalar::Value::Integer).collect());
        Self::parse(value.clone())?;
        Ok(value)
    }
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        *value
    }
}

fn invalid_object(value: scalar::Value<'static>) -> scalar::Value<'static> {
    scalar::Value::Object(vec![(
        Cow::Borrowed("nested"),
        scalar::Value::List(vec![value]),
    )])
}

struct Item {
    value: NonZeroU32,
    label: Cow<'static, str>,
}
struct Api;
impl schema::Schema for Api {
    type Request = AtomicUsize;
    type Loaders = ();
}

impl schema::Models for Api {
    type Item = Item;
}
impl schema::objects::item::Resolvers for Api {
    schema::objects::item::fields!(value, label);
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_object<'a>(
        &'a self,
        cx: schema::objects::query::context::Object<'a, Self>,
    ) -> gqlift::Result<scalar::Value<'a>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(JsonObject::borrow(cx.args.value))
    }
    async fn resolve_objects<'a>(
        &'a self,
        cx: schema::objects::query::context::Objects<'a, Self>,
    ) -> gqlift::Result<Vec<scalar::Value<'a>>> {
        Ok(cx.args.values.iter().map(JsonObject::borrow).collect())
    }
    async fn resolve_coordinates<'a>(
        &'a self,
        cx: schema::objects::query::context::Coordinates<'a, Self>,
    ) -> gqlift::Result<[i128; 2]> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(*cx.args.value)
    }
    async fn resolve_filtered_object<'a>(
        &'a self,
        cx: schema::objects::query::context::FilteredObject<'a, Self>,
    ) -> gqlift::Result<scalar::Value<'a>> {
        Ok(JsonObject::borrow(&cx.args.input.payload))
    }
    async fn resolve_bad_object<'a>(
        &'a self,
        _: schema::objects::query::context::BadObject<'a, Self>,
    ) -> gqlift::Result<Option<scalar::Value<'a>>> {
        Ok(Some(invalid_object(scalar::Value::Float(f64::NAN))))
    }
    async fn resolve_bad_large_object<'a>(
        &'a self,
        _: schema::objects::query::context::BadLargeObject<'a, Self>,
    ) -> gqlift::Result<Option<scalar::Value<'a>>> {
        Ok(Some(invalid_object(scalar::Value::Integer(i128::MAX))))
    }
    async fn resolve_bad_objects<'a>(
        &'a self,
        _: schema::objects::query::context::BadObjects<'a, Self>,
    ) -> gqlift::Result<Option<Vec<Option<scalar::Value<'a>>>>> {
        Ok(Some(vec![
            Some(scalar::Value::Object(vec![])),
            Some(invalid_object(scalar::Value::Float(f64::INFINITY))),
        ]))
    }
    async fn resolve_bad_object_required<'a>(
        &'a self,
        _: schema::objects::query::context::BadObjectRequired<'a, Self>,
    ) -> gqlift::Result<scalar::Value<'a>> {
        Ok(invalid_object(scalar::Value::Float(f64::NAN)))
    }
    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::query::context::Echo<'a, Self>,
    ) -> gqlift::Result<NonZeroU32> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(*cx.args.value)
    }
    async fn resolve_optional<'a>(
        &'a self,
        cx: schema::objects::query::context::Optional<'a, Self>,
    ) -> gqlift::Result<Option<NonZeroU32>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(match cx.args.value {
            Input::Value(value) => Some(*value),
            Input::Null => None,
            Input::Missing => NonZeroU32::new(3),
        })
    }
    async fn resolve_defaulted<'a>(
        &'a self,
        cx: schema::objects::query::context::Defaulted<'a, Self>,
    ) -> gqlift::Result<Option<NonZeroU32>> {
        Ok(cx.args.value.copied())
    }
    async fn resolve_invalid_default<'a>(
        &'a self,
        cx: schema::objects::query::context::InvalidDefault<'a, Self>,
    ) -> gqlift::Result<Option<NonZeroU32>> {
        cx.request.fetch_add(100, Ordering::Relaxed);
        Ok(cx.args.value.copied())
    }
    async fn resolve_percent<'a>(
        &'a self,
        cx: schema::objects::query::context::Percent<'a, Self>,
    ) -> gqlift::Result<BoundedU32<0, 100>> {
        Ok(*cx.args.value)
    }
    async fn resolve_signed<'a>(
        &'a self,
        cx: schema::objects::query::context::Signed<'a, Self>,
    ) -> gqlift::Result<BoundedI32<-5, 5>> {
        Ok(*cx.args.value)
    }
    async fn resolve_huge<'a>(
        &'a self,
        cx: schema::objects::query::context::Huge<'a, Self>,
    ) -> gqlift::Result<BoundedU64<0, { u64::MAX }>> {
        Ok(*cx.args.value)
    }
    async fn resolve_label<'a>(
        &'a self,
        cx: schema::objects::query::context::Label<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Label::borrow(cx.args.value))
    }
    async fn resolve_labels<'a>(
        &'a self,
        cx: schema::objects::query::context::Labels<'a, Self>,
    ) -> gqlift::Result<Vec<Cow<'a, str>>> {
        Ok(cx.args.values.iter().map(Label::borrow).collect())
    }
    async fn resolve_nested<'a>(
        &'a self,
        cx: schema::objects::query::context::Nested<'a, Self>,
    ) -> gqlift::Result<Vec<Option<NonZeroU32>>> {
        cx.request.fetch_add(1, Ordering::Relaxed);
        Ok(cx.args.input.values.clone())
    }
    async fn resolve_item<'a>(
        &'a self,
        _: schema::objects::query::context::Item<'a, Self>,
    ) -> gqlift::Result<Item> {
        Ok(Item {
            value: NonZeroU32::new(u32::MAX).unwrap(),
            label: Cow::Borrowed("model"),
        })
    }
    async fn resolve_bad<'a>(
        &'a self,
        _: schema::objects::query::context::Bad<'a, Self>,
    ) -> gqlift::Result<Option<i64>> {
        Ok(Some(-1))
    }
    async fn resolve_bad_list<'a>(
        &'a self,
        _: schema::objects::query::context::BadList<'a, Self>,
    ) -> gqlift::Result<Option<Vec<Option<i64>>>> {
        Ok(Some(vec![Some(1), Some(-1)]))
    }
    async fn resolve_bad_required<'a>(
        &'a self,
        _: schema::objects::query::context::BadRequired<'a, Self>,
    ) -> gqlift::Result<i64> {
        Ok(-1)
    }
}

const OPERATIONS: &str = include_str!("../custom-scalar-operations.graphql");
fn run(name: &str, variables: &Value, dynamic: bool, calls: &AtomicUsize) -> Vec<u8> {
    block_on(execution::run::<schema::Definition, _>(
        &Api,
        ResolverContext::borrowed(calls, &()),
        dynamic,
        OPERATIONS,
        name,
        variables,
    ))
    .unwrap()
}
fn both(name: &str, variables: &Value) -> Value {
    let calls = AtomicUsize::new(0);
    let registered = run(name, variables, false, &calls);
    let dynamic = run(name, variables, true, &calls);
    response::assert_equivalent(&registered, &dynamic);
    serde_json::from_slice(&registered).unwrap()
}

#[test]
fn shared_decoders_preserve_field_types_and_per_selection_values() {
    use std::any::TypeId;

    use schema::objects::query::args::{FilteredObject, Nested};

    assert_ne!(
        TypeId::of::<FilteredObject<'static>>(),
        TypeId::of::<Nested<'static>>()
    );
    assert_eq!(
        both(
            "SharedFilters",
            &json!({
                "a": {"values": [1, null], "payload": {"label": "first"}},
                "b": {"values": [42], "payload": {"label": "second"}}
            })
        ),
        json!({"data": {"filteredObject": {"label": "first"}, "nested": [42], "other": [1, null]}})
    );
}

#[test]
fn exact_boundaries_and_literals_round_trip_on_both_paths() {
    let int_max = u32::try_from(i32::MAX).unwrap();
    for value in [1, int_max, int_max + 1, u32::MAX] {
        assert_eq!(
            both("Echo", &json!({"value": value})),
            json!({"data":{"echo":value}})
        );
    }
    for (percentage, signed) in [(0, -5), (100, 5)] {
        assert_eq!(
            both(
                "Bounds",
                &json!({"percentage":percentage,"signed":signed,"huge":u64::MAX})
            ),
            json!({"data":{"percent":percentage,"signed":signed,"huge":u64::MAX}})
        );
    }
    assert_eq!(
        both("Literals", &json!({})),
        json!({"data":{"echo":u32::MAX,"percent":100,"signed":-5,"huge":u64::MAX,"label":"literal","labels":["one","two"],"item":{"value":u32::MAX,"label":"model"}}})
    );
}

#[test]
fn numeric_literals_and_variables_keep_distinct_coercion_rules() {
    assert_eq!(
        both("ExactHugeLiteral", &json!({})),
        json!({"data":{"huge":9_007_199_254_740_993_u64}})
    );
    let overflow = both("OverflowHugeLiteral", &json!({}));
    assert_eq!(overflow["errors"][0]["extensions"]["code"], "scalar_range");
    assert_eq!(overflow["errors"][0]["path"], json!(["huge"]));
    assert_eq!(overflow["data"], Value::Null);

    for (token, expected) in [
        ("9007199254740991.0", Ok(9_007_199_254_740_991_u64)),
        ("9007199254740993", Ok(9_007_199_254_740_993)),
        ("9007199254740993.0", Err("scalar_type")),
        ("9007199254740993e0", Err("scalar_type")),
        ("1.00000000000000001", Err("scalar_type")),
        ("10.0e-1", Ok(1)),
        ("18446744073709551615", Ok(u64::MAX)),
        ("18446744073709551616", Err("scalar_range")),
    ] {
        let body = format!(r#"{{"percentage":0,"signed":0,"huge":{token}}}"#);
        for variables in providers::Providers::parse(&body).all() {
            for dynamic in [false, true] {
                let result = block_on(execution::run::<schema::Definition, _>(
                    &Api,
                    ResolverContext::borrowed(&AtomicUsize::new(0), &()),
                    dynamic,
                    OPERATIONS,
                    "Bounds",
                    variables,
                ));
                match expected {
                    Ok(value) => {
                        let response: Value = serde_json::from_slice(&result.unwrap()).unwrap();
                        assert_eq!(response["data"]["huge"].as_u64(), Some(value), "{token}");
                    }
                    Err(code) => {
                        let error = result.unwrap_err();
                        assert_eq!(error.code(), code, "{token}");
                        assert_eq!(serde_json::to_value(error.path()).unwrap(), json!(["huge"]));
                    }
                }
            }
        }
    }
}

#[test]
fn invalid_variables_fail_before_resolvers_and_keep_nested_paths() {
    let calls = AtomicUsize::new(0);
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    for (name, variables, expected_path) in [
        ("Coordinates", json!({"value":[1,100]}), json!(["value", 1])),
        ("Coordinates", json!({"value":[1,2.0]}), json!(["value", 1])),
        ("Coordinates", json!({"value":[1]}), json!(["value"])),
        ("Coordinates", json!({"value":1}), json!(["value"])),
        ("Object", json!({"value":[]}), json!(["value"])),
        ("Object", json!({"value":null}), json!(["value"])),
        ("Echo", json!({"value":0}), json!(["value"])),
        ("Echo", json!({"value":-1}), json!(["value"])),
        ("Echo", json!({"value":4_294_967_296_u64}), json!(["value"])),
        ("Echo", json!({"value":1.5}), json!(["value"])),
        ("Echo", json!({"value":"1"}), json!(["value"])),
        ("Echo", json!({"value":true}), json!(["value"])),
        (
            "Bounds",
            json!({"percentage":101,"signed":0,"huge":1}),
            json!(["percentage"]),
        ),
        (
            "Bounds",
            json!({"percentage":1,"signed":-6,"huge":1}),
            json!(["signed"]),
        ),
        (
            "Nested",
            json!({"input":{"next":{"values":[1,0]}}}),
            json!(["input", "next", "values", 1]),
        ),
        (
            "Text",
            json!({"value":"ok","values":[""]}),
            json!(["values", 0]),
        ),
    ] {
        let plan = interpreter.prepare(OPERATIONS, Some(name)).unwrap();
        let error = schema::dynamic::decode(&plan, &variables).err().unwrap();
        assert_eq!(serde_json::to_value(error.path()).unwrap(), expected_path);
        let mut output = Vec::new();
        let error = block_on(
            schema::registered::Operation::by_name(name)
                .unwrap()
                .run_into(
                    &Api,
                    ResolverContext::borrowed(&calls, &()),
                    &variables,
                    &mut output,
                ),
        )
        .unwrap_err();
        let gqlift::operation::Error::Input { source: error } = error else {
            panic!("expected input failure");
        };
        assert_eq!(serde_json::to_value(error.path()).unwrap(), expected_path);
        assert_eq!(output, [] as [u8; 0]);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[test]
fn presence_defaults_and_list_singletons_use_shared_coercion() {
    assert_eq!(both("Optional", &json!({})), json!({"data":{"optional":3}}));
    assert_eq!(
        both("Optional", &json!({"value":null})),
        json!({"data":{"optional":null}})
    );
    assert_eq!(
        both("Echo", &json!({"value":1.0})),
        json!({"data":{"echo":1}})
    );
    assert_eq!(
        both("Nested", &json!({"input":{}})),
        json!({"data":{"nested":[1]}})
    );
    assert_eq!(
        both("Nested", &json!({"input":{"values":u32::MAX}})),
        json!({"data":{"nested":[u32::MAX]}})
    );
    assert_eq!(
        both("Nested", &json!({"input":{"values":[1,null,u32::MAX]}})),
        json!({"data":{"nested":[1,null,u32::MAX]}})
    );
    let result = both("Defaults", &json!({}));
    assert_eq!(
        result["data"],
        json!({"defaulted":7,"explicit":null,"invalidDefault":null})
    );
    assert_eq!(result["errors"][0]["extensions"]["code"], "scalar_range");
}

#[test]
fn literal_and_output_failures_follow_field_nullability() {
    let result = both("InvalidLiteral", &json!({}));
    assert_eq!(result["data"], json!({"optional":null,"echo":1}));
    assert_eq!(result["errors"][0]["path"], json!(["optional"]));
    let result = both("FloatLiteral", &json!({}));
    assert_eq!(result["errors"][0]["extensions"]["code"], "scalar_type");
    let result = both("BadOutput", &json!({}));
    assert_eq!(result["data"], json!({"bad":null,"badList":[1,null]}));
    assert_eq!(result["errors"][0]["path"], json!(["bad"]));
    assert_eq!(result["errors"][1]["path"], json!(["badList", 1]));
    let result = both("RequiredOutput", &json!({}));
    assert_eq!(result["data"], Value::Null);
}

#[test]
fn native_values_and_borrowed_text_use_concrete_rust_types() {
    use schema::objects::query::Resolvers as _;
    let calls = AtomicUsize::new(0);
    let inputs = schema::operations::echo::bind(
        schema::operations::echo::Variables::builder()
            .value(NonZeroU32::new(u32::MAX).unwrap())
            .build(),
    )
    .unwrap();
    let mut storage = schema::operations::echo::Storage::<Api>::default();
    let mut output = Vec::new();
    block_on(schema::operations::echo::execute(
        &Api,
        ResolverContext::borrowed(&calls, &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut output)
    .unwrap();
    assert_eq!(output, b"{\"data\":{\"echo\":4294967295}}");

    let text = String::from("borrowed ☃");
    let variables = json!({"value":text,"values":["one"]});
    let inputs = schema::operations::text::decode(&variables).unwrap();
    let label = Label::parse(scalar::Value::String(Cow::Borrowed(
        variables["value"].as_str().unwrap(),
    )))
    .unwrap();
    let result = block_on(Api.resolve_label(schema::objects::query::context::Label {
        parent: (),
        args: schema::objects::query::args::Label::new(&label),
        request: &calls,
        loaders: &(),
        response: &gqlift::ResponsePolicy::STREAM,
    }))
    .unwrap();
    assert_matches!(result, Cow::Borrowed(_));
    assert_eq!(result.as_ptr(), label.as_ptr());
    let mut storage = schema::operations::text::Storage::<Api>::default();
    let mut output = Vec::new();
    block_on(schema::operations::text::execute(
        &Api,
        ResolverContext::borrowed(&calls, &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut output)
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!({"data":{"label":text,"labels":["one"]}})
    );

    let input = schema::inputs::Filter::builder()
        .values(vec![Some(NonZeroU32::new(8).unwrap())])
        .next(Input::Value(Box::new(
            schema::inputs::Filter::builder().build(),
        )))
        .build();
    schema::operations::nested::bind(
        schema::operations::nested::Variables::builder()
            .input(input)
            .build(),
    )
    .unwrap();
}

#[test]
fn native_scalar_failures_keep_variable_object_and_list_paths() {
    let error = schema::operations::text::bind(
        schema::operations::text::Variables::builder()
            .value(Cow::Borrowed("ok"))
            .values(vec![Cow::Borrowed("")])
            .build(),
    )
    .unwrap_err();
    assert_eq!(error.code(), "scalar_value");
    assert_eq!(
        serde_json::to_value(error.path()).unwrap(),
        json!(["values", 0])
    );
    let input = schema::inputs::Filter::builder()
        .next(Input::Value(Box::new(
            schema::inputs::Filter::builder()
                .label(Cow::Borrowed(""))
                .build(),
        )))
        .build();
    let error = schema::operations::nested::bind(
        schema::operations::nested::Variables::builder()
            .input(input)
            .build(),
    )
    .unwrap_err();
    assert_eq!(
        serde_json::to_value(error.path()).unwrap(),
        json!(["input", "next", "label"])
    );
}

fn cause<'a, T: std::error::Error + 'static>(
    mut error: &'a (dyn std::error::Error + 'static),
) -> Option<&'a T> {
    loop {
        if let Some(error) = error.downcast_ref::<T>() {
            return Some(error);
        }
        error = error.source()?;
    }
}

#[test]
fn input_failures_retain_codec_bounds_custom_causes_and_public_messages() {
    let variables = json!({"value":0});
    let error = schema::operations::echo::decode(&variables).unwrap_err();
    assert_matches!(cause::<scalar::Error>(&error), Some(scalar::Error::Range {
        value: 0, minimum: 1, maximum,
    }) if *maximum == i128::from(u32::MAX));
    assert_eq!(
        error.message(),
        "Integer 0 is outside 1 through 4294967295."
    );
    assert!(!error.to_string().contains("4294967295"));
    let copied = error.clone();
    assert!(std::ptr::eq(
        cause::<scalar::Error>(&error).unwrap(),
        cause::<scalar::Error>(&copied).unwrap()
    ));

    let variables = json!({"value":"","values":["ok"]});
    let error = schema::operations::text::decode(&variables).unwrap_err();
    assert!(cause::<EmptyLabel>(&error).is_some());
    let error = schema::operations::text::bind(
        schema::operations::text::Variables::builder()
            .value(Cow::Borrowed(""))
            .values(vec![Cow::Borrowed("ok")])
            .build(),
    )
    .unwrap_err();
    assert!(cause::<EmptyLabel>(&error).is_some());

    let variables = json!({"input":{"next":{"values":[0]}}});
    let error = schema::operations::nested::decode(&variables).unwrap_err();
    assert_matches!(
        cause::<scalar::Error>(&error),
        Some(scalar::Error::Range { value: 0, .. })
    );
    assert_eq!(
        serde_json::to_value(error.path()).unwrap(),
        json!(["input", "next", "values", 0])
    );
}

#[test]
fn argument_failures_retain_codec_causes_through_both_execution_paths() {
    let calls = AtomicUsize::new(0);
    let variables = json!({});
    let inputs = schema::operations::invalid_literal::decode(&variables).unwrap();
    let mut storage = schema::operations::invalid_literal::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&calls, &());
    let response = block_on(schema::operations::invalid_literal::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let registered = response.errors()[0].error.clone();
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(OPERATIONS, Some("InvalidLiteral"))
        .unwrap();
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&calls, &());
    let response = block_on(schema::dynamic::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    for error in [&registered, &response.errors()[0].error] {
        assert_matches!(
            cause::<scalar::Error>(error),
            Some(scalar::Error::Range {
                value: 0,
                minimum: 1,
                ..
            })
        );
        assert_eq!(
            error.message(),
            "Integer 0 is outside 1 through 4294967295."
        );
    }
}

#[test]
fn custom_scalars_retain_introspection_metadata() {
    assert!(
        schema::dynamic::METADATA
            .scalars
            .iter()
            .any(|definition| definition.name == "Unused")
    );
    assert!(
        schema::dynamic::METADATA
            .enums
            .iter()
            .any(|definition| definition.name == "UnusedEnum")
    );
    assert_eq!(
        both("Introspection", &json!({})),
        json!({"data":{"__type":{"kind":"SCALAR","name":"Percentage","specifiedByURL":"https://example.com/scalars/percentage"}}})
    );
}

#[test]
fn structured_scalars_round_trip_variables_literals_defaults_and_wrappers() {
    let object = json!({"nested":[null, {"text":"borrowed ☃", "integer":u64::MAX, "float":1.25, "boolean":false}], "escaped\"key":"line\nvalue"});
    assert_eq!(
        both("Object", &json!({"value":object})),
        json!({"data":{"object":object}})
    );
    assert_eq!(
        both("Objects", &json!({"values":object})),
        json!({"data":{"objects":[object]}})
    );
    assert_eq!(
        both("Objects", &json!({"values":[{}, object]})),
        json!({"data":{"objects":[{}, object]}})
    );
    assert_eq!(
        both("StructuredLiterals", &json!({})),
        json!({"data":{
            "object":{"nested":[null,{"text":"literal","integer":u64::MAX,"float":-0.0,"boolean":true}]},
            "coordinates":[3,4]
        }})
    );
    assert_eq!(
        both("StructuredDefaults", &json!({})),
        json!({"data":{
            "coordinates":[5,6],"schema":[1,2],"filteredObject":{"default":[null,{"label":"schema"}]}
        }})
    );
    assert_eq!(
        both("Coordinates", &json!({"value":[-90,90]})),
        json!({"data":{"coordinates":[-90,90]}})
    );
    assert_eq!(
        both("ObjectMembers", &json!({"present":{"x":1}})),
        json!({"data":{"object":{
            "provided":{"x":1},"list":[null,{"x":1}]
        }}})
    );
    assert_eq!(
        both("ObjectMembers", &json!({"present":null})),
        json!({"data":{"object":{
            "provided":null,"list":[null,null]
        }}})
    );
}

#[test]
fn structured_native_binding_preserves_borrows_and_relative_input_paths() {
    use gqlift::wiring::input::Codec as _;
    let text = String::from("borrowed");
    let key = String::from("key");
    let object = scalar::Value::Object(vec![(
        Cow::Borrowed(&key),
        scalar::Value::String(Cow::Borrowed(&text)),
    )]);
    let decoded = <gqlift::wiring::input::Custom<JsonObject>>::decode(
        <gqlift::wiring::input::Custom<JsonObject>>::encode(object.clone()).unwrap(),
    )
    .unwrap();
    let scalar::Value::Object(fields) = decoded else {
        panic!("expected object")
    };
    assert_eq!(fields[0].0.as_ptr(), key.as_ptr());
    let scalar::Value::String(value) = &fields[0].1 else {
        panic!("expected string")
    };
    assert_eq!(value.as_ptr(), text.as_ptr());
    let inputs = schema::operations::object::bind(
        schema::operations::object::Variables::builder()
            .value(object)
            .build(),
    )
    .unwrap();
    let mut storage = schema::operations::object::Storage::<Api>::default();
    let mut bytes = Vec::new();
    block_on(schema::operations::object::execute(
        &Api,
        ResolverContext::borrowed(&AtomicUsize::new(0), &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut bytes)
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"data":{"object":{"key":"borrowed"}}})
    );

    let error = schema::operations::coordinates::bind(
        schema::operations::coordinates::Variables::builder()
            .value([1, 100])
            .build(),
    )
    .unwrap_err();
    assert_eq!(error.code(), "scalar_range");
    assert_eq!(error.message(), "Integer 100 is outside -90 through 90.");
    assert_eq!(
        serde_json::to_value(error.path()).unwrap(),
        json!(["value", 1])
    );
    assert_matches!(
        cause::<scalar::Error>(&error),
        Some(scalar::Error::At { .. })
    );
}

#[test]
fn structured_output_errors_null_the_scalar_at_its_graphql_boundary() {
    let result = both("BadStructuredOutput", &json!({}));
    assert_eq!(
        result["data"],
        json!({"badObject":null,"badLargeObject":null,"badObjects":[{},null]})
    );
    for (error, path, code) in [
        (
            &result["errors"][0],
            json!(["badObject"]),
            "nonfinite_float",
        ),
        (
            &result["errors"][1],
            json!(["badLargeObject"]),
            "scalar_range",
        ),
        (
            &result["errors"][2],
            json!(["badObjects", 1]),
            "nonfinite_float",
        ),
    ] {
        assert_eq!(error["path"], path);
        assert_eq!(error["extensions"]["code"], code);
    }
    assert_eq!(
        both("RequiredStructuredOutput", &json!({}))["data"],
        Value::Null
    );
    let result = both("InvalidCoordinates", &json!({}));
    assert_eq!(result["data"], Value::Null);
    assert_eq!(result["errors"][0]["path"], json!(["coordinates"]));
    assert_eq!(result["errors"][0]["extensions"]["code"], "scalar_range");
}

#[test]
fn raw_structured_input_retains_keys_and_text_without_a_json_dom() {
    use gqlift::wiring::input::Codec as _;
    let wire = r#"{"key":["borrowed",null,{"escaped\"key":"line\nvalue"}]}"#;
    let input: gqlift::input::Value<'_> = serde_json::from_str(wire).unwrap();
    let input = gqlift::wiring::input::validate::<JsonObject>(input).unwrap();
    let scalar::Value::Object(fields) =
        <gqlift::wiring::input::Custom<JsonObject>>::decode(input).unwrap()
    else {
        panic!("expected object");
    };
    assert_matches!(&fields[0].0, Cow::Borrowed(_));
    assert_eq!(fields[0].0.as_ptr(), wire[2..].as_ptr());
    let scalar::Value::List(items) = &fields[0].1 else {
        panic!("expected list")
    };
    assert_matches!(&items[0], scalar::Value::String(Cow::Borrowed(_)));
    let scalar::Value::Object(escaped) = &items[2] else {
        panic!("expected object")
    };
    assert_eq!(escaped[0].0, "escaped\"key");
    assert_eq!(
        escaped[0].1,
        scalar::Value::String(Cow::Owned("line\nvalue".to_owned()))
    );
}

#[test]
fn binding_parses_each_scalar_once_across_variable_reuse() {
    let variables = json!({"value":{"nested":[null,{"text":"borrowed"}]}});
    for (name, registered) in [
        ("Object", false),
        ("Object", true),
        ("SharedObject", false),
        ("SharedObject", true),
    ] {
        reset_object_parses();
        if registered {
            match name {
                "Object" => {
                    schema::operations::object::decode(&variables).unwrap();
                }
                _ => {
                    schema::operations::shared_object::decode(&variables).unwrap();
                }
            }
        } else {
            let interpreter =
                gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
            let plan = interpreter.prepare(OPERATIONS, Some(name)).unwrap();
            schema::dynamic::decode(&plan, &variables).unwrap();
        }
        assert_eq!(object_parses(), 1, "{name}, registered={registered}");
    }
    reset_object_parses();
    let inputs = schema::operations::shared_object::bind(
        schema::operations::shared_object::Variables::builder()
            .value(scalar::Value::Object(vec![(
                Cow::Owned("owned".to_owned()),
                scalar::Value::String(Cow::Owned("text".to_owned())),
            )]))
            .build(),
    )
    .unwrap();
    assert_eq!(object_parses(), 1);
    let mut storage = schema::operations::shared_object::Storage::<Api>::default();
    let mut bytes = Vec::new();
    let calls = AtomicUsize::new(0);
    block_on(schema::operations::shared_object::execute(
        &Api,
        ResolverContext::borrowed(&calls, &()),
        &inputs,
        &mut storage,
    ))
    .encode_into(&mut bytes)
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"data":{
            "first":{"owned":"text"}, "second":{"owned":"text"}
        }})
    );
    reset_object_parses();
    schema::operations::structured_literals::decode(&json!({})).unwrap();
    assert_eq!(object_parses(), 1);
    reset_object_parses();
    schema::operations::structured_defaults::decode(&json!({})).unwrap();
    assert_eq!(object_parses(), 1);
    reset_object_parses();
    schema::operations::objects::decode(&json!({"values":[{},{}]})).unwrap();
    assert_eq!(object_parses(), 2);
}

#[test]
fn cached_variables_expand_inside_new_scalar_literals_and_remain_request_local() {
    for value in [json!({"x":1}), json!({"x":2})] {
        assert_eq!(
            both("SharedObject", &json!({"value":value})),
            json!({"data":{"first":value,"second":value}})
        );
        reset_object_parses();
        schema::operations::object_members::decode(&json!({"present":value})).unwrap();
        assert_eq!(
            object_parses(),
            2,
            "one supplied scalar and one new object literal"
        );
    }
}

#[test]
fn standalone_generated_decode_handles_custom_scalars_without_a_cache() {
    use gqlift::wiring::input;
    let definition = schema::dynamic::METADATA
        .input_objects
        .iter()
        .copied()
        .find(|definition| definition.name == "Filter")
        .unwrap();
    let variables =
        json!({"values":[1,2], "payload":{"items":[null,"text"]}, "next":{"label":"nested"}});
    let value = input::coerce_input(
        "input",
        &gqlift::dynamic::InputType::Object(definition),
        Input::Value(input::from_json(&variables)),
        || Input::Missing,
    )
    .unwrap();
    let decoded =
        input::required_with::<schema::inputs::values::Codec_Filter>("input", value).unwrap();
    assert_eq!(decoded.values, vec![NonZeroU32::new(1), NonZeroU32::new(2)]);
    assert_eq!(
        decoded.payload,
        scalar::Value::Object(vec![(
            Cow::Borrowed("items"),
            scalar::Value::List(vec![
                scalar::Value::Null,
                scalar::Value::String(Cow::Borrowed("text"))
            ])
        )])
    );
    let Input::Value(next) = decoded.next else {
        panic!("provided next")
    };
    assert_eq!(next.label, Input::Value(Cow::Borrowed("nested")));
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(
    expected = "Input binding invariant violated: cached scalar index outside its column"
)]
fn generated_standalone_decode_detects_cached_value_mixups() {
    schema::decode_cached_filter_without_its_store().unwrap();
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(
    expected = "Input binding invariant violated: cached scalar belongs to another column"
)]
fn generated_cached_decode_detects_wrong_columns() {
    schema::decode_reference_with_the_wrong_scalar().unwrap();
}

#[cfg(not(debug_assertions))]
#[test]
fn generated_binding_mixups_return_sanitized_internal_errors() {
    for error in [
        schema::decode_cached_filter_without_its_store().unwrap_err(),
        schema::decode_reference_with_the_wrong_scalar().unwrap_err(),
    ] {
        assert_eq!(error.code(), "internal_error");
        assert_eq!(error.message(), "Internal input binding error.");
    }
}
