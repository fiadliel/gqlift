//! Registered variable coercion, borrowed arguments, defaults, and loader batching.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Example and test resolvers retain the lazy async shape of application backends."
)]

use std::{
    borrow::Cow,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::{channel::oneshot, executor::block_on};
use gqlift::{ResolverContext, ResolverError, input::Input};
use gqlift_loader::{Loader, Progress, Serve, Source, SourceRows};

#[path = "support/response.rs"]
mod response;
use response::{encode as encoded, json};

mod schema {
    gqlift::include_schema!("inputs.rs");
}

#[derive(Debug, PartialEq)]
struct PeopleCall {
    ids: Vec<String>,
    limit: Option<i32>,
    note: Input<String>,
    active: Option<bool>,
    weight: Option<f64>,
}
#[derive(Debug, PartialEq)]
struct ScalarsCall {
    i: i32,
    f: f64,
    flag: bool,
    id: String,
    grid: Input<Vec<Option<Vec<Option<i32>>>>>,
}
#[derive(Debug, PartialEq)]
struct DefaultedCall {
    ids: Option<Vec<String>>,
    flag: Option<bool>,
}
#[derive(Default)]
struct State {
    defaulted: Mutex<Vec<DefaultedCall>>,
    load_failure: Option<ResolverError>,
    fail_name: Option<&'static str>,
    fail_people: bool,
    echo_delay: Mutex<Option<oneshot::Receiver<()>>>,
    calls: AtomicUsize,
    people: Mutex<Vec<PeopleCall>>,
    scalars: Mutex<Vec<ScalarsCall>>,
    text_pointers: Mutex<Vec<usize>>,
}
#[derive(Default)]
struct Permissions {
    batches: Mutex<Vec<Vec<String>>>,
}
impl Source for Permissions {
    type Error = gqlift::ResolverError;
    type Context = State;
    type Key = String;
    type Value = bool;
    async fn fetch(&self, state: &State, keys: &[String]) -> SourceRows<String, bool, Self::Error> {
        self.batches.lock().unwrap().push(keys.to_vec());
        if let Some(error) = &state.load_failure {
            return Err(error.clone());
        }
        Ok(keys
            .iter()
            .rev()
            .map(|key| (key.clone(), Ok(true)))
            .collect())
    }
}
struct Loads {
    permissions: Loader<Permissions>,
}
impl Default for Loads {
    fn default() -> Self {
        Self {
            permissions: Loader::new(Permissions::default()),
        }
    }
}
impl Serve<State> for Loads {
    async fn serve(&self, state: &State, progress: &Progress) {
        self.permissions.serve(state, progress).await;
    }
}
struct Person {
    id: String,
}
struct Api;

fn echo(value: Input<&str>) -> Option<Cow<'_, str>> {
    match value {
        Input::Missing => Some(Cow::Borrowed("missing")),
        Input::Null => None,
        Input::Value(text) => Some(Cow::Borrowed(text)),
    }
}
impl schema::Schema for Api {
    type Request = State;
    type Loaders = Loads;
}

impl schema::Models for Api {
    type Person = Person;
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_defaulted<'a>(
        &'a self,
        cx: schema::objects::query::context::Defaulted<'a, Self>,
    ) -> gqlift::Result<bool> {
        cx.request.defaulted.lock().unwrap().push(DefaultedCall {
            ids: cx
                .args
                .ids
                .map(|ids| ids.iter().map(ToString::to_string).collect()),
            flag: cx.args.flag,
        });
        Ok(true)
    }

    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::context::People<'a, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        cx.request.people.lock().unwrap().push(PeopleCall {
            ids: cx.args.ids.iter().map(ToString::to_string).collect(),
            limit: cx.args.limit,
            note: cx.args.note.map(str::to_owned),
            active: cx.args.active,
            weight: cx.args.weight,
        });
        if cx.request.fail_people {
            return Err(ResolverError::from_code("people_unavailable"));
        }
        Ok(cx
            .args
            .ids
            .iter()
            .map(|id| Person { id: id.to_string() })
            .collect())
    }

    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::query::context::Echo<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        if cx.args.text == Input::Value("wait") {
            let delay = cx.request.echo_delay.lock().unwrap().take();
            if let Some(delay) = delay {
                delay.await.unwrap();
            }
        }
        if let Input::Value(text) = cx.args.text {
            cx.request
                .text_pointers
                .lock()
                .unwrap()
                .push(text.as_ptr() as usize);
        }
        Ok(echo(cx.args.text))
    }

    async fn resolve_require<'a>(
        &'a self,
        cx: schema::objects::query::context::Require<'a, Self>,
    ) -> gqlift::Result<Option<i32>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Some(cx.args.value))
    }

    async fn resolve_scalars<'a>(
        &'a self,
        cx: schema::objects::query::context::Scalars<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        cx.request.scalars.lock().unwrap().push(ScalarsCall {
            i: cx.args.i,
            f: cx.args.f,
            flag: cx.args.flag,
            id: cx.args.id.to_owned(),
            grid: cx.args.grid.map(<[_]>::to_vec),
        });
        Ok(Cow::Borrowed(cx.args.id))
    }
}

impl schema::objects::person::Resolvers for Api {
    async fn resolve_friends<'a>(
        &'a self,
        cx: schema::objects::person::context::Friends<'a, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(cx
            .args
            .ids
            .iter()
            .map(|id| Person { id: id.to_string() })
            .collect())
    }

    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        cx.loaders.permissions.load(cx.parent.id.clone()).await?;
        if cx.request.fail_name == Some(cx.parent.id.as_str()) {
            return Err(ResolverError::from_code("name_unavailable"));
        }
        let text = cx.args.prefix.unwrap_or("null");
        cx.request
            .text_pointers
            .lock()
            .unwrap()
            .push(text.as_ptr() as usize);
        Ok(Cow::Borrowed(text))
    }

    async fn resolve_required<'a>(
        &'a self,
        cx: schema::objects::person::context::Required<'a, Self>,
    ) -> gqlift::Result<Option<i32>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Some(cx.args.value))
    }

    async fn resolve_identifier<'a>(
        &'a self,
        cx: schema::objects::person::context::Identifier<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.id))
    }

    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::person::context::Echo<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        Ok(echo(cx.args.text))
    }
}

fn assert_send<T: Send>(_: &T) {}

#[test]
fn argument_constructors_allow_direct_resolver_tests() {
    use schema::objects::{
        person::{self, Resolvers as _},
        query::{self, Resolvers as _},
    };

    let state = State::default();
    let loads = Loads::default();
    let text = String::from("borrowed");
    let output = block_on(query::Resolvers::resolve_echo(
        &Api,
        query::context::Echo {
            parent: (),
            args: query::args::Echo::new(Input::Value(&text)),
            request: &state,
            loaders: &loads,
            response: &gqlift::ResponsePolicy::STREAM,
        },
    ))
    .unwrap()
    .unwrap();
    std::assert_matches!(output, Cow::Borrowed(_));
    assert_eq!(output.as_ptr(), text.as_ptr());

    let output = block_on(Api.resolve_require(query::context::Require {
        parent: (),
        args: query::args::Require::new(42),
        request: &state,
        loaders: &loads,
        response: &gqlift::ResponsePolicy::STREAM,
    }))
    .unwrap();
    assert_eq!(output, Some(42));

    let output = block_on(Api.resolve_defaulted(query::context::Defaulted {
        parent: (),
        args: query::args::Defaulted::new(None, Some(false)),
        request: &state,
        loaders: &loads,
        response: &gqlift::ResponsePolicy::STREAM,
    }))
    .unwrap();
    assert!(output);
    assert_eq!(
        *state.defaulted.lock().unwrap(),
        [DefaultedCall {
            ids: None,
            flag: Some(false)
        }]
    );

    let parent = Person {
        id: "parent".into(),
    };
    let ids = [Cow::Borrowed("friend")];
    let output = block_on(Api.resolve_friends(person::context::Friends {
        parent: &parent,
        args: person::args::Friends::new(&ids),
        request: &state,
        loaders: &loads,
        response: &gqlift::ResponsePolicy::STREAM,
    }))
    .unwrap();
    assert_eq!(output[0].id, "friend");
}

#[test]
fn wire_and_native_variables_share_defaults_borrowed_arguments_and_loader_batches() {
    let wire = serde_json::json!({"ids":["1","2"], "prefix":"borrowed text", "note":"hello"});
    let wire_text = wire["prefix"].as_str().unwrap();
    let inputs = schema::operations::people::decode(&wire).unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::people::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let future = schema::operations::people::execute(&Api, context, &inputs, &mut storage);
    assert_send(&future);
    let response = block_on(future);
    let body = json(&response);
    assert!(response.errors().is_empty());
    assert_eq!(body["data"]["first"][0]["name"], wire_text);
    assert_eq!(body["data"]["first"][0]["echo"], "hello");
    assert!(
        state
            .text_pointers
            .lock()
            .unwrap()
            .contains(&(wire_text.as_ptr() as usize))
    );
    assert_eq!(
        *loads.permissions.source.batches.lock().unwrap(),
        [vec!["1", "2", "3"]]
    );
    assert_eq!(
        state.people.lock().unwrap()[0],
        PeopleCall {
            ids: vec!["1".into(), "2".into()],
            limit: Some(3),
            note: Input::Value("hello".into()),
            active: Some(true),
            weight: Some(1.5)
        }
    );
    drop(response);
    let native = schema::operations::people::bind(
        schema::operations::people::Variables::builder()
            .ids(vec![Cow::Borrowed("1"), Cow::Borrowed("2")])
            .prefix(Input::Value(Cow::Owned("borrowed text".into())))
            .note(Input::Value(Cow::Borrowed("hello")))
            .build(),
    )
    .unwrap();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::people::execute(
        &Api,
        context,
        &native,
        &mut storage,
    ));
    assert_eq!(json(&response), body);
}

#[test]
fn one_call_run_matches_explicit_execution_and_registry_dispatch() {
    use schema::operations::people;

    let variables = serde_json::json!({"ids":["1","2"],"prefix":"borrowed"});
    let variables: &dyn gqlift::input::VariableValues = &variables;
    for fail_people in [false, true] {
        let mut outputs = Vec::new();
        for path in 0..3 {
            let state = State {
                fail_people,
                ..State::default()
            };
            let loads = Loads::default();
            let context = ResolverContext::borrowed(&state, &loads);
            let mut output = b"prefix:".to_vec();
            let status = match path {
                0 => {
                    let inputs = people::decode(variables).unwrap();
                    let mut storage = people::Storage::default();
                    let response = block_on(people::execute(&Api, context, &inputs, &mut storage));
                    response.encode_into(&mut output).unwrap()
                }
                1 => {
                    let future = people::run_into(&Api, context, variables, &mut output);
                    assert_send(&future);
                    block_on(future).unwrap()
                }
                _ => block_on(
                    schema::registered::Operation::by_name("People")
                        .unwrap()
                        .run_into(&Api, context, variables, &mut output),
                )
                .unwrap(),
            };
            outputs.push((
                output,
                loads.permissions.source.batches.lock().unwrap().clone(),
                status,
            ));
        }
        assert_eq!(outputs[0], outputs[1]);
        assert_eq!(outputs[0], outputs[2]);
        let body: serde_json::Value =
            serde_json::from_slice(&outputs[1].0[b"prefix:".len()..]).unwrap();
        assert_eq!(body.get("errors").is_some(), fail_people);
    }
}

#[test]
fn a_missing_defaulted_value_returns_an_argument_error_instead_of_panicking() {
    let error = gqlift::wiring::input::defaulted::<bool>("flag", Input::Missing).unwrap_err();
    assert_eq!(error.code(), "input_missing_default");
    assert_eq!(error.path(), ["flag"]);
}

#[test]
fn defaulted_nullable_lists_and_null_defaults_use_options_in_both_execution_paths() {
    let query =
        "query DefaultedLists($ids: [ID!], $flag: Boolean) { defaulted(ids: $ids, flag: $flag) }";
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(query, Some("DefaultedLists")).unwrap();
    for (wire, ids, flag) in [
        (
            serde_json::json!({}),
            Some(vec!["default".to_owned()]),
            None,
        ),
        (serde_json::json!({"ids":null}), None, None),
        (
            serde_json::json!({"ids":"one","flag":true}),
            Some(vec!["one".to_owned()]),
            Some(true),
        ),
    ] {
        for interpreted in [false, true] {
            let state = State::default();
            let loads = Loads::default();
            let context = ResolverContext::borrowed(&state, &loads);
            let mut bytes = Vec::new();
            if interpreted {
                let inputs = schema::dynamic::decode(&plan, &wire).unwrap();
                let mut storage = schema::dynamic::Storage::default();
                let response = block_on(schema::dynamic::execute(
                    &Api,
                    context,
                    &inputs,
                    &mut storage,
                ));
                response.encode_into(&mut bytes).unwrap();
            } else {
                let inputs = schema::operations::defaulted_lists::decode(&wire).unwrap();
                let mut storage = schema::operations::defaulted_lists::Storage::default();
                let response = block_on(schema::operations::defaulted_lists::execute(
                    &Api,
                    context,
                    &inputs,
                    &mut storage,
                ));
                response.encode_into(&mut bytes).unwrap();
            }
            assert_eq!(bytes, br#"{"data":{"defaulted":true}}"#);
            assert_eq!(
                *state.defaulted.lock().unwrap(),
                [DefaultedCall {
                    ids: ids.clone(),
                    flag
                }]
            );
        }
    }
}

#[test]
fn omission_null_and_variable_and_argument_defaults_remain_distinct() {
    for (wire, limit, note, required, prefix) in [
        (
            serde_json::json!({}),
            Some(10),
            Input::Missing,
            Some(7),
            "base",
        ),
        (
            serde_json::json!({"limit":null,"text":null,"required":null,"prefix":null}),
            None,
            Input::Null,
            None,
            "null",
        ),
        (
            serde_json::json!({"limit":4,"text":"text","required":2,"prefix":"prefix"}),
            Some(4),
            Input::Value("text".into()),
            Some(2),
            "prefix",
        ),
    ] {
        let inputs = schema::operations::defaults::decode(&wire).unwrap();
        let state = State::default();
        let loads = Loads::default();
        let mut storage = schema::operations::defaults::Storage::<Api>::default();
        let context = ResolverContext::borrowed(&state, &loads);
        let response = block_on(schema::operations::defaults::execute(
            &Api,
            context,
            &inputs,
            &mut storage,
        ));
        let body = json(&response);
        assert_eq!(state.people.lock().unwrap()[0].limit, limit);
        assert_eq!(state.people.lock().unwrap()[0].note, note);
        assert_eq!(body["data"]["people"][0]["name"], prefix);
        assert_eq!(body["data"]["missing"], "missing");
        assert!(body["data"]["explicit"].is_null());
        assert_eq!(body["data"]["after"], "after");
        assert_eq!(body["data"]["required"], serde_json::json!(required));
        if required.is_none() {
            assert_eq!(response.errors().len(), 1);
            assert_eq!(body["errors"][0]["path"], serde_json::json!(["required"]));
            assert_eq!(
                body["errors"][0]["message"],
                "A non-null input cannot accept null."
            );
            assert_eq!(state.calls.load(Ordering::Relaxed), 6);
        } else {
            assert!(response.errors().is_empty());
        }
    }
    let inputs = schema::operations::null_default::bind(
        schema::operations::null_default::Variables::default(),
    )
    .unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::null_default::Storage::<Api>::default();
    assert!(
        json(&block_on(schema::operations::null_default::execute(
            &Api,
            ResolverContext::borrowed(&state, &loads),
            &inputs,
            &mut storage
        )))["data"]["echo"]
            .is_null()
    );
}

#[rstest::rstest]
#[case::missing_required(serde_json::json!({}), "input_required", serde_json::json!(["ids"]))]
#[case::null_required(serde_json::json!({"ids":null}), "input_non_null", serde_json::json!(["ids"]))]
#[case::null_item(serde_json::json!({"ids":["1",null]}), "input_non_null", serde_json::json!(["ids", 1]))]
#[case::wrong_item_type(serde_json::json!({"ids":[false]}), "input_type", serde_json::json!(["ids", 0]))]
#[case::integer_range(serde_json::json!({"ids":[],"limit":2_147_483_648_i64}), "input_int_range", serde_json::json!(["limit"]))]
#[case::fractional_integer(serde_json::json!({"ids":[],"limit":1.5}), "input_type", serde_json::json!(["limit"]))]
#[case::wrong_text_type(serde_json::json!({"ids":[],"note":42}), "input_type", serde_json::json!(["note"]))]
#[case::array_variables(serde_json::json!([]), "variables_object", serde_json::json!([]))]
#[case::null_variables(serde_json::Value::Null, "variables_object", serde_json::json!([]))]
fn invalid_variables_match_direct_registered_and_interpreted_entry_points(
    #[case] variables: serde_json::Value,
    #[case] code: &str,
    #[case] path: serde_json::Value,
) {
    use schema::operations::people;
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(include_str!("../input-operations.graphql"), Some("People"))
        .unwrap();
    let state = State::default();
    let loads = Loads::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let mut output = b"existing".to_vec();
    let error = block_on(people::run_into(&Api, context, &variables, &mut output)).unwrap_err();
    let gqlift::operation::Error::Input { source: bridged } = error else {
        panic!("expected input error: {error}");
    };
    let Err(interpreted) = schema::dynamic::decode(&plan, &variables) else {
        panic!("invalid variables accepted");
    };
    for error in [
        people::decode(&variables).unwrap_err(),
        bridged,
        interpreted,
    ] {
        assert_eq!(error.code(), code);
        assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
    }
    assert_eq!(output, b"existing");
    assert_eq!(state.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn variable_type_mismatches_describe_received_kinds_with_either_disclosure_policy() {
    use std::error::Error as _;

    use gqlift::interpreter::{ErrorDisclosure, Interpreter};
    use gqlift_server::http::MediaType;

    for disclosure in [ErrorDisclosure::Redacted, ErrorDisclosure::Detailed] {
        let interpreter = Interpreter::builder(&schema::dynamic::METADATA)
            .error_disclosure(disclosure)
            .build()
            .unwrap();
        let plan = interpreter
            .prepare("query($n: String!) { echo(text: $n) }", None)
            .unwrap();
        let variables = serde_json::json!({"n": 3});
        let Err(error) = schema::dynamic::decode(&plan, &variables) else {
            panic!("invalid variables accepted");
        };
        assert_eq!(
            error.source().unwrap().to_string(),
            "Expected value of type String!, found an integer."
        );
        for media in [MediaType::Graphql, MediaType::Json] {
            let response = media.input_error(&error);
            let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(
                body,
                serde_json::json!({"errors": [{
                    "message": "Variable $n of type String! has an invalid value. Expected value of type String!, found an integer.",
                    "extensions": {"code": "input_type", "inputPath": ["n"]}
                }]})
            );
        }

        let plan = interpreter
            .prepare(include_str!("../input-operations.graphql"), Some("People"))
            .unwrap();
        let variables = serde_json::json!({"ids": [], "note": 3});
        let registered = schema::operations::people::decode(&variables).unwrap_err();
        let Err(runtime_error) = schema::dynamic::decode(&plan, &variables) else {
            panic!("invalid variables accepted");
        };
        assert_eq!(registered.message(), runtime_error.message());
        assert_eq!(
            registered.message(),
            "Variable $note of type String has an invalid value. Expected value of type String, found an integer."
        );
    }
}

#[test]
fn nested_list_singletons_and_builtin_scalar_rules_are_shared() {
    for (grid, expected) in [
        (serde_json::json!(5), vec![Some(vec![Some(5)])]),
        (
            serde_json::json!([1, [2, null], null]),
            vec![Some(vec![Some(1)]), Some(vec![Some(2), None]), None],
        ),
    ] {
        let wire = serde_json::json!({"grid":grid,"ids":7,"i":1.0,"f":2,"flag":true});
        let inputs = schema::operations::lists::decode(&wire).unwrap();
        let state = State::default();
        let loads = Loads::default();
        let mut storage = schema::operations::lists::Storage::<Api>::default();
        let context = ResolverContext::borrowed(&state, &loads);
        let response = block_on(schema::operations::lists::execute(
            &Api,
            context,
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        assert_eq!(json(&response)["data"]["people"][0]["identifier"], "7");
        assert_eq!(
            state.scalars.lock().unwrap()[0],
            ScalarsCall {
                i: 1,
                f: 2.0,
                flag: true,
                id: "4".into(),
                grid: Input::Value(expected)
            }
        );
    }
    for patch in [
        serde_json::json!({"i":"1"}),
        serde_json::json!({"f":"2"}),
        serde_json::json!({"flag":1}),
        serde_json::json!({"ids":4.5}),
    ] {
        let mut wire = serde_json::json!({"ids":[],"i":1,"f":2.0,"flag":true});
        wire.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(schema::operations::lists::decode(&wire).is_err());
    }
    let error = schema::operations::lists::bind(
        schema::operations::lists::Variables::builder()
            .ids(vec![])
            .i(1)
            .f(f64::NAN)
            .flag(true)
            .build(),
    )
    .unwrap_err();
    assert_eq!(error.code(), "input_type");
    assert_eq!(error.path(), ["f"]);
}

#[test]
fn null_variables_in_required_literal_list_items_fail_only_the_field() {
    let inputs = schema::operations::embedded::bind(schema::operations::embedded::Variables {
        id: Input::Null,
        ..Default::default()
    })
    .unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::embedded::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::embedded::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let body = json(&response);
    assert!(body["data"].is_null());
    assert_eq!(body["errors"][0]["path"], serde_json::json!(["results"]));
    assert_eq!(state.calls.load(Ordering::Relaxed), 1);
    assert!(loads.permissions.source.batches.lock().unwrap().is_empty());
    let native = schema::operations::embedded::bind(schema::operations::embedded::Variables {
        id: Input::Value(Cow::Borrowed("1")),
        ..Default::default()
    })
    .unwrap();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::embedded::execute(
        &Api,
        context,
        &native,
        &mut storage,
    ));
    assert!(response.errors().is_empty());
}

#[test]
fn required_variable_defaults_and_literal_only_inputs_use_the_same_binding() {
    let inputs = schema::operations::required_default::bind(
        schema::operations::required_default::Variables::builder().build(),
    )
    .unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::required_default::Storage::<Api>::default();
    assert_eq!(
        json(&block_on(schema::operations::required_default::execute(
            &Api,
            ResolverContext::borrowed(&state, &loads),
            &inputs,
            &mut storage
        )))["data"]["require"],
        9
    );
    assert!(
        schema::operations::required_default::decode(&serde_json::json!({"value":null})).is_err()
    );
    let inputs =
        schema::operations::literal::bind(schema::operations::literal::Variables::default())
            .unwrap();
    let mut storage = schema::operations::literal::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::literal::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    assert_eq!(json(&response)["data"]["people"][0]["name"], "base");
    assert_eq!(state.people.lock().unwrap()[0].ids, ["5"]);
    assert_eq!(
        json(&response)["data"]["big"][0]["identifier"],
        "12345678901234567890123456789012345678901234567890"
    );
}

#[test]
fn missing_variables_inside_nullable_literal_lists_become_null_items() {
    let inputs = schema::operations::embedded_lists::bind(
        schema::operations::embedded_lists::Variables::default(),
    )
    .unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::embedded_lists::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::embedded_lists::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    assert!(response.errors().is_empty());
    assert_eq!(
        state.scalars.lock().unwrap()[0].grid,
        Input::Value(vec![Some(vec![None, Some(2)])])
    );
}

#[test]
fn argument_errors_repeat_at_each_parent_path_and_preserve_sibling_data() {
    let inputs =
        schema::operations::child_argument::bind(schema::operations::child_argument::Variables {
            value: Input::Null,
        })
        .unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::child_argument::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::child_argument::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    let body = json(&response);
    assert_eq!(
        body["data"]["people"],
        serde_json::json!([{"required":null,"identifier":"1"},{"required":null,"identifier":"2"}])
    );
    assert_eq!(body["data"]["after"], "after");
    assert_eq!(
        body["errors"],
        serde_json::json!([
            {"message":"A non-null input cannot accept null.","path":["people",0,"required"],"extensions":{"code":"input_non_null"}},
            {"message":"A non-null input cannot accept null.","path":["people",1,"required"],"extensions":{"code":"input_non_null"}}
        ])
    );
    assert_eq!(state.calls.load(Ordering::Relaxed), 2);
}

#[test]
fn operation_list_defaults_and_integer_ids_are_coerced_before_arguments() {
    let inputs = schema::operations::default_list::bind(
        schema::operations::default_list::Variables::default(),
    )
    .unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::default_list::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::default_list::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    assert_eq!(
        json(&response)["data"]["people"],
        serde_json::json!([{"identifier":"1"},{"identifier":"2"}])
    );
}

#[test]
fn wire_numeric_boundaries_and_unknown_keys_follow_scalar_rules() {
    for (id, expected) in [
        (serde_json::json!(u64::MAX), u64::MAX.to_string()),
        (serde_json::json!(-4.0), "-4".to_owned()),
        (serde_json::json!(-0.0), "0".to_owned()),
    ] {
        for i in [i32::MIN, i32::MAX] {
            let wire = serde_json::json!({"ids":id,"i":i,"f":1.25,"flag":false,"unknown":{"ignored":true}});
            let inputs = schema::operations::lists::decode(&wire).unwrap();
            let state = State::default();
            let loads = Loads::default();
            let mut storage = schema::operations::lists::Storage::<Api>::default();
            let context = ResolverContext::borrowed(&state, &loads);
            let response = block_on(schema::operations::lists::execute(
                &Api,
                context,
                &inputs,
                &mut storage,
            ));
            assert_eq!(json(&response)["data"]["people"][0]["identifier"], expected);
            assert_eq!(state.scalars.lock().unwrap()[0].i, i);
            assert_eq!(state.scalars.lock().unwrap()[0].grid, Input::Missing);
        }
    }
}

#[test]
fn interpreted_and_registered_paths_match_bytes_errors_order_and_batches() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(include_str!("../input-operations.graphql"), Some("Parity"))
        .unwrap();
    for (fail_name, fail_people, required) in [
        (None, false, serde_json::json!(1)),
        (None, false, serde_json::Value::Null),
        (Some("3"), false, serde_json::Value::Null),
        (None, true, serde_json::json!(1)),
    ] {
        let wire = serde_json::json!({"ids":["1","2"],"prefix":"borrowed","required":required});
        let mut results = Vec::new();
        for interpreted in [false, true] {
            let (release, delay) = oneshot::channel();
            let state = State {
                fail_name,
                fail_people,
                echo_delay: Mutex::new(Some(delay)),
                ..State::default()
            };
            let loads = Loads::default();
            let release = async {
                if !fail_people {
                    assert_eq!(
                        *loads.permissions.source.batches.lock().unwrap(),
                        [vec!["1", "2", "3"]]
                    );
                }
                release.send(()).unwrap();
            };
            let bytes = if interpreted {
                let inputs = schema::dynamic::decode(&plan, &wire).unwrap();
                let mut storage = schema::dynamic::Storage::<Api>::default();
                let context = ResolverContext::borrowed(&state, &loads);
                let future = schema::dynamic::execute(&Api, context, &inputs, &mut storage);
                assert_send(&future);
                let (response, ()) = block_on(futures::future::join(future, release));
                encoded(&response)
            } else {
                let inputs = schema::operations::parity::decode(&wire).unwrap();
                let mut storage = schema::operations::parity::Storage::<Api>::default();
                let context = ResolverContext::borrowed(&state, &loads);
                let (response, ()) = block_on(futures::future::join(
                    schema::operations::parity::execute(&Api, context, &inputs, &mut storage),
                    release,
                ));
                encoded(&response)
            };
            let batches = loads.permissions.source.batches.lock().unwrap().clone();
            results.push((bytes, batches, state.calls.load(Ordering::Relaxed)));
        }
        response::assert_equivalent(&results[0].0, &results[1].0);
        assert_eq!(results[0].1, results[1].1);
        assert_eq!(results[0].2, results[1].2);
        if fail_people || fail_name.is_some() {
            let body: serde_json::Value = serde_json::from_slice(&results[0].0).unwrap();
            assert!(body["data"].is_null());
            assert_ne!(body["errors"].as_array().unwrap().len(), 0);
        }
        let bytes = std::str::from_utf8(&results[0].0).unwrap();
        if !fail_people && fail_name.is_none() {
            assert!(bytes.starts_with("{\"data\":{\"z\":\"wait\",\"group\":"));
            assert!(bytes.contains("{\"label\":\"borrowed\",\"code\":\"1\",\"children\":"));
            assert!(
                bytes.contains(
                    "\"leaf\":\"borrowed\",\"grandchildren\":[{\"tag\":\"4\"}],\"maybe\":"
                )
            );
        }
    }
}

#[test]
fn runtime_only_names_variables_and_column_counts_need_no_registered_operation() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let mut storage = schema::dynamic::Storage::<Api>::default();
    for depth in [1, 4, 2] {
        let alias = format!("runtime_field_{depth}");
        let mut selected = "id: identifier".to_owned();
        for _ in 0..depth {
            selected = format!("children: friends(ids:[\"9\"]) {{ {selected} }}");
        }
        let query = format!(
            "query Runtime($runtime_ids:[ID!]!) {{ {alias}: people(ids:$runtime_ids) {{ {selected} }} }}"
        );
        let plan = interpreter.prepare(&query, None).unwrap();
        let variables = serde_json::json!({"runtime_ids":["7"]});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let state = State::default();
        let loads = Loads::default();
        let context = ResolverContext::borrowed(&state, &loads);
        let response = block_on(schema::dynamic::execute(
            &Api,
            context,
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        let body = json(&response);
        let mut value = &body["data"][&alias][0];
        for _ in 0..depth {
            value = &value["children"][0];
        }
        assert_eq!(value["id"], "9");
        drop(response);
        storage.reset();
    }
}

#[test]
fn generated_runtime_metadata_validates_queries_and_merges_selections() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    assert!(interpreter.prepare("{ missing }", None).is_err());
    assert!(
        interpreter
            .prepare("query A { echo } query B { echo }", None)
            .is_err()
    );
    assert!(
        interpreter
            .prepare("{ __schema { queryType { name } } }", None)
            .is_ok()
    );
    assert_eq!(
        interpreter
            .prepare("{ echo echo }", None)
            .unwrap()
            .selections()
            .len(),
        1
    );
    assert_eq!(
        interpreter
            .prepare("{ ...F } fragment F on Query { echo }", None)
            .unwrap()
            .selections()
            .len(),
        1
    );
}

fn inspect_shared_loader_failure(
    errors: &[gqlift::FieldError],
    dynamic: bool,
    failure: &ResolverError,
) {
    use std::error::Error;

    use gqlift::Location;
    assert_eq!(errors.len(), 2);
    if dynamic {
        assert_eq!(
            errors[0].locations,
            [
                Location { line: 3, column: 5 },
                Location { line: 4, column: 5 }
            ]
        );
        assert_eq!(errors[1].locations, [Location { line: 7, column: 5 }]);
    } else {
        assert!(errors.iter().all(|error| error.locations.is_empty()));
    }
    for error in errors {
        assert_eq!(error.error.code(), Some("profile_unavailable"));
        assert_eq!(error.message(), "Profile 7 is temporarily unavailable");
        assert!(
            std::ptr::eq(error.error.extensions(), failure.extensions()),
            "payload is shared, not copied per occurrence"
        );
        let cause = error.error.source().unwrap();
        assert!(cause.downcast_ref::<std::io::Error>().is_some());
        assert!(std::ptr::eq(cause, failure.source().unwrap()));
    }
}

#[test]
fn shared_loader_failure_keeps_one_payload_and_distinct_field_paths_and_locations() {
    use std::collections::BTreeMap;

    use gqlift::ExtensionValue;

    // A client sends this standalone document, independently of the registration file.
    let document = r#"query SharedFailure {
  first: people(ids: ["7"]) {
    left: name
    left: name
  }
  second: people(ids: ["7"]) {
    right: name
  }
  after: echo(text: "after")
}"#;
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(document, Some("SharedFailure"))
        .unwrap();
    let variables = serde_json::json!({});
    let mut outputs = Vec::new();
    for dynamic in [false, true] {
        let failure = ResolverError::builder()
            .message(format!("Profile {} is temporarily unavailable", 7))
            .code(format!("{}_unavailable", "profile"))
            .extension("retryable", true)
            .extension(
                "detail",
                ExtensionValue::Map(BTreeMap::from([
                    ("attempt".into(), 2.into()),
                    ("delay".into(), 0.5.into()),
                    (
                        "labels".into(),
                        ExtensionValue::List(vec!["profile".into(), ExtensionValue::Null]),
                    ),
                ])),
            )
            .source(std::io::Error::other("private_backend_detail"))
            .build();
        let state = State {
            load_failure: Some(failure.clone()),
            ..State::default()
        };
        let loads = Loads::default();
        let context = ResolverContext::borrowed(&state, &loads);
        let mut bytes = Vec::new();
        if dynamic {
            let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
            let mut storage = schema::dynamic::Storage::<Api>::default();
            let response = block_on(schema::dynamic::execute(
                &Api,
                context,
                &inputs,
                &mut storage,
            ));
            inspect_shared_loader_failure(response.errors(), dynamic, &failure);
            response.encode_into(&mut bytes).unwrap();
        } else {
            let inputs = schema::operations::shared_failure::decode(&variables).unwrap();
            let mut storage = schema::operations::shared_failure::Storage::<Api>::default();
            let response = block_on(schema::operations::shared_failure::execute(
                &Api,
                context,
                &inputs,
                &mut storage,
            ));
            inspect_shared_loader_failure(response.errors(), dynamic, &failure);
            response.encode_into(&mut bytes).unwrap();
        }
        assert_eq!(
            *loads.permissions.source.batches.lock().unwrap(),
            [vec!["7".to_owned()]]
        );
        assert_eq!(
            state.calls.load(Ordering::Relaxed),
            5,
            "merged name is resolved once, and the sibling still executes"
        );
        let Err(cached) = block_on(loads.permissions.load("7".into())) else {
            panic!("failed key must remain cached");
        };
        let cached = ResolverError::from(cached);
        assert!(std::ptr::eq(cached.extensions(), failure.extensions()));
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(body["data"].is_null());
        assert_eq!(
            body["errors"][0]["path"],
            serde_json::json!(["first", 0, "left"])
        );
        assert_eq!(
            body["errors"][1]["path"],
            serde_json::json!(["second", 0, "right"])
        );
        assert!(
            !std::str::from_utf8(&bytes)
                .unwrap()
                .contains("private_backend_detail")
        );
        outputs.push(bytes);
    }
    response::assert_equivalent(&outputs[0], &outputs[1]);
    let body: serde_json::Value = serde_json::from_slice(&outputs[1]).unwrap();
    // Let serde_json format arbitrary-precision numbers before Insta sees them.
    insta::assert_snapshot!("shared_loader_failure", format!("{body:#}"), "body");
}

#[test]
fn interpreted_locations_count_unicode_scalars_before_the_failed_field() {
    // The prefix contains an accent, a supplementary-plane emoji, and a
    // combining mark: the alias starts at scalar column 57, byte 62, UTF-16 unit 58.
    let document = "query Unicode($value: Int) { before: echo(text: \"é🦀e\u{301}\") broken: require(value: $value) }";
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(document, Some("Unicode")).unwrap();
    let variables = serde_json::json!({"value": null});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::dynamic::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::dynamic::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    ));
    assert_eq!(response.errors().len(), 1);
    assert_eq!(
        response.errors()[0].locations,
        [gqlift::Location {
            line: 1,
            column: 57
        }]
    );
    let body = json(&response);
    assert_eq!(
        body["data"],
        serde_json::json!({"before": "é🦀e\u{301}", "broken": null})
    );
    assert_eq!(body["errors"][0]["path"], serde_json::json!(["broken"]));
    assert_eq!(
        body["errors"][0]["locations"],
        serde_json::json!([{"line": 1, "column": 57}])
    );
}
