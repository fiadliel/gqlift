//! Input object presence, defaults, recursion, and patch mutations on both paths.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "The fixture retains async resolver contracts."
)]

use std::{
    borrow::Cow,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    input::{Input, InputError},
};
#[path = "support/execution.rs"]
mod execution;

#[path = "support/nested_inputs.rs"]
mod nested_inputs;

#[path = "support/response.rs"]
mod response;
use response::encode;
mod schema {
    gqlift::include_schema!("input-objects.rs");
}
use schema::enums::Status;

#[derive(Clone)]
struct Person {
    id: String,
    name: Option<String>,
    status: Option<Status>,
}
struct State {
    person: Mutex<Person>,
    calls: AtomicUsize,
}
impl Default for State {
    fn default() -> Self {
        Self {
            person: Mutex::new(Person {
                id: "1".into(),
                name: Some("Ada".into()),
                status: Some(Status::Active),
            }),
            calls: AtomicUsize::new(0),
        }
    }
}
struct Api;
impl schema::Schema for Api {
    type Request = State;
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
}
fn presence<T>(input: &Input<T>) -> &'static str {
    match input {
        Input::Missing => "missing",
        Input::Null => "null",
        Input::Value(_) => "value",
    }
}
fn patch_ids(input: &schema::inputs::values::Patch<'_>) -> Vec<String> {
    let mut ids = vec![input.id.to_string()];
    if let Input::Value(child) = &input.child {
        ids.extend(patch_ids(child));
    }
    if let Input::Value(related) = &input.related {
        for child in related {
            ids.extend(patch_ids(child));
        }
    }
    ids
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_inspect<'a>(
        &'a self,
        cx: schema::objects::query::context::Inspect<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        let input = cx.args.input;
        if input.id == "keywords" {
            assert_eq!(cx.args.r#type, Input::Value("text"));
            assert_eq!(cx.args.self_, Input::Value("self"));
        }
        let address = input.address.as_ref().map(
            |address| serde_json::json!({"postcode": address.postcode, "country": address.country}),
        );
        let flag = cx.args.flag.map(|flag| serde_json::json!({"enabled": flag.enabled, "next": flag.next.as_ref().into_option().and_then(|next| next.enabled)}));
        Ok(Cow::Owned(serde_json::json!({
            "ids": patch_ids(input), "name": presence(&input.name), "status": input.status.map(Status::as_str),
            "addressPresence": presence(&input.address), "address": address.into_option(),
            "tags": input.tags, "requiredDefault": input.required_default,
            "relatedDefaults": input.related.as_ref().into_option().map(|items| items.iter().map(|item| item.required_default).collect::<Vec<_>>()),
            "home": input.home.as_ref().map(|home| serde_json::json!({"postcode":home.postcode,"country":home.country})),
            "flag": flag.into_option(),
            "fallback": cx.args.fallback.map(|address| address.postcode.as_ref()),
            "items": cx.args.items.into_option().map(|items| items.iter().map(|address| address.postcode.as_ref()).collect::<Vec<_>>()),
        }).to_string()))
    }
    async fn resolve_postcode<'a>(
        &'a self,
        cx: schema::objects::query::context::Postcode<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Cow::Borrowed(cx.args.input.postcode.as_ref()))
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_update_person<'a>(
        &'a self,
        cx: schema::objects::mutation::context::UpdatePerson<'a, Self>,
    ) -> gqlift::Result<Person> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        let input = cx.args.input;
        let mut person = cx.request.person.lock().unwrap();
        person.id = input.id.to_string();
        match &input.name {
            Input::Missing => {}
            Input::Null => person.name = None,
            Input::Value(name) => person.name = Some(name.to_string()),
        }
        person.status = input.status;
        Ok(person.clone())
    }
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id, name, status);
}
async fn run(
    interpreted: bool,
    name: &str,
    state: &State,
    variables: &serde_json::Value,
) -> Result<Vec<u8>, InputError> {
    execution::run::<schema::Definition, _>(
        &Api,
        ResolverContext::borrowed(state, &()),
        interpreted,
        include_str!("../input-object-operations.graphql"),
        name,
        variables,
    )
    .await
}
fn inspect(bytes: &[u8]) -> serde_json::Value {
    let response: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    serde_json::from_str(response["data"]["inspect"].as_str().unwrap()).unwrap()
}
#[test]
fn input_object_defaults_presence_nested_lists_and_recursion_match_on_both_paths() {
    for (name, variables) in [
        ("Inspect", serde_json::json!({})),
        (
            "Inspect",
            serde_json::json!({"input":{"id":1,"name":null,"status":null,"tags":null,"address":null,"child":{"id":"2","related":{"id":"3"}}},"items":{"postcode":"A"}}),
        ),
        ("Literals", serde_json::json!({})),
        (
            "Literals",
            serde_json::json!({"name":null,"country":null,"fallback":null}),
        ),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let bytes = block_on(run(interpreted, name, &State::default(), &variables)).unwrap();
            let value = inspect(&bytes);
            assert_eq!(value["requiredDefault"], 7);
            assert_eq!(
                value["home"],
                serde_json::json!({"postcode":"H1","country":"UK"})
            );
            if name == "Literals" {
                assert_eq!(value["ids"], serde_json::json!(["1", "2"]));
                assert_eq!(
                    value["flag"],
                    serde_json::json!({"enabled":true,"next":true})
                );
                assert_eq!(
                    value["address"]["country"],
                    if variables.get("country").is_some() {
                        serde_json::Value::Null
                    } else {
                        serde_json::json!("UK")
                    }
                );
            } else if variables.get("input").is_some() {
                assert_eq!(value["ids"], serde_json::json!(["1", "2", "3"]));
                assert_eq!(value["name"], "null");
                assert_eq!(value["addressPresence"], "null");
                assert!(value["status"].is_null());
                assert!(value["tags"].is_null());
                assert_eq!(value["items"], serde_json::json!(["A"]));
            } else {
                assert_eq!(value["ids"], serde_json::json!(["default"]));
                assert_eq!(value["name"], "missing");
                assert_eq!(value["status"], "ACTIVE");
                assert_eq!(value["tags"], serde_json::json!([]));
            }
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}
#[test]
fn native_input_objects_apply_defaults_and_can_be_recursive_without_text() {
    use schema::{
        inputs::{Address, Flag, Patch},
        operations::inspect,
    };
    let patch = Patch::builder()
        .id("1")
        .child(Input::Value(Box::new(Patch::builder().id("2").build())))
        .address(Input::Value(
            Address::builder().postcode(String::from("N1")).build(),
        ))
        .build();
    let inputs = inspect::bind(
        inspect::Variables::builder()
            .input(Input::Value(patch))
            .flag(Input::Value(Flag {
                next: Input::Value(Box::default()),
                ..Default::default()
            }))
            .build(),
    )
    .unwrap();
    let state = State::default();
    let mut storage = inspect::Storage::default();
    let native = encode(&block_on(inspect::execute(
        &Api,
        ResolverContext::borrowed(&state, &()),
        &inputs,
        &mut storage,
    )));
    let wire = block_on(run(true, "Inspect", &State::default(), &serde_json::json!({"input":{"id":"1","child":{"id":"2"},"address":{"postcode":"N1"}},"flag":{"next":{}}}))).unwrap();
    response::assert_equivalent(&native, &wire);
}
#[rstest::rstest]
#[case::missing_id(serde_json::json!({}), "input_required", serde_json::json!(["input", "id"]))]
#[case::null_id(serde_json::json!({"id":null}), "input_non_null", serde_json::json!(["input", "id"]))]
#[case::unknown_field(serde_json::json!({"id":"1","extra":true}), "input_unknown_field", serde_json::json!(["input", "extra"]))]
#[case::nested_type(serde_json::json!({"id":"1","address":{"postcode":3}}), "input_type", serde_json::json!(["input", "address", "postcode"]))]
#[case::nested_enum(serde_json::json!({"id":"1","related":[{"id":"2"},{"id":"3","status":"bad"}]}), "input_enum_value", serde_json::json!(["input", "related", 1, "status"]))]
#[case::null_default(serde_json::json!({"id":"1","requiredDefault":null}), "input_non_null", serde_json::json!(["input", "requiredDefault"]))]
#[case::wrong_type(serde_json::json!([]), "input_type", serde_json::json!(["input"]))]
fn invalid_input_objects_report_nested_paths_before_any_resolver_runs(
    #[case] input: serde_json::Value,
    #[case] code: &str,
    #[case] path: serde_json::Value,
    #[values(false, true)] interpreted: bool,
) {
    let state = State::default();
    let error = block_on(run(
        interpreted,
        "Inspect",
        &state,
        &serde_json::json!({"input":input}),
    ))
    .unwrap_err();
    assert_eq!(error.code(), code);
    assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
    assert_eq!(state.calls.load(Ordering::Relaxed), 0);
}
#[test]
fn input_object_patch_mutations_preserve_each_completed_root() {
    let mut outputs = Vec::new();
    for interpreted in [false, true] {
        let state = State::default();
        let bytes = block_on(run(
            interpreted,
            "Update",
            &state,
            &serde_json::json!({"input":{"id":"1","name":"Augusta","status":"ARCHIVED"}}),
        ))
        .unwrap();
        assert_eq!(bytes, br#"{"data":{"first":{"id":"1","name":"Augusta","status":"ARCHIVED"},"second":{"id":"1","name":null,"status":null},"third":{"id":"1","name":null,"status":"ACTIVE"}}}"#);
        outputs.push(bytes);
    }
    response::assert_equivalent(&outputs[0], &outputs[1]);
}
#[test]
fn input_object_argument_errors_are_field_errors_and_borrowed_text_survives_encoding() {
    let mut outputs = Vec::new();
    for interpreted in [false, true] {
        let state = State::default();
        let bytes = block_on(run(
            interpreted,
            "ArgumentError",
            &state,
            &serde_json::json!({"value":null}),
        ))
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["errors"][0]["extensions"]["code"], "input_non_null");
        assert_eq!(state.calls.load(Ordering::Relaxed), 0);
        outputs.push(bytes);
        let bytes = block_on(run(
            interpreted,
            "Postcode",
            &state,
            &serde_json::json!({"input":{"postcode":"é1"}}),
        ))
        .unwrap();
        assert_eq!(bytes, "{\"data\":{\"postcode\":\"é1\"}}".as_bytes());
    }
    response::assert_equivalent(&outputs[0], &outputs[1]);
}

#[test]
fn input_object_views_allow_direct_resolver_tests_and_borrow_text() {
    use schema::objects::query::{self, Resolvers as _};
    let state = State::default();
    let address = schema::inputs::values::Address {
        postcode: Cow::Owned("N1".to_owned()),
        country: Some("UK".into()),
    };
    let value = block_on(Api.resolve_postcode(query::context::Postcode {
        parent: (),
        args: query::args::Postcode::new(&address),
        request: &state,
        loaders: &(),
        response: &gqlift::ResponsePolicy::STREAM,
    }))
    .unwrap();
    std::assert_matches!(value, Cow::Borrowed(_));
    assert_eq!(value.as_ptr(), address.postcode.as_ptr());
}

fn coerce_native<'a, C: gqlift::wiring::input::Codec<'a>>(
    name: &str,
    value: C::Native,
) -> C::Coerced {
    let definition = schema::dynamic::METADATA
        .input_objects
        .iter()
        .copied()
        .find(|definition| definition.name == name)
        .unwrap();
    let value = gqlift::wiring::input::coerce_input(
        name,
        &gqlift::dynamic::InputType::Object(definition),
        Input::Value(C::encode(value).unwrap()),
        || Input::Missing,
    )
    .unwrap();
    gqlift::wiring::input::required_with::<C>("test", value).unwrap()
}

#[test]
fn input_object_boxes_only_break_singular_cycles_and_values_support_equality() {
    use schema::inputs::{CycleA, CycleB, ListChild, ListParent, Patch, Wrapper, values};
    let mutual = CycleA {
        next: Input::Value(Box::new(CycleB { next: Input::Null })),
    };
    let mutual: values::CycleA = coerce_native::<values::Codec_CycleA>("CycleA", mutual);
    assert_eq!(
        mutual,
        values::CycleA {
            next: Input::Value(Box::new(values::CycleB { next: Input::Null }))
        }
    );

    // Neither this edge into a recursive type nor the list-broken cycle needs Box.
    let wrapper = Wrapper {
        patch: Input::Value(Patch::builder().id("1").build()),
    };
    let wrapper: values::Wrapper<'_> = coerce_native::<values::Codec_Wrapper>("Wrapper", wrapper);
    let Input::Value(patch) = wrapper.patch else {
        panic!("provided patch")
    };
    assert_eq!(patch.id, "1");
    let parent = ListParent {
        child: Input::Value(ListChild {
            parents: Input::Value(vec![ListParent::default()]),
        }),
    };
    let parent: values::ListParent =
        coerce_native::<values::Codec_ListParent>("ListParent", parent);
    assert_eq!(
        parent,
        values::ListParent {
            child: Input::Value(values::ListChild {
                parents: Input::Value(vec![values::ListParent {
                    child: Input::Missing
                }])
            })
        }
    );
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "validated input object field order")]
fn input_object_decode_detects_a_broken_coercion_order_contract() {
    use gqlift::wiring::input::{Codec as _, Value};
    let _ = schema::inputs::values::Codec_Address::decode(Value::Object(vec![
        ("country".into(), Input::Value(Value::Text("UK".into()))),
        ("postcode".into(), Input::Value(Value::Text("N1".into()))),
    ]));
}

#[test]
fn native_builders_and_arguments_share_unprefixed_keyword_and_snake_case_names() {
    use schema::{inputs::Keywords, operations::keyword_inputs};
    let keywords = Keywords::builder()
        .r#type(Input::Value("text".into()))
        .self_(Input::Value(1))
        .display_name(Input::Value("label".into()))
        .build_(2)
        .maybe_build("kept")
        .build();
    assert_eq!(keywords.r#type, Input::Value("text".into()));
    assert_eq!(keywords.self_, Input::Value(1));
    assert_eq!(keywords.display_name, Input::Value("label".into()));
    assert_eq!(keywords.build, Input::Value(2));
    assert_eq!(keywords.maybe_build, Input::Value("kept".into()));
    let variables = keyword_inputs::Variables::builder()
        .r#type(Input::Value("text".into()))
        .self_(Input::Value("self".into()))
        .display_name(Input::Value("label".into()))
        .build_(Input::Value(3))
        .build();
    let inputs = keyword_inputs::bind(variables).unwrap();
    let state = State::default();
    let mut storage = keyword_inputs::Storage::default();
    let native = encode(&block_on(keyword_inputs::execute(
        &Api,
        ResolverContext::borrowed(&state, &()),
        &inputs,
        &mut storage,
    )));
    let wire = block_on(run(
        true,
        "KeywordInputs",
        &State::default(),
        &serde_json::json!({"type":"text","self":"self","displayName":"label","build":3}),
    ))
    .unwrap();
    response::assert_equivalent(&native, &wire);
    assert_eq!(inspect(&native)["requiredDefault"], 3);
}
