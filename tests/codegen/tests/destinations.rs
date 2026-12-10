//! Sparse typed destinations, aliases, and conditional model-column reuse.

#![allow(clippy::unused_async_trait_impl)]

use std::{
    fmt::Write as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures::executor::block_on;
use gqlift::ResolverContext;
use serde_json::json;

#[path = "support/response.rs"]
mod response;
mod schema {
    gqlift::include_schema!("destinations.rs");
}

#[derive(Default)]
struct Api {
    drops: Arc<AtomicUsize>,
    calls: Mutex<Vec<usize>>,
}
struct Record {
    value: i32,
    drops: Arc<AtomicUsize>,
}
impl Drop for Record {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }
}
include!(concat!(env!("OUT_DIR"), "/destination-resolvers.rs"));

#[test]
fn sparse_destinations_preserve_aliases_and_retained_models() {
    // Guard the fixed storage header against reintroducing per-type fields.
    // This does not measure the heap-allocated ModelColumn slots.
    assert!(std::mem::size_of::<schema::dynamic::Storage<Api>>() < 256);
    // Mutation occupies type ID 0 but has no model column. Select sparse IDs
    // spread across the 70 concrete object types, including the last one.
    let fields = [31, 32, 33, 63, 64, 65, 71].map(|output| {
        schema::dynamic::METADATA
            .fields
            .iter()
            .find(|field| {
                field.owner == schema::dynamic::METADATA.query && field.output == Some(output)
            })
            .unwrap()
            .name
    });
    let mut query = String::from("query Across($show: Boolean!) { __typename ");
    let mut expected = json!({"__typename": "Query"});
    let mut calls = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let value: usize = field.strip_prefix("item").unwrap().parse().unwrap();
        calls.push(value);
        write!(query, "f{index}: {field} {{ value }} ").unwrap();
        expected[format!("f{index}")] = json!({"value": value});
    }
    write!(
        query,
        "again: {} @include(if: $show) {{ value }} }}",
        fields[0]
    )
    .unwrap();
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter.prepare(&query, None).unwrap();
    let api = Api::default();
    let context = ResolverContext::new((), ());
    let mut storage = schema::dynamic::Storage::default();
    let mut retained = 0;
    let mut dropped = 0;
    for show in [true, false, true] {
        let mut data = expected.clone();
        let mut expected_calls = calls.clone();
        if show {
            data["again"] = json!({"value": calls[0]});
            expected_calls.push(calls[0]);
        }
        let variables = json!({"show": show});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let response = block_on(schema::dynamic::execute(
            &api,
            &context,
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        assert_eq!(response::json(&response), json!({"data": data}));
        drop(response);
        let mut actual_calls = std::mem::take(&mut *api.calls.lock().unwrap());
        actual_calls.sort_unstable();
        expected_calls.sort_unstable();
        assert_eq!(actual_calls, expected_calls);
        // Each execution releases the models retained by the preceding response.
        dropped += retained;
        retained = expected_calls.len();
        assert_eq!(api.drops.load(Ordering::Relaxed), dropped);
    }
    storage.reset();
    assert_eq!(api.drops.load(Ordering::Relaxed), dropped + retained);
}

#[test]
fn model_columns_change_type_when_storage_is_reused_for_another_plan() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let api = Api::default();
    let context = ResolverContext::new((), ());
    let mut storage = schema::dynamic::Storage::default();
    let fields = ["item0", "item69", "item0"];
    for (previous, field) in fields.iter().enumerate() {
        let query = format!("{{ item: {field} {{ value }} }}");
        let plan = interpreter.prepare(&query, None).unwrap();
        let variables = json!({});
        let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
        let response = block_on(schema::dynamic::execute(
            &api,
            &context,
            &inputs,
            &mut storage,
        ));
        assert!(response.errors().is_empty());
        let value: usize = field.strip_prefix("item").unwrap().parse().unwrap();
        assert_eq!(
            response::json(&response),
            json!({"data": {"item": {"value": value}}})
        );
        drop(response);
        // Each earlier execution retained exactly one model in the same slot.
        assert_eq!(api.drops.load(Ordering::Relaxed), previous);
    }
    storage.reset();
    assert_eq!(api.drops.load(Ordering::Relaxed), fields.len());
}
