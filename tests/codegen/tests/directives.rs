//! Conditional collection, typed execution, and response order on both paths.
#![allow(
    clippy::unused_async_trait_impl,
    reason = "The fixture keeps real async resolver contracts."
)]

use std::{borrow::Cow, sync::Mutex};

use futures::executor::block_on;
use gqlift::{ResolverContext, ResolverError, input::InputError};
use gqlift_loader::{self as loading, Loaded, Loader, Source, SourceRows};
#[path = "support/execution.rs"]
mod execution;

#[path = "support/response.rs"]
mod response;
use response::encode;
mod schema {
    gqlift::include_schema!("directives.rs");
}

struct State {
    name: Mutex<String>,
    log: Mutex<Vec<String>>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            name: Mutex::new("Ada".into()),
            log: Mutex::default(),
        }
    }
}
impl State {
    fn record(&self, event: impl Into<String>) {
        self.log.lock().unwrap().push(event.into());
    }
    fn count(&self, event: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|item| *item == event)
            .count()
    }
}
struct Person {
    id: String,
    name: String,
}
struct Organization {
    id: String,
    title: String,
}
struct Directory;
impl Source for Directory {
    type Error = gqlift::ResolverError;
    type Context = State;
    type Key = String;
    type Value = Person;
    async fn fetch(
        &self,
        state: &State,
        keys: &[String],
    ) -> SourceRows<String, Person, Self::Error> {
        state.record(format!("batch:{}", keys.join(",")));
        Ok(keys
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    Ok(Person {
                        id: id.clone(),
                        name: if id == "1" {
                            state.name.lock().unwrap().clone()
                        } else {
                            "Grace".into()
                        },
                    }),
                )
            })
            .collect())
    }
}
struct Api;
impl schema::Schema for Api {
    type Request = State;
    type Loaders = Loader<Directory>;
}

impl schema::Models for Api {
    type Person = Loaded<Person>;
    type Organization = Organization;
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_marker<'a>(
        &'a self,
        cx: schema::objects::query::context::Marker<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.record(format!("marker:{}", cx.args.label));
        Ok(Cow::Borrowed(cx.args.label))
    }
    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::context::People<'a, Self>,
    ) -> gqlift::Result<Vec<Loaded<Person>>> {
        cx.request.record("people");
        Ok(loading::try_rows(cx.args.ids.iter().map(|id| cx.loaders.load(id.to_string()))).await?)
    }
    async fn resolve_search<'a>(
        &'a self,
        cx: schema::objects::query::context::Search<'a, Self>,
    ) -> gqlift::Result<Vec<schema::unions::Search<Self>>> {
        cx.request.record("search");
        Ok(vec![
            schema::unions::Search::Person(cx.loaders.load("1".to_owned()).await?),
            schema::unions::Search::Organization(Organization {
                id: "o1".into(),
                title: "Lab".into(),
            }),
        ])
    }
    async fn resolve_absent<'a>(
        &'a self,
        cx: schema::objects::query::context::Absent<'a, Self>,
    ) -> gqlift::Result<Option<Loaded<Person>>> {
        cx.request.record("absent");
        Ok(None)
    }
    async fn resolve_required_failure<'a>(
        &'a self,
        cx: schema::objects::query::context::RequiredFailure<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.record("failure");
        Err(ResolverError::from_code("boom"))
    }
    async fn resolve_number<'a>(
        &'a self,
        cx: schema::objects::query::context::Number<'a, Self>,
    ) -> gqlift::Result<i32> {
        cx.request.record("number");
        Ok(cx.args.value)
    }
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id);
    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.record(format!("name:{}", cx.parent.id));
        Ok(Cow::Borrowed(&cx.parent.name))
    }
    async fn resolve_friends<'a>(
        &'a self,
        cx: schema::objects::person::context::Friends<'a, Self>,
    ) -> gqlift::Result<Vec<Loaded<Person>>> {
        cx.request.record(format!("friends:{}", cx.parent.id));
        if cx.parent.id == "1" {
            Ok(vec![cx.loaders.load("2".into()).await?])
        } else {
            Ok(Vec::new())
        }
    }
    async fn resolve_fail<'a>(
        &'a self,
        cx: schema::objects::person::context::Fail<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.record("child_failure");
        Err(ResolverError::from_code("child_boom"))
    }
}
impl schema::objects::organization::Resolvers for Api {
    schema::objects::organization::fields!(id, title);
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_write<'a>(
        &'a self,
        cx: schema::objects::mutation::context::Write<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        cx.request.record(format!("write:{}", cx.args.value));
        cx.args
            .value
            .clone_into(&mut cx.request.name.lock().unwrap());
        cx.loaders.invalidate(&"1".to_owned());
        cx.loaders
            .load("1".into())
            .await
            .map_err(ResolverError::from)
    }
}
async fn run(
    interpreted: bool,
    name: &str,
    state: &State,
    variables: &serde_json::Value,
) -> Result<Vec<u8>, InputError> {
    let loaders = Loader::new(Directory);
    execution::run::<schema::Definition, _>(
        &Api,
        ResolverContext::borrowed(state, &loaders),
        interpreted,
        include_str!("../directive-operations.graphql"),
        name,
        variables,
    )
    .await
}
fn parity(name: &str, variables: &serde_json::Value, expected: &str) {
    let mut outputs = Vec::new();
    for interpreted in [false, true] {
        let bytes = block_on(run(interpreted, name, &State::default(), variables)).unwrap();
        assert_eq!(std::str::from_utf8(&bytes).unwrap(), expected);
        outputs.push(bytes);
    }
    response::assert_equivalent(&outputs[0], &outputs[1]);
}

#[test]
fn shared_conditional_groups_preserve_selection_slots_order_aliases_and_error_paths() {
    for (name, hidden, shown) in [
        (
            "SharedFirst",
            r#"{"data":{"people":[{"id":"1","friends":[{"id":"2"}]}]}}"#,
            r#"{"data":{"people":[{"id":"1","name":"Ada","friends":[{"id":"2"}]}]}}"#,
        ),
        (
            "SharedRepeated",
            r#"{"data":{"people":[{"id":"1","friends":[{"id":"2"}]}]}}"#,
            r#"{"data":{"people":[{"id":"1","name":"Ada","friends":[{"id":"2"}]}]}}"#,
        ),
        (
            "SharedShifted",
            r#"{"data":{"prefix":"prefix","people":[{"id":"1","friends":[{"id":"2"}]}]}}"#,
            r#"{"data":{"prefix":"prefix","people":[{"id":"1","name":"Ada","friends":[{"id":"2"}]}]}}"#,
        ),
        (
            "SharedAliased",
            r#"{"data":{"people":[{"other":"1","peers":[{"friendId":"2"}]}]}}"#,
            r#"{"data":{"people":[{"other":"1","name":"Ada","peers":[{"friendId":"2"}]}]}}"#,
        ),
        (
            "SharedOrdered",
            r#"{"data":{"people":[{"id":"1","friends":[{"id":"2"}]}]}}"#,
            r#"{"data":{"people":[{"name":"Ada","id":"1","friends":[{"id":"2"}]}]}}"#,
        ),
    ] {
        for show in [false, true] {
            for fail in [false, true] {
                let variables = serde_json::json!({"show":show,"fail":fail});
                let mut outputs = Vec::new();
                for interpreted in [false, true] {
                    let state = State::default();
                    let bytes = block_on(run(interpreted, name, &state, &variables)).unwrap();
                    assert_eq!(state.count("child_failure"), usize::from(fail));
                    if fail {
                        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                        assert!(body["data"].is_null());
                        assert_eq!(body["errors"].as_array().unwrap().len(), 1);
                        let (parent, child) = if name == "SharedAliased" {
                            ("peers", "problem")
                        } else {
                            ("friends", "fail")
                        };
                        assert_eq!(
                            body["errors"][0]["path"],
                            serde_json::json!(["people", 0, parent, 0, child])
                        );
                    } else {
                        assert_eq!(
                            std::str::from_utf8(&bytes).unwrap(),
                            if show { shown } else { hidden }
                        );
                    }
                    outputs.push(bytes);
                }
                response::assert_equivalent(&outputs[0], &outputs[1]);
            }
        }
    }
}

#[test]
fn directives_merge_before_execution_and_order_by_first_included_occurrence() {
    for (show, hide, expected) in [
        (
            true,
            false,
            r#"{"data":{"first":"first","middle":"middle","both":"both"}}"#,
        ),
        (
            false,
            false,
            r#"{"data":{"middle":"middle","first":"first"}}"#,
        ),
        (
            true,
            true,
            r#"{"data":{"first":"first","middle":"middle"}}"#,
        ),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let state = State::default();
            let bytes = block_on(run(
                interpreted,
                "Conditional",
                &state,
                &serde_json::json!({"show":show,"hide":hide}),
            ))
            .unwrap();
            assert_eq!(std::str::from_utf8(&bytes).unwrap(), expected);
            assert_eq!(state.count("marker:first"), 1);
            assert_eq!(state.count("marker:middle"), 1);
            assert_eq!(state.count("marker:both"), usize::from(show && !hide));
            assert_eq!(state.count("failure"), 0);
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}
#[test]
fn directive_children_merge_only_included_contributions_and_skip_loader_work() {
    for (left, right, expected) in [
        (false, false, r#"{"data":{"people":[{"id":"1"}]}}"#),
        (
            true,
            false,
            r#"{"data":{"people":[{"name":"Ada","id":"1","friends":[{"id":"2"}]}]}}"#,
        ),
        (
            false,
            true,
            r#"{"data":{"people":[{"id":"1","name":"Ada","friends":[{"name":"Grace"}]}]}}"#,
        ),
        (
            true,
            true,
            r#"{"data":{"people":[{"name":"Ada","id":"1","friends":[{"id":"2","name":"Grace"}]}]}}"#,
        ),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let state = State::default();
            let bytes = block_on(run(
                interpreted,
                "Children",
                &state,
                &serde_json::json!({"left":left,"right":right}),
            ))
            .unwrap();
            assert_eq!(std::str::from_utf8(&bytes).unwrap(), expected);
            assert_eq!(state.count("friends:1"), usize::from(left || right));
            assert_eq!(state.count("batch:2"), usize::from(left || right));
            assert_eq!(state.count("name:1"), usize::from(left || right));
            assert_eq!(state.count("name:2"), usize::from(right));
            assert_eq!(state.count("child_failure"), 0);
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}
#[test]
fn directive_fragments_apply_to_abstract_types_and_revisit_excluded_spreads() {
    for (early, late, details, expected) in [
        (
            true,
            false,
            true,
            r#"{"data":{"search":[{"id":"1","__typename":"Person","name":"Ada","friends":[{"id":"2"}]},{"id":"o1","__typename":"Organization","title":"Lab"}]}}"#,
        ),
        (
            false,
            true,
            false,
            r#"{"data":{"search":[{"__typename":"Person","id":"1"},{"__typename":"Organization","id":"o1"}]}}"#,
        ),
        (
            false,
            false,
            true,
            r#"{"data":{"search":[{"__typename":"Person","name":"Ada","friends":[{"id":"2"}],"id":"1"},{"__typename":"Organization","title":"Lab","id":"o1"}]}}"#,
        ),
    ] {
        parity(
            "Fragments",
            &serde_json::json!({"early":early,"late":late,"details":details}),
            expected,
        );
    }
    for (a, b, expected) in [
        (
            true,
            true,
            r#"{"data":{"a":"a","b":"b","middle":"middle"}}"#,
        ),
        (
            false,
            true,
            r#"{"data":{"middle":"middle","a":"a","b":"b"}}"#,
        ),
        (
            false,
            false,
            r#"{"data":{"middle":"middle","a":"a","b":"b"}}"#,
        ),
    ] {
        parity(
            "RepeatedSpread",
            &serde_json::json!({"a":a,"b":b}),
            expected,
        );
    }
}
#[test]
fn conditional_mutations_follow_selected_order_and_complete_before_later_writes() {
    for (early, later, expected, writes) in [
        (
            true,
            true,
            r#"{"data":{"a":{"name":"A","id":"1"},"b":{"name":"B","id":"1"}}}"#,
            vec!["write:A", "write:B"],
        ),
        (
            false,
            true,
            r#"{"data":{"b":{"name":"B","id":"1"},"a":{"id":"1"}}}"#,
            vec!["write:B", "write:A"],
        ),
        (true, false, r#"{"data":{"a":{"id":"1"}}}"#, vec!["write:A"]),
        (
            false,
            false,
            r#"{"data":{"a":{"id":"1"}}}"#,
            vec!["write:A"],
        ),
    ] {
        for interpreted in [false, true] {
            let state = State::default();
            let bytes = block_on(run(
                interpreted,
                "Ordered",
                &state,
                &serde_json::json!({"early":early,"later":later}),
            ))
            .unwrap();
            assert_eq!(std::str::from_utf8(&bytes).unwrap(), expected);
            assert_eq!(
                state
                    .log
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|event| event.starts_with("write:"))
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                writes
            );
            assert_eq!(state.count("write:NEVER"), 0);
        }
    }
    for name in ["SkipAll", "EmptyMutation"] {
        for interpreted in [false, true] {
            let state = State::default();
            let bytes = block_on(run(
                interpreted,
                name,
                &state,
                &serde_json::json!({"skip":true}),
            ))
            .unwrap();
            assert_eq!(bytes, br#"{"data":{}}"#);
            assert!(state.log.lock().unwrap().is_empty());
        }
    }
}
#[test]
fn excluded_errors_and_empty_selection_sets_produce_no_child_work() {
    for (name, variables, expected) in [
        (
            "Contradiction",
            serde_json::json!({"show":true}),
            r#"{"data":{}}"#,
        ),
        (
            "Contradiction",
            serde_json::json!({"show":false}),
            r#"{"data":{}}"#,
        ),
        ("OnlyLiterals", serde_json::json!({}), r#"{"data":{}}"#),
        (
            "EmptyObject",
            serde_json::json!({"show":false}),
            r#"{"data":{"people":[{}]}}"#,
        ),
        (
            "AbsentChildren",
            serde_json::json!({"show":true}),
            r#"{"data":{"absent":null}}"#,
        ),
        (
            "LiteralEmpty",
            serde_json::json!({}),
            r#"{"data":{"search":[{},{}]}}"#,
        ),
        (
            "SkippedArgumentError",
            serde_json::json!({"skip":true,"value":null}),
            r#"{"data":{"after":"after"}}"#,
        ),
    ] {
        for interpreted in [false, true] {
            let state = State::default();
            let bytes = block_on(run(interpreted, name, &state, &variables)).unwrap();
            assert_eq!(std::str::from_utf8(&bytes).unwrap(), expected);
            assert_eq!(state.count("failure"), 0);
            assert_eq!(state.count("child_failure"), 0);
            assert_eq!(state.count("name:1"), 0);
            assert_eq!(state.count("number"), 0);
        }
    }
}
#[test]
fn directive_variable_errors_stop_execution_and_defaults_apply_on_both_paths() {
    for (variables, code) in [
        (serde_json::json!({}), "input_required"),
        (serde_json::json!({"show":null}), "input_non_null"),
        (serde_json::json!({"show":"true"}), "input_type"),
    ] {
        for interpreted in [false, true] {
            let state = State::default();
            let error = block_on(run(interpreted, "Conditional", &state, &variables)).unwrap_err();
            assert_eq!(error.code(), code);
            assert_eq!(error.path(), ["show"]);
            assert!(state.log.lock().unwrap().is_empty());
        }
    }
    parity(
        "Conditional",
        &serde_json::json!({"show":true}),
        r#"{"data":{"first":"first","middle":"middle","both":"both"}}"#,
    );
}
#[test]
fn nullable_directive_variables_apply_defaults_but_reject_explicit_null() {
    use gqlift::input::Input;
    use schema::operations::{defaulted_conditions, defaulted_contradiction};

    for (name, variable) in [
        ("DefaultedConditions", "show"),
        ("DefaultedConditions", "hide"),
        ("DefaultedContradiction", "show"),
    ] {
        for interpreted in [false, true] {
            let state = State::default();
            let variables = serde_json::json!({variable: null});
            let error = block_on(run(interpreted, name, &state, &variables)).unwrap_err();
            assert_eq!(error.code(), "input_non_null");
            assert_eq!(error.path(), [variable]);
            assert!(state.log.lock().unwrap().is_empty());
        }
    }
    parity(
        "DefaultedConditions",
        &serde_json::json!({}),
        r#"{"data":{"included":"included","inline":"inline","fragment":"fragment"}}"#,
    );
    parity(
        "DefaultedConditions",
        &serde_json::json!({"show":false,"hide":true}),
        r#"{"data":{}}"#,
    );
    parity(
        "DefaultedContradiction",
        &serde_json::json!({}),
        r#"{"data":{}}"#,
    );

    for (show, hide, variable) in [
        (Input::Null, Input::Missing, "show"),
        (Input::Missing, Input::Null, "hide"),
    ] {
        let error = defaulted_conditions::bind(
            defaulted_conditions::Variables::builder()
                .show(show)
                .hide(hide)
                .build(),
        )
        .unwrap_err();
        assert_eq!(error.code(), "input_non_null");
        assert_eq!(error.path(), [variable]);
    }
    let error = defaulted_contradiction::bind(
        defaulted_contradiction::Variables::builder()
            .show(Input::Null)
            .build(),
    )
    .unwrap_err();
    assert_eq!(error.code(), "input_non_null");
    assert_eq!(error.path(), ["show"]);
    defaulted_conditions::bind(defaulted_conditions::Variables::builder().build()).unwrap();
}
#[test]
fn interpreted_error_locations_include_only_active_occurrences() {
    for (first, second, count) in [
        (true, false, 1),
        (false, true, 1),
        (true, true, 2),
        (false, false, 0),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let state = State::default();
            let bytes = block_on(run(
                interpreted,
                "Errors",
                &state,
                &serde_json::json!({"first":first,"second":second}),
            ))
            .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if count == 0 {
                assert_eq!(bytes, br#"{"data":{"after":"after"}}"#);
            } else {
                assert!(body["data"].is_null());
                assert_eq!(body["errors"].as_array().unwrap().len(), 1);
                assert_eq!(body["errors"][0]["path"], serde_json::json!(["x"]));
                if interpreted {
                    assert_eq!(
                        body["errors"][0]["locations"].as_array().unwrap().len(),
                        count
                    );
                }
            }
            assert_eq!(state.count("failure"), usize::from(first || second));
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}
#[test]
fn native_directive_variables_and_reused_model_storage_do_not_retain_old_selections() {
    use schema::operations::children;
    let state = State::default();
    let loaders = Loader::new(Directory);
    let mut storage = children::Storage::default();
    for (left, right) in [(true, true), (false, false), (false, true), (true, false)] {
        let inputs = children::bind(
            children::Variables::builder()
                .left(left)
                .right(right)
                .build(),
        )
        .unwrap();
        let bytes = encode(&block_on(children::execute(
            &Api,
            ResolverContext::borrowed(&state, &loaders),
            &inputs,
            &mut storage,
        )));
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let person = &body["data"]["people"][0];
        assert_eq!(person.get("name").is_some(), left || right);
        assert_eq!(person.get("friends").is_some(), left || right);
    }
}

#[test]
fn conditional_mutation_failures_stop_later_writes_only_when_included() {
    for fail in [false, true] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let state = State::default();
            let bytes = block_on(run(
                interpreted,
                "StopAfterFailure",
                &state,
                &serde_json::json!({"fail":fail}),
            ))
            .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(state.count("write:A"), usize::from(fail));
            assert_eq!(state.count("write:B"), usize::from(!fail));
            if fail {
                assert!(body["data"].is_null());
                assert_eq!(body["errors"][0]["path"], serde_json::json!(["a", "fail"]));
            } else {
                assert_eq!(bytes, br#"{"data":{"b":{"name":"B"}}}"#);
            }
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}

#[test]
fn interpreted_merged_error_locations_preserve_unicode_columns() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            "{ marker(label: \"é\") x: requiredFailure\n x: requiredFailure }",
            None,
        )
        .unwrap();
    let variables = serde_json::json!({});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let state = State::default();
    let loaders = Loader::new(Directory);
    let mut storage = schema::dynamic::Storage::default();
    let bytes = encode(&block_on(schema::dynamic::execute(
        &Api,
        ResolverContext::borrowed(&state, &loaders),
        &inputs,
        &mut storage,
    )));
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["errors"][0]["path"], serde_json::json!(["x"]));
    assert_eq!(
        body["errors"][0]["locations"],
        serde_json::json!([
            {"line": 1, "column": 22},
            {"line": 2, "column": 2},
        ])
    );
}
