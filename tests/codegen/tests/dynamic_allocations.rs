//! Unselected schema types must not amplify each dynamic request's allocations.

#![allow(clippy::unused_async_trait_impl)]

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

fn allocated(mut operation: impl FnMut()) -> usize {
    operation();
    let region = stats_alloc::Region::new(ALLOCATOR);
    operation();
    region.change().bytes_allocated
}

macro_rules! fixture {
    ($name:ident, $schema:literal, $resolvers:literal) => {
        mod $name {
            mod schema {
                gqlift::include_schema!($schema);
            }
            struct Api;
            include!(concat!(env!("OUT_DIR"), $resolvers));

            pub(super) fn allocations() -> (usize, usize) {
                let interpreter =
                    gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
                let plan = interpreter
                    .prepare(r#"{ item(label: "answer") { value } }"#, None)
                    .unwrap();
                let variables = serde_json::json!({});
                let binding = super::allocated(|| {
                    std::hint::black_box(schema::dynamic::decode(&plan, &variables).unwrap());
                });
                let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
                let context = gqlift::ResolverContext::new((), ());
                let mut storage = schema::dynamic::Storage::default();
                let mut output = Vec::new();
                let execution = super::allocated(|| {
                    output.clear();
                    let response = futures::executor::block_on(schema::dynamic::execute(
                        &Api,
                        &context,
                        &inputs,
                        &mut storage,
                    ));
                    response.encode_into(&mut output).unwrap();
                    std::hint::black_box(&output);
                });
                assert_eq!(output, br#"{"data":{"item":{"value":42}}}"#);
                (binding, execution)
            }
        }
    };
}
fixture!(
    narrow,
    "allocations-narrow.rs",
    "/allocations-narrow-resolvers.rs"
);
fixture!(
    wide,
    "allocations-wide.rs",
    "/allocations-wide-resolvers.rs"
);

// Keep this binary to one test: the allocator counters are process-wide.
#[test]
fn unselected_schema_types_do_not_inflate_request_allocations() {
    futures::executor::block_on(std::future::ready(()));
    let (narrow_binding, narrow_execution) = narrow::allocations();
    let (wide_binding, wide_execution) = wide::allocations();
    // Both schemas execute the same query. Only an unselected field differs:
    // its input object and union grow from one field/member to seventy.
    assert_eq!(wide_binding, narrow_binding, "typed argument storage");
    assert_eq!(wide_execution, narrow_execution, "parents in field futures");
}
