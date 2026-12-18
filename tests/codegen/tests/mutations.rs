//! Serial mutation roots share column storage, completion, and loader driving.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "The fixture models asynchronous application resolvers."
)]

use std::{
    borrow::Cow,
    mem::DropGuard,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::{channel::oneshot, executor::block_on, poll};
use gqlift::{ResolverContext, ResolverError, input::InputError};
use gqlift_loader::{self as loading, Loaded, Loader, Progress, Serve, Source, SourceRows};

#[path = "support/execution.rs"]
mod execution;

#[path = "support/mutation_fuzz.rs"]
mod mutation_fuzz;

#[path = "support/response.rs"]
mod response;
use response::encode;
mod schema {
    gqlift::include_schema!("mutations.rs");
}

#[derive(Clone)]
struct Person {
    id: String,
    name: String,
}
struct State {
    database: Mutex<Person>,
    writes: Mutex<Vec<String>>,
    calls: Mutex<Vec<&'static str>>,
    fail_root: bool,
    fail_name: bool,
    fail_label: bool,
    name_gate: Mutex<Option<oneshot::Receiver<()>>>,
    name_drops: AtomicUsize,
}
impl Default for State {
    fn default() -> Self {
        Self {
            database: Mutex::new(Person {
                id: "1".into(),
                name: "Original".into(),
            }),
            writes: Mutex::default(),
            calls: Mutex::default(),
            fail_root: false,
            fail_name: false,
            fail_label: false,
            name_gate: Mutex::default(),
            name_drops: AtomicUsize::new(0),
        }
    }
}
#[derive(Default)]
struct Records {
    batches: Mutex<Vec<Vec<String>>>,
}
impl Source for Records {
    type Error = gqlift::ResolverError;
    type Context = State;
    type Key = String;
    type Value = Person;
    async fn fetch(
        &self,
        state: &State,
        keys: &[String],
    ) -> SourceRows<String, Person, Self::Error> {
        self.batches.lock().unwrap().push(keys.to_vec());
        let person = state.database.lock().unwrap();
        Ok(keys
            .iter()
            .filter(|key| **key == person.id)
            .map(|key| (key.clone(), Ok(person.clone())))
            .collect())
    }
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
    async fn fetch(&self, _: &State, keys: &[String]) -> SourceRows<String, bool, Self::Error> {
        self.batches.lock().unwrap().push(keys.to_vec());
        Ok(keys.iter().map(|key| (key.clone(), Ok(true))).collect())
    }
}
struct Loads {
    records: Loader<Records>,
    permissions: Loader<Permissions>,
}
impl Default for Loads {
    fn default() -> Self {
        Self {
            records: Loader::new(Records::default()),
            permissions: Loader::new(Permissions::default()),
        }
    }
}
impl Serve<State> for Loads {
    async fn serve(&self, state: &State, progress: &Progress) {
        futures::join!(
            self.records.serve(state, progress),
            self.permissions.serve(state, progress)
        );
    }
}
struct Api;
impl schema::Schema for Api {
    type Request = State;
    type Loaders = Loads;
}

impl schema::Models for Api {
    type Person = Loaded<Person>;
}
async fn rename(
    id: &str,
    name: &str,
    state: &State,
    loads: &Loads,
) -> gqlift::Result<Loaded<Person>> {
    state.database.lock().unwrap().name = name.into();
    state.writes.lock().unwrap().push(name.into());
    if state.fail_root && name == "Ada" {
        return Err(ResolverError::builder()
            .message("Rename failed.")
            .code("rename_failed")
            .build());
    }
    let key = id.to_owned();
    loads.records.invalidate(&key);
    loads.records.load(key).await.map_err(ResolverError::from)
}
fn number(value: i32, state: &State) -> f64 {
    state.writes.lock().unwrap().push(format!("number:{value}"));
    if value == -1 {
        f64::NAN
    } else {
        f64::from(value)
    }
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_person<'a>(
        &'a self,
        cx: schema::objects::query::context::Person<'a, Self>,
    ) -> gqlift::Result<Option<Loaded<Person>>> {
        cx.loaders
            .records
            .load(cx.args.id.to_owned())
            .await
            .map(Some)
            .map_err(ResolverError::from)
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_rename_person<'a>(
        &'a self,
        cx: schema::objects::mutation::context::RenamePerson<'a, Self>,
    ) -> gqlift::Result<Option<Loaded<Person>>> {
        cx.request.calls.lock().unwrap().push("renamePerson");
        rename(cx.args.id, cx.args.name, cx.request, cx.loaders)
            .await
            .map(Some)
    }
    async fn resolve_rename_required<'a>(
        &'a self,
        cx: schema::objects::mutation::context::RenameRequired<'a, Self>,
    ) -> gqlift::Result<Loaded<Person>> {
        cx.request.calls.lock().unwrap().push("renameRequired");
        rename(cx.args.id, cx.args.name, cx.request, cx.loaders).await
    }
    async fn resolve_set_numbers<'a>(
        &'a self,
        cx: schema::objects::mutation::context::SetNumbers<'a, Self>,
    ) -> gqlift::Result<Option<Vec<i32>>> {
        cx.request.calls.lock().unwrap().push("setNumbers");
        let count = cx.args.count;
        cx.request
            .writes
            .lock()
            .unwrap()
            .push(format!("numbers:{count}"));
        Ok(Some((0..count).collect()))
    }
    async fn resolve_set_number<'a>(
        &'a self,
        cx: schema::objects::mutation::context::SetNumber<'a, Self>,
    ) -> gqlift::Result<f64> {
        cx.request.calls.lock().unwrap().push("setNumber");
        Ok(number(cx.args.value, cx.request))
    }
    async fn resolve_set_maybe_number<'a>(
        &'a self,
        cx: schema::objects::mutation::context::SetMaybeNumber<'a, Self>,
    ) -> gqlift::Result<Option<f64>> {
        cx.request.calls.lock().unwrap().push("setMaybeNumber");
        Ok(Some(number(cx.args.value, cx.request)))
    }
}
impl schema::objects::person::Resolvers for Api {
    schema::objects::person::fields!(id);
    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.calls.lock().unwrap().push("name");
        let _guard = DropGuard::new(&cx.request.name_drops, |count| {
            count.fetch_add(1, Ordering::Relaxed);
        });
        cx.loaders
            .permissions
            .load(format!("{}:name", cx.parent.name))
            .await?;
        if cx.parent.name == "Ada" {
            let gate = cx.request.name_gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.await.unwrap();
            }
            if cx.request.fail_name {
                return Err(ResolverError::builder()
                    .message("Name failed.")
                    .code("name_failed")
                    .build());
            }
        }
        Ok(Cow::Borrowed(&cx.parent.name))
    }
    async fn resolve_label<'a>(
        &'a self,
        cx: schema::objects::person::context::Label<'a, Self>,
    ) -> gqlift::Result<Option<Cow<'a, str>>> {
        cx.request.calls.lock().unwrap().push("label");
        cx.loaders
            .permissions
            .load(format!("{}:label", cx.parent.name))
            .await?;
        if cx.request.fail_label && cx.parent.name == "Ada" {
            return Err(ResolverError::builder()
                .message("Label failed.")
                .code("label_failed")
                .build());
        }
        Ok(Some(Cow::Borrowed(&cx.parent.name)))
    }
}
async fn run(
    interpreted: bool,
    name: &str,
    state: &State,
    loads: &Loads,
    variables: &serde_json::Value,
) -> Result<Vec<u8>, InputError> {
    execution::run::<schema::Definition, _>(
        &Api,
        ResolverContext::borrowed(state, loads),
        interpreted,
        include_str!("../mutation-operations.graphql"),
        name,
        variables,
    )
    .await
}

fn assert_send<T: Send>(_: &T) {}

#[test]
fn mutation_roots_refresh_shared_keys_and_retain_earlier_borrowed_values() {
    let mut outputs = Vec::new();
    for interpreted in [false, true] {
        let state = State::default();
        let loads = Loads::default();
        let before = block_on(loading::drive(
            loads.records.load("1".into()),
            &loads,
            &state,
        ))
        .unwrap();
        let bytes = block_on(run(
            interpreted,
            "Rename",
            &state,
            &loads,
            &serde_json::json!({}),
        ))
        .unwrap();
        assert_eq!(before.name, "Original");
        assert_eq!(*state.writes.lock().unwrap(), ["Ada", "Grace"]);
        assert_eq!(
            *loads.records.source.batches.lock().unwrap(),
            [vec!["1"], vec!["1"], vec!["1"]]
        );
        assert_eq!(
            *loads.permissions.source.batches.lock().unwrap(),
            [
                vec!["Ada:name", "Ada:label"],
                vec!["Grace:name", "Grace:label"]
            ]
        );
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["data"]["first"]["name"], "Ada");
        assert_eq!(body["data"]["second"]["name"], "Grace");
        let read = block_on(run(
            interpreted,
            "Read",
            &state,
            &loads,
            &serde_json::json!({}),
        ))
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&read).unwrap()["data"]["person"]["name"],
            "Grace"
        );
        outputs.push(bytes);
    }
    response::assert_equivalent(&outputs[0], &outputs[1]);
}

#[test]
fn a_delayed_child_holds_back_the_next_write_and_cancellation_drops_it() {
    for interpreted in [false, true] {
        for cancel in [false, true] {
            block_on(async {
                let (send, receive) = oneshot::channel();
                let state = State {
                    name_gate: Mutex::new(Some(receive)),
                    ..State::default()
                };
                let loads = Loads::default();
                let variables = serde_json::json!({});
                let mut future = Box::pin(run(interpreted, "Rename", &state, &loads, &variables));
                assert_send(&future);
                assert!(poll!(future.as_mut()).is_pending());
                assert_eq!(*state.writes.lock().unwrap(), ["Ada"]);
                assert_eq!(state.name_drops.load(Ordering::Relaxed), 0);
                if cancel {
                    drop(future);
                    assert_eq!(*state.writes.lock().unwrap(), ["Ada"]);
                    assert_eq!(state.name_drops.load(Ordering::Relaxed), 1);
                    assert!(send.send(()).is_err());
                    let bytes = run(interpreted, "Read", &state, &loads, &variables)
                        .await
                        .unwrap();
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["data"]["person"]
                            ["name"],
                        "Ada"
                    );
                } else {
                    send.send(()).unwrap();
                    future.await.unwrap();
                    assert_eq!(*state.writes.lock().unwrap(), ["Ada", "Grace"]);
                }
            });
        }
    }
}

#[test]
fn nullable_failures_continue_and_required_failures_stop_later_writes() {
    for (name, fail_root, fail_name, fail_label, stops, path) in [
        (
            "Rename",
            true,
            false,
            false,
            false,
            serde_json::json!(["first"]),
        ),
        (
            "Rename",
            false,
            true,
            false,
            false,
            serde_json::json!(["first", "name"]),
        ),
        (
            "Rename",
            false,
            false,
            true,
            false,
            serde_json::json!(["first", "label"]),
        ),
        (
            "Required",
            true,
            false,
            false,
            true,
            serde_json::json!(["first"]),
        ),
        (
            "Required",
            false,
            true,
            false,
            true,
            serde_json::json!(["first", "name"]),
        ),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let state = State {
                fail_root,
                fail_name,
                fail_label,
                ..State::default()
            };
            let loads = Loads::default();
            let bytes = block_on(run(
                interpreted,
                name,
                &state,
                &loads,
                &serde_json::json!({}),
            ))
            .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["errors"][0]["path"], path);
            assert_eq!(body["errors"].as_array().unwrap().len(), 1);
            if stops {
                assert!(body["data"].is_null());
                assert_eq!(*state.writes.lock().unwrap(), ["Ada"]);
            } else {
                assert_eq!(body["data"]["second"]["name"], "Grace");
                assert_eq!(*state.writes.lock().unwrap(), ["Ada", "Grace"]);
                assert_eq!(body["data"]["first"].is_null(), !fail_label);
            }
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}

#[test]
fn scalar_completion_and_argument_errors_happen_before_the_next_root() {
    for (name, variables, expected_writes, code) in [
        (
            "Scalars",
            serde_json::json!({}),
            vec!["number:-1", "number:2"],
            "nonfinite_float",
        ),
        (
            "ScalarRequired",
            serde_json::json!({}),
            vec!["number:-1"],
            "nonfinite_float",
        ),
        (
            "ArgumentFailure",
            serde_json::json!({"value":null}),
            vec![],
            "input_non_null",
        ),
    ] {
        let mut outputs = Vec::new();
        for interpreted in [false, true] {
            let state = State::default();
            let loads = Loads::default();
            let bytes = block_on(run(interpreted, name, &state, &loads, &variables)).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(*state.writes.lock().unwrap(), expected_writes);
            assert_eq!(body["errors"][0]["extensions"]["code"], code);
            assert_eq!(body["errors"][0]["path"], serde_json::json!(["first"]));
            if name == "Scalars" {
                assert_eq!(body["data"], serde_json::json!({"first":null,"second":2.0}));
            } else {
                assert!(body["data"].is_null());
            }
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}

#[test]
fn mutation_typename_and_invalid_variables_use_the_existing_request_contract() {
    for interpreted in [false, true] {
        let state = State::default();
        let loads = Loads::default();
        let bytes = block_on(run(
            interpreted,
            "RootName",
            &state,
            &loads,
            &serde_json::json!({}),
        ))
        .unwrap();
        assert_eq!(bytes, br#"{"data":{"__typename":"Mutation"}}"#);
        assert!(
            block_on(run(
                interpreted,
                "Rename",
                &state,
                &loads,
                &serde_json::json!({"id":null})
            ))
            .is_err()
        );
        assert!(state.writes.lock().unwrap().is_empty());
    }
}

struct SnapshotSource {
    value: AtomicUsize,
    calls: AtomicUsize,
    gate: Mutex<Option<oneshot::Receiver<()>>>,
}
impl Source for SnapshotSource {
    type Error = gqlift::ResolverError;
    type Context = ();
    type Key = u8;
    type Value = usize;
    async fn fetch(&self, (): &(), keys: &[u8]) -> SourceRows<u8, usize, Self::Error> {
        assert_eq!(keys, &[1], "generations of a queued key still coalesce");
        let value = self.value.load(Ordering::Relaxed);
        self.calls.fetch_add(1, Ordering::Relaxed);
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.await.unwrap();
        }
        Ok(vec![(1, Ok(value))])
    }
}

#[test]
fn invalidating_an_inflight_key_preserves_old_waiters_and_fetches_a_new_generation() {
    use futures::stream::{FuturesUnordered, StreamExt};
    block_on(async {
        let (finish, gate) = oneshot::channel();
        let (write, changed) = oneshot::channel();
        let loader = Loader::new(SnapshotSource {
            value: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            gate: Mutex::new(Some(gate)),
        });
        let old = async {
            let mut consumers = FuturesUnordered::new();
            consumers.push(loader.load(1));
            consumers.next().await.unwrap()
        };
        let new = async {
            changed.await.unwrap();
            loader.load(1).await
        };
        let mut task = Box::pin(loading::drive(
            async { futures::join!(old, new) },
            &loader,
            &(),
        ));
        assert!(poll!(task.as_mut()).is_pending());
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 1);
        loader.source.value.store(1, Ordering::Relaxed);
        assert!(loader.invalidate(&1));
        write.send(()).unwrap();
        assert!(poll!(task.as_mut()).is_pending());
        finish.send(()).unwrap();
        let (old, new) = task.await;
        assert_eq!(*old.unwrap(), 0);
        assert_eq!(*new.unwrap(), 1);
        assert_eq!(*loader.load(1).await.unwrap(), 1);
        assert_eq!(loader.source.calls.load(Ordering::Relaxed), 2);
    });
}

#[test]
fn cancelling_an_invalidated_batch_wakes_retired_foreign_consumers_and_allows_retry() {
    use futures::{
        FutureExt,
        stream::{FuturesUnordered, StreamExt},
    };
    block_on(async {
        let (finish, gate) = oneshot::channel();
        let loader = Loader::new(SnapshotSource {
            value: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            gate: Mutex::new(Some(gate)),
        });
        let mut consumers = FuturesUnordered::new();
        consumers.push(loader.load(1));
        let mut task = Box::pin(loading::drive(consumers.next(), &loader, &()));
        assert!(poll!(task.as_mut()).is_pending());
        assert!(loader.invalidate(&1));
        drop(task);
        let error = consumers
            .next()
            .now_or_never()
            .expect("retired consumer was woken")
            .unwrap()
            .err()
            .unwrap();
        std::assert_matches!(error, gqlift_loader::LoadError::Cancelled);
        assert!(finish.send(()).is_err());
        loader.source.value.store(1, Ordering::Relaxed);
        let retried = loading::drive(loader.load(1), &loader, &()).await.unwrap();
        assert_eq!(*retried, 1);
    });
}

#[test]
fn clean_and_dirty_serial_mutation_roots_match_static_and_dynamic() {
    let variables = serde_json::json!({"id": "1"});
    // Dirty nullable first root next to clean second root, on both static and dynamic paths.
    for (fail_name, fail_label) in [(false, true), (true, false)] {
        let mut bodies = Vec::new();
        for interpreted in [false, true] {
            let state = State {
                fail_name,
                fail_label,
                ..State::default()
            };
            let loads = Loads::default();
            let bytes = block_on(run(interpreted, "Rename", &state, &loads, &variables)).unwrap();
            bodies.push(serde_json::from_slice::<serde_json::Value>(&bytes).unwrap());
        }
        assert_eq!(bodies[0]["data"], bodies[1]["data"]);
        assert_eq!(bodies[0]["errors"].as_array().unwrap().len(), 1);
        assert_eq!(bodies[1]["errors"].as_array().unwrap().len(), 1);
        assert_eq!(bodies[0]["data"]["second"]["name"], "Grace");
        assert_eq!(bodies[0]["data"]["second"]["label"], "Grace");
        if fail_name {
            assert!(bodies[0]["data"]["first"].is_null());
        } else {
            assert_eq!(bodies[0]["data"]["first"]["name"], "Ada");
            assert!(bodies[0]["data"]["first"]["label"].is_null());
        }
    }

    // Clean first root followed by dirty second root. The registered Rename
    // fixture puts "Ada" first and this API only injects failures on "Ada", so
    // the reversed order is exercised dynamically.
    let validator = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = validator
        .prepare(
            r#"mutation CleanThenDirty {
                first: renamePerson(id: "1", name: "Grace") { id name label }
                second: renamePerson(id: "1", name: "Ada") { id name label }
            }"#,
            Some("CleanThenDirty"),
        )
        .unwrap();
    let state = State {
        fail_label: true,
        ..State::default()
    };
    let loads = Loads::default();
    let context = ResolverContext::borrowed(&state, &loads);
    let empty = serde_json::json!({});
    let inputs = schema::dynamic::decode(&plan, &empty).unwrap();
    let mut storage = schema::dynamic::Storage::default();
    let bytes = encode(&block_on(schema::dynamic::execute(
        &Api,
        context,
        &inputs,
        &mut storage,
    )));
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["data"]["first"]["name"], "Grace");
    assert_eq!(body["data"]["first"]["label"], "Grace");
    assert_eq!(body["data"]["second"]["name"], "Ada");
    assert!(body["data"]["second"]["label"].is_null());
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
}
