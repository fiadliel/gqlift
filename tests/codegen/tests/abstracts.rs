//! Abstract outputs, shared fragment collection, tagged rows, and typed columns.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Example and test resolvers retain the lazy async shape of application backends."
)]

use std::{borrow::Cow, fmt::Write as _, sync::Mutex};

use futures::executor::block_on;
use gqlift::{ResolverContext, ResolverError, lookahead::Source as _};
use gqlift_loader::{Loader, Source, SourceRows};
#[path = "support/response.rs"]
mod response;
use response::encode;
mod schema {
    gqlift::include_schema!("abstracts.rs");
}
#[derive(Default)]
struct State {
    person_only: bool,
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
}

impl schema::Models for Api {
    type Person = Person;
    type Organization = Organization;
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
        cx: schema::objects::query::context::Nodes<'_, Self>,
    ) -> gqlift::Result<Vec<Option<schema::interfaces::Node<Self>>>> {
        use schema::interfaces::Node;
        if cx.request.person_only {
            return Ok(vec![Some(Node::Person(person(1)))]);
        }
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
    async fn resolve_next(
        &self,
        cx: schema::objects::person::context::Next<'_, Self>,
    ) -> gqlift::Result<schema::interfaces::Node<Self>> {
        Ok(schema::interfaces::Node::Organization(org(
            cx.parent.id + 10
        )))
    }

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
    async fn resolve_next(
        &self,
        cx: schema::objects::organization::context::Next<'_, Self>,
    ) -> gqlift::Result<schema::interfaces::Node<Self>> {
        Ok(schema::interfaces::Node::Person(person(cx.parent.id + 10)))
    }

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
    impl schema::Schema for BorrowedApi<'_> {
        type Request = ();
        type Loaders = ();
    }

    impl<'env> schema::Models for BorrowedApi<'env> {
        type Person = &'env Person;
        type Organization = &'env Organization;
    }
    fn hit<A: schema::Schema + ?Sized>(model: A::Person) -> schema::unions::Hit<A> {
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

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

fn chain(depth: usize) -> String {
    let mut fields = "...Identity".to_owned();
    for _ in 1..depth {
        fields = format!("...Identity next {{ {fields} }}");
    }
    format!("query {{ nodes {{ {fields} }} }} fragment Identity on Node {{ id __typename }}")
}

#[test]
#[ignore = "allocation and timing probe, run alone with --ignored --nocapture --test-threads=1"]
fn abstract_planning_cost() {
    use std::time::Instant;
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let variables = serde_json::json!({});
    for depth in [1, 3, 5, 7, 9] {
        let doc = chain(depth);
        let region = stats_alloc::Region::new(ALLOCATOR);
        let plan = interpreter.prepare(&doc, None).unwrap();
        let allocation_delta = region.change();
        let start = Instant::now();
        for _ in 0..20 {
            std::hint::black_box(interpreter.prepare(&doc, None).unwrap());
        }
        let prepare = start.elapsed() / 20;
        let mut storage = schema::dynamic::Storage::<Api>::default();
        let state = State::default();
        let loads = Loader::new(Permissions::default());
        let start = Instant::now();
        for _ in 0..20 {
            let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
            let response = block_on(schema::dynamic::execute(
                &Api,
                ResolverContext::borrowed(&state, &loads),
                &inputs,
                &mut storage,
            ));
            std::hint::black_box(encode(&response));
        }
        let execute = start.elapsed() / 20;
        eprintln!(
            "{depth} levels, {} fields, {} potential steps, {} allocations, {} retained bytes, {prepare:?} prepare, {execute:?} decode+execute+encode",
            plan.execution_selections().len(),
            plan.select(&[]).execution_fields().len(),
            allocation_delta.allocations,
            allocation_delta.bytes_allocated - allocation_delta.bytes_deallocated
        );
    }
}

#[test]
fn shared_children_bound_the_plan_but_charge_every_execution_path() {
    use gqlift::interpreter::{Error, Interpreter, Limits};
    let interpreter = |limit| {
        Interpreter::builder(&schema::dynamic::METADATA)
            .limits(Limits::builder().max_plan_selections(limit).build())
            .build()
            .unwrap()
    };
    for depth in 1..=9 {
        let doc = chain(depth);
        let visits = 5 * ((1 << depth) - 1);
        let plan = interpreter(visits).prepare(&doc, None).unwrap();
        assert_eq!(plan.execution_selections().len(), 6 * depth - 1);
        assert_eq!(plan.selection_locations().len(), 6 * depth - 1);
        for (selection, locations) in plan.selection_locations() {
            assert_eq!(selection.occurrences.len(), locations.len());
        }
        // Use the public adapter validator as an independent oracle even
        // when release-mode interpreter construction skips its forest walk.
        let checked = gqlift::dynamic::Plan::builder(plan.schema(), plan.kind())
            .selections(plan.selections().to_vec())
            .roots(plan.roots().to_vec())
            .introspection(plan.uses_introspection())
            .build()
            .unwrap();
        assert_eq!(checked.selections().len(), visits);
        assert!(
            plan.select(&[])
                .execution_fields()
                .eq(checked.select(&[]).execution_fields())
        );
        if depth > 1 {
            let selected = plan.select_for_dispatch(&[]);
            assert_eq!(selected.execution_fields().len(), 7);
            assert_eq!(selected.branch_count(), 2);
        }
        assert!(matches!(
            interpreter(visits - 1).prepare(&doc, None),
            Err(Error::LimitExceeded {
                resource: "plan_selections",
                ..
            })
        ));
    }
}

#[test]
fn shared_variants_keep_separate_models_and_conditional_order() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            include_str!("../abstract-operations.graphql"),
            Some("Chain"),
        )
        .unwrap();
    let variants = &plan.execution_selections()[0].children;
    assert_eq!(variants.len(), 2);
    assert_eq!(
        plan.execution_selections()[variants[0]].children,
        plan.execution_selections()[variants[1]].children
    );
    let mut storage = schema::dynamic::Storage::<Api>::default();
    for (first, fail) in [(true, None), (false, None), (true, Some(21))] {
        let variables = serde_json::json!({"first": first});
        let state = State {
            fail,
            ..State::default()
        };
        let loads = Loader::new(Permissions::default());
        let args = plan.decode_variables(&variables).unwrap();
        let bound = plan.select_for_dispatch(&args);
        assert_eq!(bound.children(variants[0]), bound.children(variants[1]));
        assert_eq!(
            bound.info(bound.children(variants[1])[0]).key,
            if first { "id" } else { "__typename" }
        );
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let response = block_on(schema::dynamic::execute(
            &Api,
            ResolverContext::borrowed(&state, &loads),
            &inputs,
            &mut storage,
        ));
        let registered_state = State {
            fail,
            ..State::default()
        };
        let registered_loads = Loader::new(Permissions::default());
        let registered = schema::operations::chain::decode(&variables).unwrap();
        let mut registered_storage = schema::operations::chain::Storage::<Api>::default();
        let expected = block_on(schema::operations::chain::execute(
            &Api,
            ResolverContext::borrowed(&registered_state, &registered_loads),
            &registered,
            &mut registered_storage,
        ));
        response::assert_equivalent(&encode(&expected), &encode(&response));
        let json = response::json(&response);
        let rows = &json["data"]["nodes"];
        assert_eq!(rows[2]["next"]["next"]["id"], "o22");
        if fail.is_some() {
            assert!(rows[0].is_null());
            assert_eq!(
                json["errors"][0]["path"],
                serde_json::json!(["nodes", 0, "next", "next", "name"])
            );
            let line = include_str!("../abstract-operations.graphql")
                .lines()
                .position(|line| line.contains("next { id ... on Person { name }"))
                .unwrap()
                + 1;
            assert_eq!(json["errors"][0]["locations"][0]["line"], line);
        } else {
            assert_eq!(rows[0]["next"]["next"]["id"], "p21");
            let bytes = encode(&response);
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(text.contains(if first {
                r#""id":"o11","__typename":"Organization""#
            } else {
                r#""__typename":"Organization","id":"o11""#
            }));
        }
    }
}

#[test]
fn concrete_fragment_contributions_keep_distinct_children() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            "{
        nodes { next { id } ... on Person { next { __typename } } }
    }",
            None,
        )
        .unwrap();
    let bound = plan.select_for_dispatch(&[]);
    for &variant in bound.children(0) {
        let has_type = bound
            .children(variant)
            .iter()
            .any(|&child| bound.info(child).key == "__typename");
        assert_eq!(has_type, bound.info(variant).owner == "Person");
    }
}

#[test]
fn shared_fragment_syntax_respects_inherited_conditions() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            "query Q($people: Boolean!) {
            nodes {
                ... on Person { ...Link @include(if: $people) }
                ... on Organization { ...Link @skip(if: $people) }
            }
        }
        fragment Link on Node { next { id } }",
            None,
        )
        .unwrap();
    for people in [true, false] {
        let variables = serde_json::json!({"people": people});
        let args = plan.decode_variables(&variables).unwrap();
        let bound = plan.select_for_dispatch(&args);
        let [variant] = bound.children(0) else {
            panic!("expected one active variant")
        };
        assert_eq!(bound.info(*variant).owner == "Person", people);
        assert_eq!(bound.children(*variant).len(), 2);
    }
}

#[test]
fn flat_adapters_have_independent_slots_for_shared_children() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            r#"query Q($links: Boolean!) {
            nodes { id next @include(if: $links) { next { ... on Person { name(prefix: "hi") } } } }
        }"#,
            None,
        )
        .unwrap();
    let flat = plan.selections();
    assert!(flat.len() > plan.execution_selections().len());
    for links in [true, false, true] {
        let variables = serde_json::json!({"links": links});
        let args = plan.decode_variables(&variables).unwrap();
        let selected = plan.select(&args);
        let mut names = 0;
        for (slot, index) in selected.execution_fields().enumerate() {
            assert_eq!(selected.execution_slot(index), Some(slot));
            assert!(selected.execution_slots(index).eq([slot]));
            assert_eq!(selected.info(index).key, flat[index].key.as_ref());
            let mut children = flat[index].children.clone();
            children.retain(|&child| selected.execution_slot(child).is_some());
            children.sort_by_key(|&child| selected.execution_slot(child));
            assert_eq!(selected.children(index), children);
            if selected.info(index).key == "name" {
                names += 1;
                assert_eq!(plan.arguments(index, &args).unwrap().len(), 1);
                assert!(!flat[index].locations.is_empty());
            }
        }
        assert_eq!(names, if links { 4 } else { 0 });
        assert_eq!(
            selected.execution_fields().len(),
            if links { flat.len() } else { 3 }
        );
    }
}

#[test]
fn incremental_storage_stops_at_shared_siblings() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            "query MixedStorage($links: Boolean!) {
        nodes {
            ... on Person { friends { id ... on Person { friends { id } } } }
            next @include(if: $links) { next { id } }
        }
        search { ... on Node { id } }
    }",
            None,
        )
        .unwrap();
    let mut storage = schema::dynamic::Storage::<Api>::default();
    let state = State::default();
    let loads = Loader::new(Permissions::default());
    for links in [true, false, true] {
        let variables = serde_json::json!({"links": links});
        let args = plan.decode_variables(&variables).unwrap();
        let selected = plan.select_for_dispatch(&args);
        assert_eq!(selected.branch_count(), if links { 2 } else { 0 });
        let mut flat = Vec::new();
        for index in selected.execution_fields() {
            let field = &plan.execution_selections()[index];
            assert_eq!(selected.branching(index), field.key.as_ref() == "next");
            if !selected.branching(index) {
                flat.push(field.key.as_ref());
            }
        }
        assert_eq!(flat.iter().filter(|&&key| key == "friends").count(), 2);
        assert_eq!(flat.iter().filter(|&&key| key == "id").count(), 6);
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let response = block_on(schema::dynamic::execute(
            &Api,
            ResolverContext::borrowed(&state, &loads),
            &inputs,
            &mut storage,
        ));
        let json = response::json(&response);
        let data = &json["data"];
        assert_eq!(data["search"][2]["id"], "o2");
        assert_eq!(data["nodes"][0]["friends"][0]["friends"][0]["id"], "p111");
        assert_eq!(data["nodes"][0].get("next").is_some(), links);
        if links {
            assert_eq!(data["nodes"][2]["next"]["next"]["id"], "o22");
        }
    }
}

#[test]
#[ignore = "cached execution allocation probe, run alone with --ignored --nocapture --test-threads=1"]
fn cached_flat_batches() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let variables = serde_json::json!({});
    let mut baseline = None;
    for (case, query) in [
        ("base", "{ nodes { id } }"),
        (
            "sparse",
            "{ nodes { id ... on Organization { next { id ... on Organization { next { id } } } } } }",
        ),
        ("wide", "{ nodes { a:id b:id c:id d:id e:id f:id } }"),
    ] {
        let plan = interpreter.prepare(query, None).unwrap();
        assert_eq!(plan.select_for_dispatch(&[]).branch_count(), 0);
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        for person_only in [true, false] {
            let state = State {
                person_only,
                ..State::default()
            };
            let loads = Loader::new(Permissions::default());
            let mut storage = schema::dynamic::Storage::<Api>::default();
            let mut run = || {
                let response = block_on(schema::dynamic::execute(
                    &Api,
                    ResolverContext::borrowed(&state, &loads),
                    &inputs,
                    &mut storage,
                ));
                std::hint::black_box(encode(&response))
            };
            let bytes = run();
            if person_only && case != "wide" {
                assert_eq!(bytes, br#"{"data":{"nodes":[{"id":"p1"}]}}"#);
            }
            let region = stats_alloc::Region::new(ALLOCATOR);
            let start = std::time::Instant::now();
            for _ in 0..1000 {
                run();
            }
            let elapsed = start.elapsed() / 1000;
            let allocation_delta = region.change();
            if person_only {
                match case {
                    "base" => baseline = Some(allocation_delta.allocations),
                    "sparse" => assert_eq!(baseline, Some(allocation_delta.allocations)),
                    _ => {}
                }
            }
            eprintln!(
                "{case} person_only={person_only}: {elapsed:?}, {} allocations, {} reallocations, {} bytes",
                allocation_delta.allocations / 1000,
                allocation_delta.reallocations / 1000,
                allocation_delta.bytes_allocated / 1000
            );
        }
    }
}

#[test]
fn wide_abstract_rows_keep_field_order_and_error_paths() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let mut aliases = String::new();
    for i in 0..24 {
        write!(aliases, "f{i}: id ").unwrap();
    }
    let query = format!("{{ nodes {{ {aliases} ... on Person {{ label: name }} }} }}");
    let plan = interpreter.prepare(&query, None).unwrap();
    let variables = serde_json::json!({});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::<Api>::default();
    let state = State {
        fail: Some(3),
        ..State::default()
    };
    let loads = Loader::new(Permissions::default());
    let response = block_on(schema::dynamic::execute(
        &Api,
        ResolverContext::borrowed(&state, &loads),
        &inputs,
        &mut storage,
    ));
    let bytes = encode(&response);
    let text = std::str::from_utf8(&bytes).unwrap();
    for id in ["p1", "o2"] {
        let expected = (0..24)
            .map(|i| format!(r#""f{i}":"{id}""#))
            .collect::<Vec<_>>()
            .join(",");
        assert!(text.contains(&expected));
    }
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(json["data"]["nodes"][3].is_null());
    assert_eq!(
        json["errors"][0]["path"],
        serde_json::json!(["nodes", 3, "label"])
    );
    assert!(json["data"]["nodes"][2].get("label").is_none());
}

#[test]
fn flat_pruning_keeps_sibling_destinations_aligned_across_batches() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare(
            "{
        nodes {
            ... on Organization { org: next { id } }
            ... on Person { person: next { id ... on Organization { link: next { id } } } }
        }
    }",
            None,
        )
        .unwrap();
    assert_eq!(plan.select_for_dispatch(&[]).branch_count(), 0);
    let variables = serde_json::json!({});
    let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut storage = schema::dynamic::Storage::<Api>::default();
    for person_only in [false, true, false] {
        let state = State {
            person_only,
            ..State::default()
        };
        let loads = Loader::new(Permissions::default());
        let response = block_on(schema::dynamic::execute(
            &Api,
            ResolverContext::borrowed(&state, &loads),
            &inputs,
            &mut storage,
        ));
        let json = response::json(&response);
        let rows = &json["data"]["nodes"];
        assert_eq!(
            rows[0],
            serde_json::json!({"person":{"id":"o11","link":{"id":"p21"}}})
        );
        if person_only {
            assert_eq!(rows.as_array().unwrap().len(), 1);
        } else {
            assert_eq!(rows[2], serde_json::json!({"org":{"id":"p12"}}));
        }
    }
}

#[test]
#[ignore = "planning probe, run alone with --ignored --nocapture --test-threads=1"]
fn field_location_cost() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let mut roots = String::new();
    for i in 0..32 {
        write!(roots, "n{i}: nodes {{ ...F }} ").unwrap();
    }
    for (case, text) in [
        ("short", "{ nodes { id __typename } }".to_owned()),
        (
            "multiline",
            "query People {
            nodes {
                id
                __typename
                next {
                    id
                    ... on Person { name }
                    ... on Organization { title }
                    next { id __typename }
                }
            }
        }"
            .to_owned(),
        ),
        (
            "spreads",
            "query Links {
            nodes {
                ...Identity
                next {
                    ...Identity
                    next { ...Identity }
                }
            }
        }
        fragment Identity on Node {
            id
            __typename
            ... on Person { name }
            ... on Organization { title }
        }"
            .to_owned(),
        ),
        ("512", format!("{{ nodes {{ {} }} }}", "id ".repeat(512))),
        ("2048", format!("{{ nodes {{ {} }} }}", "id ".repeat(2048))),
        (
            "fragments",
            format!(
                "query Q {{ {roots} }} fragment F on Node {{ {} }}",
                "id ".repeat(64)
            ),
        ),
    ] {
        let parsed = interpreter.parse(&text, None).unwrap();
        let region = stats_alloc::Region::new(ALLOCATOR);
        let plan = parsed.prepare().unwrap();
        let allocation_delta = region.change();
        let start = std::time::Instant::now();
        let iterations = if text.len() < 500 { 2000 } else { 10 };
        for _ in 0..iterations {
            std::hint::black_box(parsed.prepare().unwrap());
        }
        let elapsed = start.elapsed() / iterations;
        eprintln!(
            "{case} {elapsed:?} plan, {} first-plan bytes allocated, {} field locations",
            allocation_delta.bytes_allocated,
            plan.selection_locations()
                .map(|(_, locations)| locations.len())
                .sum::<usize>()
        );
    }
}
