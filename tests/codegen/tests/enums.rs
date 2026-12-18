//! Typed enum leaves share coercion, completion, and wire names on both paths.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The fixture retains asynchronous resolver contracts."
)]

use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    input::{Input, InputError},
};

#[path = "support/execution.rs"]
mod execution;

#[path = "support/response.rs"]
mod response;
use response::encode;
mod schema {
    gqlift::include_schema!("enums.rs");
}
use schema::enums::Status;

struct State {
    current: Mutex<Status>,
    calls: AtomicUsize,
}
impl Default for State {
    fn default() -> Self {
        Self {
            current: Mutex::new(Status::Active),
            calls: AtomicUsize::new(0),
        }
    }
}
// Deliberately neither Copy nor Clone. Direct projections borrow the model.
enum DomainStatus {
    Active,
    InProgress,
    Retired,
    Err,
    Error,
}

struct Person {
    status: DomainStatus,
    previous_status: Option<DomainStatus>,
    history: Vec<DomainStatus>,
}
struct Api;
impl schema::Schema for Api {
    type Request = State;
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_current<'a>(
        &'a self,
        cx: schema::objects::query::context::Current<'a, Self>,
    ) -> gqlift::Result<Status> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        Ok(*cx.request.current.lock().unwrap())
    }
    async fn resolve_status_history(
        &self,
        _cx: schema::objects::query::context::StatusHistory<'_, Self>,
    ) -> gqlift::Result<Vec<Status>> {
        let history = std::future::ready(vec![
            DomainStatus::Active,
            DomainStatus::Err,
            DomainStatus::Retired,
        ])
        .await;
        let visible = history
            .iter()
            .filter(|status| !matches!(status, DomainStatus::Err))
            .collect::<Vec<_>>();
        Ok(gqlift::project(&visible))
    }
    async fn resolve_accept<'a>(
        &'a self,
        cx: schema::objects::query::context::Accept<'a, Self>,
    ) -> gqlift::Result<bool> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        Ok(cx.args.value == Status::Archived)
    }
    async fn resolve_echo<'a>(
        &'a self,
        cx: schema::objects::query::context::Echo<'a, Self>,
    ) -> gqlift::Result<Status> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        Ok(cx.args.value)
    }
    async fn resolve_optional<'a>(
        &'a self,
        cx: schema::objects::query::context::Optional<'a, Self>,
    ) -> gqlift::Result<Option<Status>> {
        Ok(match cx.args.value {
            Input::Missing => Some(Status::Active),
            Input::Null => None,
            Input::Value(value) => Some(value),
        })
    }
    async fn resolve_defaulted<'a>(
        &'a self,
        cx: schema::objects::query::context::Defaulted<'a, Self>,
    ) -> gqlift::Result<Option<Status>> {
        Ok(cx.args.value)
    }
    async fn resolve_required<'a>(
        &'a self,
        cx: schema::objects::query::context::Required<'a, Self>,
    ) -> gqlift::Result<Status> {
        Ok(cx.args.value)
    }
    async fn resolve_statuses<'a>(
        &'a self,
        cx: schema::objects::query::context::Statuses<'a, Self>,
    ) -> gqlift::Result<Option<Vec<Option<Status>>>> {
        Ok(match cx.args.values {
            Input::Missing => Some(vec![Some(Status::Active)]),
            Input::Null => None,
            Input::Value(values) => Some(values.to_vec()),
        })
    }
    async fn resolve_matrix<'a>(
        &'a self,
        cx: schema::objects::query::context::Matrix<'a, Self>,
    ) -> gqlift::Result<Vec<Vec<Status>>> {
        Ok(cx.args.values.to_vec())
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_set_status<'a>(
        &'a self,
        cx: schema::objects::mutation::context::SetStatus<'a, Self>,
    ) -> gqlift::Result<Person> {
        cx.request.calls.fetch_add(1, Ordering::Relaxed);
        let mut current = cx.request.current.lock().unwrap();
        let previous = *current;
        *current = cx.args.value;
        Ok(Person {
            status: cx.args.value.into(),
            previous_status: Some(previous.into()),
            history: vec![previous.into(), (*current).into()],
        })
    }
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(status, previous_status, history);
}

#[test]
fn resolver_output_selects_the_projection_for_borrowed_domain_enums() {
    fn history(person: &Person) -> Vec<Status> {
        gqlift::project(&person.history)
    }
    let person = Person {
        status: DomainStatus::Active,
        previous_status: None,
        history: vec![DomainStatus::Retired, DomainStatus::InProgress],
    };
    assert_eq!(history(&person), [Status::Archived, Status::InProgress]);
    let promoted: Option<Vec<Option<Status>>> = gqlift::project(person.history.as_slice());
    assert_eq!(
        promoted,
        Some(vec![Some(Status::Archived), Some(Status::InProgress)])
    );

    let changes = Some(vec![vec![None, Some(DomainStatus::Retired)], vec![]]);
    let nested: Option<Vec<Vec<Option<Status>>>> = gqlift::project(&changes);
    assert_eq!(
        nested,
        Some(vec![vec![None, Some(Status::Archived)], vec![]])
    );
    let absent: Option<Status> = gqlift::project(&person.previous_status);
    assert_eq!(absent, None);
    let order: Vec<schema::enums::Ordering> = gqlift::project(&[std::cmp::Ordering::Less]);
    assert_eq!(order, [schema::enums::Ordering::Less]);
}

#[test]
fn async_resolver_projects_filtered_enum_references_on_both_paths() {
    for interpreted in [false, true] {
        let bytes = block_on(run(
            interpreted,
            "StatusHistory",
            &State::default(),
            &serde_json::json!({}),
        ))
        .unwrap();
        assert_eq!(
            bytes,
            br#"{"data":{"statusHistory":["ACTIVE","archived"]}}"#
        );
    }
}

#[test]
fn projection_preserves_optional_enum_references() {
    let retired = DomainStatus::Retired;
    let present: Option<Status> = gqlift::project(&Some(&retired));
    assert_eq!(present, Some(Status::Archived));
    let values: Vec<Option<Status>> = gqlift::project(&[None, Some(&retired)]);
    assert_eq!(values, [None, Some(Status::Archived)]);
    let wire: Vec<Status> = gqlift::project(&[&Status::Active]);
    assert_eq!(wire, [Status::Active]);
}

#[test]
fn projection_borrows_text_and_widens_integers_in_lists() {
    use std::borrow::Cow;
    let names = vec![Some(String::from("Ada")), None];
    let projected: Vec<Option<Cow<'_, str>>> = gqlift::project(&names);
    assert!(matches!(
        projected.as_slice(),
        [Some(Cow::Borrowed("Ada")), None]
    ));
    let counts: Vec<i32> = gqlift::project(&[0_u16, u16::MAX]);
    assert_eq!(counts, [0, 65535]);
    let bytes: Vec<i32> = gqlift::project("Ada".as_bytes());
    assert_eq!(bytes, [65, 100, 97]);
}

#[test]
fn enum_mappings_preserve_wire_names_and_round_trip_domain_values() {
    for &value in Status::ALL {
        let domain: DomainStatus = value.into();
        assert_eq!(Status::from(&domain), value);
        assert_eq!(Status::from(domain), value);
    }
    assert_eq!(Status::from(DomainStatus::Retired).as_str(), "archived");
    for &value in schema::enums::Ordering::ALL {
        let domain: std::cmp::Ordering = value.into();
        assert_eq!(schema::enums::Ordering::from(domain), value);
    }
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
        include_str!("../enum-operations.graphql"),
        name,
        variables,
    )
    .await
}

#[test]
fn generated_enum_helpers_round_trip_exact_names_and_preserve_parse_errors() {
    assert_eq!(
        Status::ALL,
        &[
            Status::Active,
            Status::InProgress,
            Status::Archived,
            Status::Err,
            Status::Error
        ]
    );
    let names = Status::ALL
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert_eq!(names, ["ACTIVE", "IN_PROGRESS", "archived", "ERR", "ERROR"]);
    for &value in Status::ALL {
        assert_eq!(value.as_str().parse::<Status>().unwrap(), value);
        assert_eq!(Status::try_from(value.as_str()).unwrap(), value);
    }
    let error = "ARCHIVED".parse::<Status>().unwrap_err();
    assert_eq!(error.enum_name, "Status");
    assert_eq!(error.value, "ARCHIVED");
    assert_eq!(Status::try_from("ARCHIVED").unwrap_err(), error);
    assert!(std::error::Error::source(&error).is_none());
}

#[test]
fn generated_enum_parse_errors_convert_directly_to_private_resolver_causes() {
    fn parse(value: &str) -> gqlift::Result<Status> {
        Ok(value.parse()?)
    }
    fn convert(value: &str) -> gqlift::Result<Status> {
        Ok(Status::try_from(value)?)
    }
    assert_eq!(parse("ACTIVE").unwrap(), Status::Active);
    assert_eq!(convert("archived").unwrap(), Status::Archived);
    for error in [
        parse("private backend status").unwrap_err(),
        convert("private backend status").unwrap_err(),
    ] {
        assert_eq!(error.code(), Some("enum_value"));
        assert_eq!(error.message(), "Invalid value for enum Status.");
        let cause = std::error::Error::source(&error)
            .unwrap()
            .downcast_ref::<gqlift::input::EnumParseError>()
            .unwrap();
        assert_eq!(cause.enum_name, "Status");
        assert_eq!(cause.value, "private backend status");
        let mut output = Vec::new();
        error.encode_into(&mut output);
        assert_eq!(
            output,
            br#"{"message":"Invalid value for enum Status.","extensions":{"code":"enum_value"}}"#
        );
    }
}

#[test]
fn enum_defaults_presence_literals_lists_and_original_names_match_on_both_paths() {
    for variables in [
        serde_json::json!({}),
        serde_json::json!({"value":"archived","optional":null,"defaulted":null,"values":"IN_PROGRESS"}),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let bytes =
                block_on(run(interpreted, "Values", &State::default(), &variables)).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["data"]["literal"], "archived");
            assert_eq!(body["data"]["missing"], "ACTIVE");
            assert!(body["data"]["explicit"].is_null());
            if variables.as_object().unwrap().is_empty() {
                assert_eq!(body["data"]["echo"], "IN_PROGRESS");
                assert_eq!(body["data"]["defaulted"], "IN_PROGRESS");
                assert_eq!(
                    body["data"]["statuses"],
                    serde_json::json!(["ACTIVE", null, "archived"])
                );
            } else {
                assert_eq!(body["data"]["echo"], "archived");
                assert!(body["data"]["defaulted"].is_null());
                assert_eq!(body["data"]["statuses"], serde_json::json!(["IN_PROGRESS"]));
            }
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}

#[test]
fn shared_argument_views_keep_field_names_and_const_constructors() {
    use std::any::TypeId;

    use schema::objects::query::args::{Accept, Echo};

    const ACCEPT: Accept<'static> = Accept::new(Status::Active);
    const ECHO: Echo<'static> = Echo::new(Status::InProgress);
    assert_ne!(
        TypeId::of::<Accept<'static>>(),
        TypeId::of::<Echo<'static>>()
    );
    assert_eq!(
        std::mem::size_of::<Echo<'_>>(),
        std::mem::size_of::<Status>()
    );
    let Echo { value, .. } = ECHO;
    assert_eq!(value, Status::InProgress);
    assert_eq!(
        format!("{ACCEPT:?}"),
        "Accept { value: Active, _lifetime: PhantomData<&()> }"
    );
    assert_eq!(
        format!("{ECHO:?}"),
        "Echo { value: InProgress, _lifetime: PhantomData<&()> }"
    );
}

#[test]
fn shared_contexts_preserve_field_identity_and_direct_construction() {
    use std::any::TypeId;

    use schema::objects::query::{
        args,
        context::{Accept, Echo},
    };

    assert_ne!(
        TypeId::of::<Accept<'static, Api>>(),
        TypeId::of::<Echo<'static, Api>>()
    );
    let state = State::default();
    let cx = Echo::<Api> {
        parent: (),
        args: args::Echo::new(Status::InProgress),
        request: &state,
        loaders: &(),
        response: &gqlift::ResponsePolicy::STREAM,
    };
    assert!(cx.directives().unwrap().is_empty());
    let Echo { args, .. } = cx;
    let _: args::Echo<'_> = args;
    assert_eq!(args.value, Status::InProgress);
}

#[test]
fn native_enum_variables_and_direct_argument_construction_use_the_generated_type() {
    use schema::{
        objects::query::{self, Resolvers as _},
        operations::{input_only, native_enum},
    };
    let state = State::default();
    let inputs = native_enum::bind(native_enum::Variables {
        value: Status::Archived,
        values: Input::Value(vec![Some(Status::Active), None]),
    })
    .unwrap();
    let mut storage = native_enum::Storage::default();
    let bytes = encode(&block_on(native_enum::execute(
        &Api,
        ResolverContext::borrowed(&state, &()),
        &inputs,
        &mut storage,
    )));
    let wire = block_on(run(
        true,
        "NativeEnum",
        &State::default(),
        &serde_json::json!({"value":"archived","values":["ACTIVE",null]}),
    ))
    .unwrap();
    response::assert_equivalent(&bytes, &wire);
    let direct = block_on(Api.resolve_echo(query::context::Echo {
        parent: (),
        args: query::args::Echo::new(Status::InProgress),
        request: &state,
        loaders: &(),
        response: &gqlift::ResponsePolicy::STREAM,
    }))
    .unwrap();
    assert_eq!(direct.as_str(), "IN_PROGRESS");
    let inputs = input_only::bind(input_only::Variables {
        value: Status::Archived,
    })
    .unwrap();
    let mut storage = input_only::Storage::default();
    assert_eq!(
        encode(&block_on(input_only::execute(
            &Api,
            ResolverContext::borrowed(&state, &()),
            &inputs,
            &mut storage
        ))),
        br#"{"data":{"accept":true}}"#
    );
}

#[rstest::rstest]
#[case::unknown_name("Values", serde_json::json!({"value":"ARCHIVED"}), serde_json::json!(["value"]), "input_enum_value")]
#[case::wrong_type("Values", serde_json::json!({"value":1}), serde_json::json!(["value"]), "input_type")]
#[case::list_item("Values", serde_json::json!({"values":["ACTIVE","unknown"]}), serde_json::json!(["values", 1]), "input_enum_value")]
#[case::nested_null("Matrix", serde_json::json!({"values":[["ACTIVE"],[null]]}), serde_json::json!(["values", 1, 0]), "input_non_null")]
fn invalid_enum_variables_report_values_and_list_indices_before_resolvers_run(
    #[case] name: &str,
    #[case] variables: serde_json::Value,
    #[case] path: serde_json::Value,
    #[case] code: &str,
    #[values(false, true)] interpreted: bool,
) {
    let state = State::default();
    let error = block_on(run(interpreted, name, &state, &variables)).unwrap_err();
    assert_eq!(error.code(), code);
    assert_eq!(serde_json::to_value(error.path()).unwrap(), path);
    assert_eq!(state.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn enum_mutation_results_preserve_each_root_value_and_nullable_children() {
    let mut outputs = Vec::new();
    for interpreted in [false, true] {
        let state = State::default();
        let bytes = block_on(run(
            interpreted,
            "SetStatus",
            &state,
            &serde_json::json!({"value":"archived"}),
        ))
        .unwrap();
        assert_eq!(bytes, br#"{"data":{"first":{"status":"archived","previousStatus":"ACTIVE","history":["ACTIVE","archived"]},"second":{"status":"IN_PROGRESS","previousStatus":"archived","history":["archived","IN_PROGRESS"]}}}"#);
        assert_eq!(*state.current.lock().unwrap(), Status::InProgress);
        outputs.push(bytes);
    }
    response::assert_equivalent(&outputs[0], &outputs[1]);
}

#[test]
fn nested_enum_lists_and_argument_errors_keep_shared_completion_rules() {
    for (name, variables) in [
        (
            "Matrix",
            serde_json::json!({"values":["ACTIVE",["archived","IN_PROGRESS"]]}),
        ),
        ("ArgumentError", serde_json::json!({"value":null})),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let bytes = block_on(run(interpreted, name, &State::default(), &variables)).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if name == "Matrix" {
                assert_eq!(
                    body["data"]["matrix"],
                    serde_json::json!([["ACTIVE"], ["archived", "IN_PROGRESS"]])
                );
            } else {
                assert!(body["data"].is_null());
                assert_eq!(body["errors"][0]["path"], serde_json::json!(["bad"]));
            }
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}
