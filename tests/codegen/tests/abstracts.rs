//! Abstract outputs, shared fragment collection, tagged rows, and typed columns.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Example and test resolvers retain the lazy async shape of application backends."
)]

use std::{borrow::Cow, sync::Mutex};

use futures::executor::block_on;
use gqlift::{ResolverContext, ResolverError};
use gqlift_loader::{Loader, Source, SourceRows};
#[path = "support/response.rs"]
mod response;
use response::encode;
mod schema {
    gqlift::include_schema!("abstracts.rs");
}
#[derive(Default)]
struct State {
    fail: Option<u32>,
    visits: Mutex<Vec<(&'static str, u32, usize)>>,
    friends: Mutex<Vec<u32>>,
}
#[derive(Default)]
struct Permissions {
    batches: Mutex<Vec<Vec<u32>>>,
}
impl Source for Permissions {
    type Error = gqlift::ResolverError;
    type Context = State;
    type Key = u32;
    type Value = bool;
    async fn fetch(&self, _: &State, keys: &[u32]) -> SourceRows<u32, bool, Self::Error> {
        self.batches.lock().unwrap().push(keys.to_vec());
        Ok(keys.iter().rev().map(|&key| (key, Ok(true))).collect())
    }
}
#[derive(Debug)]
struct Person {
    id: u32,
    text: String,
}
#[derive(Debug)]
struct Organization {
    id: u32,
    text: String,
    title: String,
}
struct Api;
fn person(id: u32) -> Person {
    Person {
        id,
        text: format!("p{id}"),
    }
}
fn org(id: u32) -> Organization {
    Organization {
        id,
        text: format!("o{id}"),
        title: format!("org{id}"),
    }
}
impl schema::Schema for Api {
    type Request = State;
    type Loaders = Loader<Permissions>;
    type ModelPerson = Person;
    type ModelOrganization = Organization;
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_search(
        &self,
        _cx: schema::objects::query::context::Search<'_, Self>,
    ) -> gqlift::Result<Vec<Option<schema::unions::Hit<Self>>>> {
        use schema::unions::Hit;
        Ok(vec![
            Some(Hit::Person(person(1))),
            None,
            Some(Hit::Organization(org(2))),
            Some(Hit::Person(person(3))),
            Some(Hit::Organization(org(4))),
            Some(Hit::Person(person(5))),
        ])
    }

    async fn resolve_nodes(
        &self,
        _cx: schema::objects::query::context::Nodes<'_, Self>,
    ) -> gqlift::Result<Vec<Option<schema::interfaces::Node<Self>>>> {
        use schema::interfaces::Node;
        Ok(vec![
            Some(Node::Person(person(1))),
            None,
            Some(Node::Organization(org(2))),
            Some(Node::Person(person(3))),
            Some(Node::Organization(org(4))),
            Some(Node::Person(person(5))),
        ])
    }
}

impl schema::objects::person::Resolvers for Api {
    async fn resolve_id<'a>(
        &'a self,
        cx: schema::objects::person::context::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.text))
    }

    async fn resolve_friends(
        &self,
        cx: schema::objects::person::context::Friends<'_, Self>,
    ) -> gqlift::Result<Vec<Option<schema::interfaces::Node<Self>>>> {
        use schema::interfaces::Node;
        cx.request.friends.lock().unwrap().push(cx.parent.id);
        let base = cx.parent.id * 10;
        Ok(vec![
            Some(Node::Person(person(base + 1))),
            None,
            Some(Node::Organization(org(base + 2))),
            Some(Node::Person(person(base + 3))),
        ])
    }

    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::person::context::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.visits.lock().unwrap().push((
            "Person",
            cx.parent.id,
            std::ptr::from_ref::<Person>(cx.parent) as usize,
        ));
        cx.loaders.load(cx.parent.id).await?;
        if cx.request.fail == Some(cx.parent.id) {
            return Err(ResolverError::from_code("name_unavailable"));
        }
        Ok(match cx.args.prefix {
            Some("") => Cow::Borrowed(&cx.parent.text),
            Some(prefix) => Cow::Owned(format!("{prefix}{}", cx.parent.text)),
            None => Cow::Borrowed("null"),
        })
    }
}

impl schema::objects::organization::Resolvers for Api {
    async fn resolve_name<'a>(
        &'a self,
        cx: schema::objects::organization::context::Name<'a, Self>,
    ) -> gqlift::Result<i32> {
        cx.request.visits.lock().unwrap().push((
            "Organization",
            cx.parent.id,
            std::ptr::from_ref(cx.parent) as usize,
        ));
        cx.loaders.load(cx.parent.id).await?;
        Ok(i32::try_from(cx.parent.id).unwrap() * cx.args.scale)
    }

    async fn resolve_id<'a>(
        &'a self,
        cx: schema::objects::organization::context::Id<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.text))
    }

    async fn resolve_title<'a>(
        &'a self,
        cx: schema::objects::organization::context::Title<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        cx.request.visits.lock().unwrap().push((
            "Organization",
            cx.parent.id,
            std::ptr::from_ref::<Organization>(cx.parent) as usize,
        ));
        cx.loaders.load(cx.parent.id).await?;
        Ok(match cx.args.prefix {
            Some("") => Cow::Borrowed(&cx.parent.title),
            Some(prefix) => Cow::Owned(format!("{prefix}{}", cx.parent.title)),
            None => Cow::Borrowed("null"),
        })
    }
}
fn columns(state: &State) {
    let visits = state.visits.lock().unwrap();
    for (name, size, count) in [
        ("Person", std::mem::size_of::<Person>(), 3),
        ("Organization", std::mem::size_of::<Organization>(), 2),
    ] {
        let rows = visits
            .iter()
            .filter(|(ty, _, _)| *ty == name)
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), count, "overlapping fragments must resolve once");
        for pair in rows.windows(2) {
            assert_eq!(pair[1].2 - pair[0].2, size);
        }
    }
}
fn assert_send<T: Send>(_: &T) {}

#[test]
fn abstract_enums_select_associated_models_and_allow_request_borrows() {
    struct BorrowedApi<'env> {
        _lifetime: std::marker::PhantomData<&'env ()>,
    }
    impl<'env> schema::Schema for BorrowedApi<'env> {
        type Request = ();
        type Loaders = ();
        type ModelPerson = &'env Person;
        type ModelOrganization = &'env Organization;
    }
    fn hit<A: schema::Schema + ?Sized>(model: A::ModelPerson) -> schema::unions::Hit<A> {
        schema::unions::Hit::Person(model)
    }
    let person = person(1);
    let organization = org(2);
    let hit = hit::<BorrowedApi<'_>>(&person);
    let node: schema::interfaces::Node<BorrowedApi<'_>> =
        schema::interfaces::Node::Organization(&organization);
    assert_send(&hit);
    assert_send(&node);
    assert_eq!(
        format!("{hit:?}"),
        r#"Person(Person { id: 1, text: "p1" })"#
    );
    assert_eq!(
        format!("{node:?}"),
        r#"Organization(Organization { id: 2, text: "o2", title: "org2" })"#
    );
    for (hit, node) in [(hit.clone(), node.clone()), (hit, node)] {
        let (
            schema::unions::Hit::Person(selected_person),
            schema::interfaces::Node::Organization(selected_org),
        ) = (hit, node)
        else {
            panic!("expected Person and Organization");
        };
        assert!(std::ptr::eq(selected_person, &raw const person));
        assert!(std::ptr::eq(selected_org, &raw const organization));
    }
}

#[test]
fn mixed_union_and_interface_share_concrete_columns_tags_and_merged_fields() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let doc = include_str!("../abstract-operations.graphql");
    for operation in ["Mixed", "Interface"] {
        for fail in [None, Some(3)] {
            let plan = interpreter.prepare(doc, Some(operation)).unwrap();
            let variables = serde_json::json!({});
            let mut outputs = Vec::new();
            for dynamic in [false, true] {
                let state = State {
                    fail,
                    ..State::default()
                };
                let loads = Loader::new(Permissions::default());
                let context = ResolverContext::borrowed(&state, &loads);
                let bytes = if dynamic {
                    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
                    let mut storage = schema::dynamic::Storage::<Api>::default();
                    let future = schema::dynamic::execute(&Api, context, &inputs, &mut storage);
                    assert_send(&future);
                    let response = block_on(future);
                    encode(&response)
                } else if operation == "Mixed" {
                    let inputs = schema::operations::mixed::decode(&variables).unwrap();
                    let mut storage = schema::operations::mixed::Storage::<Api>::default();
                    let response = block_on(schema::operations::mixed::execute(
                        &Api,
                        context,
                        &inputs,
                        &mut storage,
                    ));
                    encode(&response)
                } else {
                    let inputs = schema::operations::interface::decode(&variables).unwrap();
                    let mut storage = schema::operations::interface::Storage::<Api>::default();
                    let response = block_on(schema::operations::interface::execute(
                        &Api,
                        context,
                        &inputs,
                        &mut storage,
                    ));
                    encode(&response)
                };
                columns(&state);
                assert_eq!(*loads.source.batches.lock().unwrap(), [vec![2, 4, 1, 3, 5]]);
                let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(body["data"]["matches"][0]["__typename"], "Person");
                assert!(body["data"]["matches"][1].is_null());
                assert_eq!(body["data"]["matches"][2]["__typename"], "Organization");
                assert_eq!(body["data"]["matches"][4]["label"], "org4");
                assert_eq!(body["data"]["matches"][5]["label"], "p5");
                if fail.is_some() {
                    assert!(body["data"]["matches"][3].is_null());
                    assert_eq!(
                        body["errors"][0]["path"],
                        serde_json::json!(["matches", 3, "label"])
                    );
                }
                let text = std::str::from_utf8(&bytes).unwrap();
                assert!(
                    text.contains("{\"__typename\":\"Person\",\"id\":\"p1\",\"label\":\"p1\"}")
                );
                outputs.push(bytes);
            }
            response::assert_equivalent(&outputs[0], &outputs[1]);
        }
    }
}

#[test]
fn nested_abstract_destinations_merge_object_children_and_interface_fragments() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            include_str!("../abstract-operations.graphql"),
            Some("Nested"),
        )
        .unwrap();
    let variables = serde_json::json!({ "prefix": "label:" });
    for fail in [None, Some(31), Some(313)] {
        let mut outputs = Vec::new();
        let mut batches = Vec::new();
        for dynamic in [false, true] {
            let state = State {
                fail,
                ..State::default()
            };
            let loads = Loader::new(Permissions::default());
            let context = ResolverContext::borrowed(&state, &loads);
            let bytes = if dynamic {
                let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
                let mut storage = schema::dynamic::Storage::<Api>::default();
                let response = block_on(schema::dynamic::execute(
                    &Api,
                    context,
                    &inputs,
                    &mut storage,
                ));
                encode(&response)
            } else {
                let inputs = schema::operations::nested::decode(&variables).unwrap();
                let mut storage = schema::operations::nested::Storage::<Api>::default();
                let response = block_on(schema::operations::nested::execute(
                    &Api,
                    context,
                    &inputs,
                    &mut storage,
                ));
                encode(&response)
            };

            // Each merged friends selection resolves once per applicable parent.
            let mut friends = state.friends.lock().unwrap().clone();
            friends.sort_unstable();
            assert_eq!(friends, [1, 3, 5, 11, 13, 31, 33, 51, 53]);
            let visits = state.visits.lock().unwrap();
            let mut expected_keys = Vec::new();
            for (low, high, people, organizations) in [(10, 100, 6, 3), (100, 1000, 12, 6)] {
                for (name, size, count) in [
                    ("Person", std::mem::size_of::<Person>(), people),
                    (
                        "Organization",
                        std::mem::size_of::<Organization>(),
                        organizations,
                    ),
                ] {
                    let rows = visits
                        .iter()
                        .filter(|(ty, id, _)| *ty == name && (low..high).contains(id))
                        .collect::<Vec<_>>();
                    assert_eq!(rows.len(), count);
                    for pair in rows.windows(2) {
                        assert_eq!(pair[1].2 - pair[0].2, size, "{name} column at {low}");
                    }
                    expected_keys.extend(rows.iter().map(|row| row.1));
                }
            }
            assert_eq!(visits.len(), 27);
            let recorded = loads.source.batches.lock().unwrap().clone();
            assert_eq!(
                recorded.len(),
                1,
                "ready work across nested levels coalesces"
            );
            let mut keys = recorded[0].clone();
            keys.sort_unstable();
            expected_keys.sort_unstable();
            assert_eq!(keys, expected_keys);
            batches.push(recorded);

            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains(
                "{\"__typename\":\"Person\",\"id\":\"p11\",\"label\":\"label:p11\",\"next\":"
            ));
            assert!(text.contains(
                "{\"__typename\":\"Organization\",\"id\":\"o12\",\"label\":\"label:org12\"}"
            ));
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
        assert_eq!(batches[0], batches[1]);
        let body: serde_json::Value = serde_json::from_slice(&outputs[0]).unwrap();
        let snapshot = match fail {
            None => "nested_success",
            Some(31) => "nested_parent_failure",
            Some(313) => "nested_leaf_failure",
            _ => unreachable!(),
        };
        // Let serde_json format arbitrary-precision numbers before Insta sees them.
        insta::assert_snapshot!(snapshot, format!("{body:#}"), "body");
    }
}

#[test]
fn object_traits_dispatch_the_same_field_name_with_different_arguments_and_outputs() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            include_str!("../abstract-operations.graphql"),
            Some("Names"),
        )
        .unwrap();
    let variables = serde_json::json!({});
    for fail in [None, Some(3)] {
        let mut outputs = Vec::new();
        for dynamic in [false, true] {
            let state = State {
                fail,
                ..State::default()
            };
            let loads = Loader::new(Permissions::default());
            let context = ResolverContext::borrowed(&state, &loads);
            let bytes = if dynamic {
                let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
                let mut storage = schema::dynamic::Storage::<Api>::default();
                let future = schema::dynamic::execute(&Api, context, &inputs, &mut storage);
                assert_send(&future);
                encode(&block_on(future))
            } else {
                let inputs = schema::operations::names::decode(&variables).unwrap();
                let mut storage = schema::operations::names::Storage::<Api>::default();
                let future =
                    schema::operations::names::execute(&Api, context, &inputs, &mut storage);
                assert_send(&future);
                encode(&block_on(future))
            };
            columns(&state);
            assert_eq!(*loads.source.batches.lock().unwrap(), [vec![2, 4, 1, 3, 5]]);
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                body["data"]["matches"],
                serde_json::json!([
                    {"__typename":"Person","text":"prefix:p1"}, null,
                    {"__typename":"Organization","count":6},
                    if fail.is_some() { serde_json::Value::Null } else { serde_json::json!({"__typename":"Person","text":"prefix:p3"}) },
                    {"__typename":"Organization","count":12},
                    {"__typename":"Person","text":"prefix:p5"},
                ])
            );
            if fail.is_some() {
                assert_eq!(
                    body["errors"][0]["path"],
                    serde_json::json!(["matches", 3, "text"])
                );
            }
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains("{\"__typename\":\"Person\",\"text\":\"prefix:p1\"}"));
            assert!(text.contains("{\"__typename\":\"Organization\",\"count\":6}"));
            outputs.push(bytes);
        }
        response::assert_equivalent(&outputs[0], &outputs[1]);
    }
}
