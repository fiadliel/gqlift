//! Generated Object/List contracts, flat model columns, and request propagation.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Example and test resolvers retain the lazy async shape of application backends."
)]

use std::{
    borrow::Cow,
    future::{Future, poll_fn},
    mem::DropGuard,
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll, Waker},
};

use futures::{channel::oneshot, executor::block_on};
use gqlift::{ResolverContext, ResolverError};
use gqlift_loader::{Loader, Progress, Serve, Source, SourceRows};

#[path = "support/response.rs"]
mod response;
use response::json;

mod schema {
    gqlift::include_schema!("objects.rs");
}

#[derive(Default)]
struct State {
    omit_viewer: bool,
    people_calls: AtomicUsize,
    second_people: Option<[u32; 2]>,
    delayed_people: Mutex<Option<oneshot::Receiver<()>>>,
    block_stats: AtomicBool,
    block_name: AtomicBool,
    block_required_viewer: AtomicBool,
    stats_drops: AtomicUsize,
    fail_name: Option<u32>,
    fail_note: Option<u32>,
    fail_required_number: bool,
    visits: Mutex<Vec<(u32, usize)>>,
}

#[derive(Default)]
struct Permissions {
    calls: Mutex<Vec<Vec<u32>>>,
}
impl Source for Permissions {
    type Error = gqlift::ResolverError;
    type Context = State;
    type Key = u32;
    type Value = bool;
    async fn fetch(&self, _: &State, keys: &[u32]) -> SourceRows<u32, bool, Self::Error> {
        self.calls.lock().unwrap().push(keys.to_vec());
        Ok(keys.iter().rev().map(|&key| (key, Ok(true))).collect())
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

type Matrix = Option<Vec<Option<Vec<Option<Person>>>>>;

struct Person {
    id: u32,
    name: String,
    drops: Arc<AtomicUsize>,
}
impl Drop for Person {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Api {
    drops: Arc<AtomicUsize>,
    calls: AtomicUsize,
}
impl Api {
    fn grid(&self) -> Vec<Vec<Person>> {
        vec![
            vec![self.person(1)],
            vec![],
            vec![self.person(3), self.person(2)],
        ]
    }

    fn person(&self, id: u32) -> Person {
        Person {
            id,
            name: format!("person {id}"),
            drops: Arc::clone(&self.drops),
        }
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
    async fn resolve_stats(
        &self,
        cx: schema::objects::query::context::Stats<'_, Self>,
    ) -> gqlift::Result<i32> {
        let _guard = DropGuard::new(&cx.request.stats_drops, |count| {
            count.fetch_add(1, Ordering::Relaxed);
        });
        poll_fn(|_| {
            if cx.request.block_stats.load(Ordering::Relaxed) {
                Poll::Pending
            } else {
                Poll::Ready(Ok(42))
            }
        })
        .await
    }

    async fn resolve_viewer(
        &self,
        cx: schema::objects::query::context::Viewer<'_, Self>,
    ) -> gqlift::Result<Option<Person>> {
        Ok((!cx.request.omit_viewer).then(|| self.person(1)))
    }

    async fn resolve_required_viewer(
        &self,
        cx: schema::objects::query::context::RequiredViewer<'_, Self>,
    ) -> gqlift::Result<Person> {
        poll_fn(|_| {
            if cx.request.block_required_viewer.load(Ordering::Relaxed) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        Ok(self.person(2))
    }

    async fn resolve_people(
        &self,
        cx: schema::objects::query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Option<Person>>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if cx.request.people_calls.fetch_add(1, Ordering::Relaxed) == 1 {
            let delay = cx.request.delayed_people.lock().unwrap().take();
            if let Some(delay) = delay {
                delay.await.unwrap();
            }
            if let Some([first, second]) = cx.request.second_people {
                return Ok(vec![
                    Some(self.person(first)),
                    None,
                    Some(self.person(second)),
                ]);
            }
        }
        Ok(vec![Some(self.person(1)), None, Some(self.person(2))])
    }

    async fn resolve_matrix(
        &self,
        _cx: schema::objects::query::context::Matrix<'_, Self>,
    ) -> gqlift::Result<Matrix> {
        Ok(Some(vec![
            Some(vec![Some(self.person(1)), None]),
            None,
            Some(vec![Some(self.person(2))]),
        ]))
    }

    async fn resolve_nullable_rows(
        &self,
        _: schema::objects::query::context::NullableRows<'_, Self>,
    ) -> gqlift::Result<Vec<Option<Vec<Person>>>> {
        Ok(self.grid().into_iter().map(Some).collect())
    }

    async fn resolve_nullable_grid(
        &self,
        _: schema::objects::query::context::NullableGrid<'_, Self>,
    ) -> gqlift::Result<Option<Vec<Vec<Person>>>> {
        Ok(Some(self.grid()))
    }

    async fn resolve_required_grid(
        &self,
        _: schema::objects::query::context::RequiredGrid<'_, Self>,
    ) -> gqlift::Result<Vec<Vec<Person>>> {
        Ok(self.grid())
    }

    async fn resolve_numbers(
        &self,
        _cx: schema::objects::query::context::Numbers<'_, Self>,
    ) -> gqlift::Result<Option<Vec<Option<f64>>>> {
        Ok(Some(vec![Some(1.0), None, Some(f64::NAN), Some(2.0)]))
    }

    async fn resolve_required_numbers(
        &self,
        cx: schema::objects::query::context::RequiredNumbers<'_, Self>,
    ) -> gqlift::Result<Vec<f64>> {
        Ok(vec![
            1.0,
            if cx.request.fail_required_number {
                f64::NAN
            } else {
                2.0
            },
        ])
    }
}

impl schema::objects::person::Resolvers for Api {
    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.visits.lock().unwrap().push((
            cx.parent.id,
            std::ptr::from_ref::<Person>(cx.parent) as usize,
        ));
        let name = cx.parent.name.as_str();
        cx.loaders.permissions.load(cx.parent.id).await?;
        poll_fn(|_| {
            if cx.request.block_name.load(Ordering::Relaxed) {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        if cx.request.fail_name == Some(cx.parent.id) {
            return Err(ResolverError::from_code("name_unavailable"));
        }
        Ok(Cow::Borrowed(name))
    }

    async fn resolve_note<'a>(
        &'a self,
        cx: schema::objects::person::context::Note<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        if cx.request.fail_note == Some(cx.parent.id) {
            Err(ResolverError::from_code("note_unavailable"))
        } else {
            Ok(None)
        }
    }

    async fn resolve_friends(
        &self,
        cx: schema::objects::person::context::Friends<'_, Self>,
    ) -> gqlift::Result<Vec<Option<Person>>> {
        let ids: &[u32] = match cx.parent.id {
            1 => &[11, 0, 12],
            2 => &[21],
            11 => &[111],
            21 => &[211],
            _ => &[],
        };
        Ok(ids
            .iter()
            .map(|&id| (id != 0).then(|| self.person(id)))
            .collect())
    }
}

fn assert_send<T: Send>(_: &T) {}

#[test]
fn run_into_handles_argument_free_operations_and_releases_models() {
    let api = Api::default();
    let state = State::default();
    let loads = Loads::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let mut output = b"prefix:".to_vec();
    let variables = serde_json::json!({});
    let future =
        schema::operations::direct_objects::run_into(&api, context, &variables, &mut output);
    assert_send(&future);
    block_on(future).unwrap();
    assert_eq!(
        output,
        br#"prefix:{"data":{"viewer":{"label":"person 1"},"required":{"label":"person 2"}}}"#
    );
    assert_eq!(api.drops.load(Ordering::Relaxed), 2);

    for variables in [serde_json::Value::Null, serde_json::json!([])] {
        let before = output.clone();
        let error = block_on(schema::operations::direct_objects::run_into(
            &api,
            context,
            &variables,
            &mut output,
        ))
        .unwrap_err();
        std::assert_matches!(error, gqlift::operation::Error::Input { .. });
        assert_eq!(output, before);
        assert_eq!(api.drops.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn owned_run_releases_models_and_preserves_field_errors() {
    let drops;
    let response = {
        let api = Api::default();
        drops = api.drops.clone();
        let state = State {
            fail_name: Some(1),
            ..State::default()
        };
        let loads = Loads::default();
        let context = ResolverContext::borrowed(&state, &loads);
        let variables = serde_json::json!({});
        let future = schema::operations::direct_objects::run(&api, context, &variables);
        assert_send(&future);
        block_on(future).unwrap()
    };
    assert_eq!(drops.load(Ordering::Relaxed), 2);
    assert_eq!(
        response.status,
        gqlift::operation::ExecutionStatus::FieldErrors
    );
    assert_eq!(response.cache_policy, gqlift::CachePolicy::NoStore);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    assert!(body["data"]["viewer"].is_null());
    assert_eq!(body["data"]["required"]["label"], "person 2");
    assert_eq!(body["errors"][0]["extensions"]["code"], "name_unavailable");
}

#[test]
fn generated_lists_flatten_each_level_and_preserve_sparse_parent_links() {
    let api = Api::default();
    let state = State::default();
    let loads = Loads::default();
    let execution_context = ResolverContext::borrowed(&state, &loads);
    let mut storage = schema::operations::tree::Storage::<Api>::default();
    let future = schema::operations::tree::execute(&api, &execution_context, &mut storage);
    assert_send(&future);
    let response = block_on(future);
    assert!(response.errors().is_empty());
    let body = json(&response);
    assert_eq!(body["data"]["viewers"][0]["label"], "person 1");
    assert!(body["data"]["viewers"][1].is_null());
    assert_eq!(
        body["data"]["viewers"][2]["friends"][0]["label"],
        "person 21"
    );
    assert!(body["data"]["viewers"][0]["friends"][1].is_null());
    assert_eq!(
        body["data"]["viewers"][2]["friends"][0]["friends"][0]["label"],
        "person 211"
    );
    assert_eq!(
        *loads.permissions.source.calls.lock().unwrap(),
        [vec![1, 2, 11, 12, 21, 111, 211]]
    );
    let visits = state.visits.lock().unwrap();
    let middle = visits
        .iter()
        .filter(|(id, _)| (10..100).contains(id))
        .collect::<Vec<_>>();
    assert_eq!(middle.len(), 3);
    assert_eq!(middle[1].1 - middle[0].1, std::mem::size_of::<Person>());
    assert_eq!(middle[2].1 - middle[1].1, std::mem::size_of::<Person>());
    assert_eq!(api.drops.load(Ordering::Relaxed), 0);
    drop(response);
    assert_eq!(api.drops.load(Ordering::Relaxed), 0);
    drop(visits);
    storage.reset();
    assert_eq!(api.drops.load(Ordering::Relaxed), 7);
}

#[test]
fn failed_list_items_keep_their_full_path_and_do_not_shift_later_children() {
    let api = Api::default();
    let state = State {
        fail_name: Some(11),
        ..State::default()
    };
    let loads = Loads::default();
    let mut storage = schema::operations::tree::Storage::<Api>::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let response = block_on(schema::operations::tree::execute(
        &api,
        context,
        &mut storage,
    ));
    let body = json(&response);
    assert!(body["data"]["viewers"][0]["friends"][0].is_null());
    assert_eq!(
        body["data"]["viewers"][0]["friends"][2]["label"],
        "person 12"
    );
    assert_eq!(
        body["data"]["viewers"][2]["friends"][0]["label"],
        "person 21"
    );
    assert_eq!(
        body["errors"][0]["path"],
        serde_json::json!(["viewers", 0, "friends", 0, "label"])
    );
}

#[test]
fn shared_nested_groups_preserve_bytes_and_error_paths_at_different_column_offsets() {
    for failure in [None, Some(1), Some(11), Some(111)] {
        let api = Api::default();
        let state = State {
            fail_name: failure,
            ..State::default()
        };
        macro_rules! execute {
            ($operation:ident) => {{
                let loads = Loads::default();
                let mut storage = schema::operations::$operation::Storage::<Api>::default();
                let context = ResolverContext::borrowed(&state, &loads);
                let response = block_on(schema::operations::$operation::execute(
                    &api,
                    context,
                    &mut storage,
                ));
                let mut bytes = Vec::new();
                response.encode_into(&mut bytes).unwrap();
                bytes
            }};
        }
        let original = execute!(tree);
        let shifted = execute!(shifted_tree);
        let mut normalized = br#"{"data":{"#.to_vec();
        normalized.extend_from_slice(shifted.strip_prefix(br#"{"data":{"stats":42,"#).unwrap());
        assert_eq!(original, normalized, "failure at model {failure:?}");
    }
}

#[test]
fn object_failure_preserves_selected_sibling_errors() {
    let api = Api::default();
    let state = State {
        fail_name: Some(1),
        fail_note: Some(1),
        ..State::default()
    };
    let loads = Loads::default();
    let mut storage = schema::operations::tree::Storage::<Api>::default();
    let body = json(&block_on(schema::operations::tree::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    assert!(body["data"]["viewers"][0].is_null());
    assert_eq!(body["data"]["viewers"][2]["label"], "person 2");
    assert_eq!(
        body["errors"][0]["path"],
        serde_json::json!(["viewers", 0, "label"])
    );
    assert_eq!(
        body["errors"][1]["path"],
        serde_json::json!(["viewers", 0, "note"])
    );
}

#[test]
fn nested_lists_and_scalar_nullability_use_the_same_shape_rules() {
    let api = Api::default();
    let state = State {
        fail_name: Some(1),
        ..State::default()
    };
    let loads = Loads::default();
    let mut storage = schema::operations::matrix::Storage::<Api>::default();
    let body = json(&block_on(schema::operations::matrix::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    assert_eq!(
        body["data"]["matrix"],
        serde_json::json!([[null, null], null, [{"label":"person 2"}]])
    );
    assert_eq!(
        body["errors"][0]["path"],
        serde_json::json!(["matrix", 0, 0, "label"])
    );
    let mut storage = schema::operations::scalars::Storage::<Api>::default();
    let body = json(&block_on(schema::operations::scalars::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    assert_eq!(
        body["data"]["values"],
        serde_json::json!([1.0, null, null, 2.0])
    );
    assert_eq!(body["errors"][0]["path"], serde_json::json!(["values", 2]));
    let state = State {
        fail_required_number: true,
        ..State::default()
    };
    let body = json(&block_on(schema::operations::scalars::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    assert!(body["data"].is_null());
    assert_eq!(
        body["errors"][1]["path"],
        serde_json::json!(["required", 1])
    );
}

#[test]
fn nested_object_failures_stop_at_the_nearest_nullable_boundary() {
    use schema::operations::boundaries;
    use serde_json::json;

    let plan = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
        .unwrap()
        .prepare(
            include_str!("../object-operations.graphql"),
            Some("Boundaries"),
        )
        .unwrap();
    let api = Api::default();
    let mut registered = boundaries::Storage::default();
    let mut interpreted = schema::dynamic::Storage::default();
    // Reuse storage after failures, including a null root followed by a clean run.
    for root in [true, false] {
        for fail_name in [Some(1), Some(2), Some(3), None] {
            for fail_note in [None, Some(1), Some(2), Some(3)] {
                let state = State {
                    fail_name,
                    fail_note,
                    ..State::default()
                };
                let variables = json!({"root":root});
                let loads = Loads::default();
                let inputs = boundaries::decode(&variables).unwrap();
                let fixed = response::encode(&block_on(boundaries::execute(
                    &api,
                    ResolverContext::borrowed(&state, &loads),
                    &inputs,
                    &mut registered,
                )));
                let loads = Loads::default();
                let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
                let dynamic = response::encode(&block_on(schema::dynamic::execute(
                    &api,
                    ResolverContext::borrowed(&state, &loads),
                    &inputs,
                    &mut interpreted,
                )));
                response::assert_equivalent(&fixed, &dynamic);
                check_boundaries(&fixed, root, fail_name, fail_note);
            }
        }
    }
}

fn check_boundaries(bytes: &[u8], root: bool, fail_name: Option<u32>, fail_note: Option<u32>) {
    use serde_json::{Value, json};

    let person = |id| json!({"label":format!("person {id}"),"note":null});
    let mut items = json!([[person(1), null], null, [person(2)]]);
    let grid = json!([[person(1)], [], [person(3), person(2)]]);
    let mut rows = grid.clone();
    if let Some(id) = fail_name {
        let row = if id == 1 { 0 } else { 2 };
        rows[row] = Value::Null;
        if id != 3 {
            items[row][0] = Value::Null;
        }
    }
    let mut expected = json!({"items":items, "rows":rows, "grid":grid, "after":42});
    if fail_name.is_some() {
        expected["grid"] = Value::Null;
    }
    if root {
        if fail_name.is_some() {
            expected = Value::Null;
        } else {
            expected["required"] = grid;
        }
    }
    let body: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(body.get("data"), Some(&expected), "{body}");

    // Even when a whole row or the root disappears, every failure keeps
    // its original response index and alias, including later sibling errors.
    let mut errors = Vec::new();
    let sparse = [(1, 0, 0), (2, 2, 0)];
    let dense = [(1, 0, 0), (3, 2, 0), (2, 2, 1)];
    for field in ["items", "rows", "grid", "required"] {
        if field == "required" && !root {
            continue;
        }
        let positions = if field == "items" {
            &sparse[..]
        } else {
            &dense[..]
        };
        for &(id, row, column) in positions {
            if fail_name == Some(id) {
                errors.push((
                    json!([field, row, column, "label"]),
                    json!("name_unavailable"),
                ));
            }
            if fail_note == Some(id) {
                errors.push((
                    json!([field, row, column, "note"]),
                    json!("note_unavailable"),
                ));
            }
        }
    }
    if errors.is_empty() {
        assert!(body.get("errors").is_none(), "{body}");
        return;
    }
    let actual: Vec<_> = body["errors"]
        .as_array()
        .expect("field failures must produce an errors array")
        .iter()
        .map(|error| (error["path"].clone(), error["extensions"]["code"].clone()))
        .collect();
    assert_eq!(actual, errors, "{body}");
}

#[test]
fn generated_execution_is_lazy_and_reuses_model_columns() {
    let api = Api::default();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::tree::Storage::<Api>::default();
    drop(schema::operations::tree::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    ));
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
    drop(block_on(schema::operations::tree::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    let original = std::mem::take(&mut *state.visits.lock().unwrap());
    drop(block_on(schema::operations::tree::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    assert_eq!(*state.visits.lock().unwrap(), original);
    assert_eq!(api.drops.load(Ordering::Relaxed), 7);
}

#[test]
fn interpreted_storage_routes_aliases_and_releases_models_when_plan_shape_changes() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let branched = interpreter
        .prepare(
            "query Branches($children: Boolean!) {
                first: viewer { name friends @include(if: $children) { name } }
                stats
                second: requiredViewer { name friends @include(if: $children) { name } }
            }",
            None,
        )
        .unwrap();
    let scalar = interpreter.prepare("{ stats }", None).unwrap();
    let single = interpreter.prepare("{ viewer { name } }", None).unwrap();
    let api = Api::default();
    let state = State::default();
    let loads = Loads::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let mut storage = schema::dynamic::Storage::default();
    let expected_tree = serde_json::json!({"data": {
        "first": {"name": "person 1", "friends": [{"name": "person 11"}, null, {"name": "person 12"}]},
        "stats": 42,
        "second": {"name": "person 2", "friends": [{"name": "person 21"}]}
    }});
    // Drop counts are cumulative: each execution releases the preceding run's models.
    for (plan, variables, expected, expected_drops) in [
        (
            &branched,
            serde_json::json!({"children": true}),
            expected_tree.clone(),
            0, // First execution: storage starts empty.
        ),
        (
            &branched,
            serde_json::json!({"children": false}),
            serde_json::json!({"data": {
                "first": {"name": "person 1"}, "stats": 42, "second": {"name": "person 2"}
            }}),
            5, // Previous run retained 2 root models + 3 friends (11, 12, 21).
        ),
        (
            &scalar,
            serde_json::json!({}),
            serde_json::json!({"data": {"stats": 42}}),
            7, // Previous run retained 2 root models with children excluded.
        ),
        (
            &single,
            serde_json::json!({}),
            serde_json::json!({"data": {"viewer": {"name": "person 1"}}}),
            7, // The scalar-only run retained no models.
        ),
        (
            &branched,
            serde_json::json!({"children": true}),
            expected_tree,
            8, // Previous run retained only the viewer.
        ),
    ] {
        let inputs = schema::dynamic::decode(plan, &variables).unwrap();
        let response = block_on(schema::dynamic::execute(
            &api,
            context,
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        assert_eq!(json(&response), expected);
        drop(response);
        assert_eq!(api.drops.load(Ordering::Relaxed), expected_drops);
    }
    // Final run retained 2 root models + 3 friends: 8 + 5 = 13 total drops.
    storage.reset();
    assert_eq!(api.drops.load(Ordering::Relaxed), 13);
}

#[test]
fn aliases_share_application_loader_cache_and_empty_selections_resolve_nothing() {
    let api = Api::default();
    let state = State::default();
    let loads = Loads::default();
    let mut storage = schema::operations::aliases::Storage::<Api>::default();
    let body = json(&block_on(schema::operations::aliases::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    assert_eq!(body["data"]["first"], body["data"]["second"]);
    assert_eq!(
        *loads.permissions.source.calls.lock().unwrap(),
        [vec![1, 2]]
    );
    let mut storage = schema::operations::empty::Storage::<Api>::default();
    let calls = api.calls.load(Ordering::Relaxed);
    let body = json(&block_on(schema::operations::empty::execute(
        &api,
        ResolverContext::borrowed(&state, &loads),
        &mut storage,
    )));
    assert_eq!(body, serde_json::json!({"data":{}}));
    assert_eq!(api.calls.load(Ordering::Relaxed), calls);
}

#[test]
fn direct_object_fields_apply_nullable_and_required_root_boundaries() {
    for (omit_viewer, fail_name) in [
        (false, None),
        (true, None),
        (false, Some(1)),
        (false, Some(2)),
    ] {
        let api = Api::default();
        let state = State {
            omit_viewer,
            fail_name,
            ..State::default()
        };
        let loads = Loads::default();
        let mut storage = schema::operations::direct_objects::Storage::<Api>::default();
        let context = ResolverContext::borrowed(&state, &loads);
        let response = block_on(schema::operations::direct_objects::execute(
            &api,
            context,
            &mut storage,
        ));
        let body = json(&response);
        if fail_name == Some(2) {
            assert!(body["data"].is_null());
            assert_eq!(
                body["errors"][0]["path"],
                serde_json::json!(["required", "label"])
            );
        } else {
            assert_eq!(body["data"]["required"]["label"], "person 2");
            if omit_viewer || fail_name == Some(1) {
                assert!(body["data"]["viewer"].is_null());
            } else {
                assert_eq!(body["data"]["viewer"]["label"], "person 1");
            }
        }
        assert_eq!(response.errors().len(), usize::from(fail_name.is_some()));
    }
}

#[test]
fn descendants_progress_while_unrelated_scalar_and_object_fields_are_pending() {
    for cancel in [false, true] {
        let api = Api::default();
        let state = State::default();
        state.block_stats.store(true, Ordering::Relaxed);
        state.block_name.store(true, Ordering::Relaxed);
        state.block_required_viewer.store(true, Ordering::Relaxed);
        let loads = Loads::default();
        let execution_context = ResolverContext::borrowed(&state, &loads);
        let mut storage = schema::operations::independent::Storage::default();
        {
            let mut operation = pin!(schema::operations::independent::execute(
                &api,
                &execution_context,
                &mut storage,
            ));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(operation.as_mut().poll(&mut cx).is_pending());
            assert_eq!(
                *loads.permissions.source.calls.lock().unwrap(),
                [vec![1, 11, 12, 111]]
            );
            assert_eq!(state.stats_drops.load(Ordering::Relaxed), 0);
            if !cancel {
                state.block_stats.store(false, Ordering::Relaxed);
                state.block_name.store(false, Ordering::Relaxed);
                state.block_required_viewer.store(false, Ordering::Relaxed);
                let Poll::Ready(response) = operation.as_mut().poll(&mut cx) else {
                    panic!("ready independent fields did not complete");
                };
                assert_eq!(
                    json(&response)["data"]["viewer"]["friends"][0]["name"],
                    "person 11"
                );
                assert!(response.errors().is_empty());
            }
        }
        assert_eq!(state.stats_drops.load(Ordering::Relaxed), 1);
        storage.reset();
    }
}

#[test]
fn staggered_subtrees_batch_ready_keys_and_reuse_shared_keys() {
    for (delayed, second, expected) in [
        (false, [2, 3], vec![vec![1, 2, 3]]),
        (true, [2, 3], vec![vec![1, 2], vec![3]]),
        (true, [1, 2], vec![vec![1, 2]]),
    ] {
        let api = Api::default();
        let (release, delay) = oneshot::channel();
        let state = State {
            second_people: Some(second),
            delayed_people: Mutex::new(delayed.then_some(delay)),
            ..State::default()
        };
        let loads = Loads::default();
        let execution_context = ResolverContext::borrowed(&state, &loads);
        let mut storage = schema::operations::aliases::Storage::<Api>::default();
        let operation =
            schema::operations::aliases::execute(&api, &execution_context, &mut storage);
        let release_late_parent = async {
            if delayed {
                // join polls the operation first. Its fast subtree must have
                // completed a batch while the other parent is still blocked.
                assert_eq!(
                    *loads.permissions.source.calls.lock().unwrap(),
                    [vec![1, 2]]
                );
                assert_eq!(state.visits.lock().unwrap().len(), 2);
                release.send(()).unwrap();
            }
        };
        let (response, ()) = block_on(futures::future::join(operation, release_late_parent));
        assert!(response.errors().is_empty());
        assert_eq!(*loads.permissions.source.calls.lock().unwrap(), expected);
        let body = json(&response);
        assert_eq!(body["data"]["first"][0]["label"], "person 1");
        assert_eq!(
            body["data"]["second"][0]["label"],
            format!("person {}", second[0])
        );
        assert_eq!(
            body["data"]["second"][2]["label"],
            format!("person {}", second[1])
        );
        assert_eq!(state.people_calls.load(Ordering::Relaxed), 2);
    }
}

#[test]
fn deep_child_error_under_clean_roots_matches_static_and_dynamic() {
    let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = validator
        .prepare(
            include_str!("../object-operations.graphql"),
            Some("Independent"),
        )
        .unwrap();
    let variables = serde_json::json!({});
    for fail_name in [None, Some(111)] {
        let api = Api::default();
        let state = State {
            fail_name,
            ..State::default()
        };
        let loads = Loads::default();
        let context = ResolverContext::borrowed(&state, &loads);
        let mut reg_storage = schema::operations::independent::Storage::default();
        let reg = block_on(schema::operations::independent::execute(
            &api,
            context,
            &mut reg_storage,
        ));
        let reg_json = json(&reg);

        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let mut dyn_storage = schema::dynamic::Storage::default();
        let dyn_resp = block_on(schema::dynamic::execute(
            &api,
            context,
            &inputs,
            &mut dyn_storage,
        ));
        let dyn_json = json(&dyn_resp);

        assert_eq!(reg_json["data"], dyn_json["data"]);
        if fail_name.is_some() {
            assert_eq!(reg.errors().len(), 1);
            assert_eq!(dyn_resp.errors().len(), 1);
            assert_eq!(
                reg.errors()[0].path,
                [
                    gqlift::PathSegment::Field("viewer"),
                    gqlift::PathSegment::Field("friends"),
                    gqlift::PathSegment::Index(0),
                    gqlift::PathSegment::Field("friends"),
                    gqlift::PathSegment::Index(0),
                    gqlift::PathSegment::Field("name"),
                ]
            );
            assert_eq!(reg.errors()[0].path, dyn_resp.errors()[0].path);
            assert_eq!(reg_json["data"]["stats"], 42);
            assert_eq!(reg_json["data"]["requiredViewer"]["name"], "person 2");
            assert!(reg_json["data"]["viewer"]["friends"][0]["friends"][0].is_null());
        } else {
            assert!(reg.errors().is_empty());
            assert!(dyn_resp.errors().is_empty());
            assert_eq!(
                reg_json["data"]["viewer"]["friends"][0]["friends"][0]["name"],
                "person 111"
            );
        }
    }
}
