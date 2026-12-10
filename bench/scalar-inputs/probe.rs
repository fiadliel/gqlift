//! Opt-in allocation and parse-count probe; excludes transport parsing and execution.
#![allow(dead_code, unused_imports)]

use std::{alloc::System, hint::black_box};

use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[path = "../../tests/codegen/tests/custom_scalars.rs"]
mod fixture;
use fixture::schema;
pub use fixture::{Coordinates, JsonObject, Label, RejectNegative};

#[global_allocator]
static ALLOCATOR: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

fn measure(name: &str, mut run: impl FnMut()) {
    run();
    fixture::reset_object_parses();
    let region = Region::new(ALLOCATOR);
    for _ in 0..100 {
        run();
    }
    let stats = region.change();
    println!(
        "{name}: parses={} allocations={} bytes={} reallocations={}",
        fixture::object_parses() / 100,
        stats.allocations / 100,
        stats.bytes_allocated / 100,
        stats.reallocations / 100
    );
}

fn main() {
    let variables = serde_json::json!({"value":{"nested":[null,{"text":"borrowed", "integer":42}],"more":[1,2,3]}});
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let operations = include_str!("../../tests/codegen/custom-scalar-operations.graphql");
    let object = interpreter.prepare(operations, Some("Object")).unwrap();
    let shared = interpreter
        .prepare(operations, Some("SharedObject"))
        .unwrap();
    measure("registered variable", || {
        drop(black_box(
            schema::operations::object::decode(black_box(&variables)).unwrap(),
        ));
    });
    measure("interpreted variable", || {
        drop(black_box(
            schema::dynamic::decode(&object, black_box(&variables)).unwrap(),
        ));
    });
    measure("registered shared variable", || {
        drop(black_box(
            schema::operations::shared_object::decode(black_box(&variables)).unwrap(),
        ));
    });
    measure("interpreted shared variable", || {
        drop(black_box(
            schema::dynamic::decode(&shared, black_box(&variables)).unwrap(),
        ));
    });
}
