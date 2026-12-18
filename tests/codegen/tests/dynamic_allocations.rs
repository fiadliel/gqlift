//! Allocation growth across schema widths and dynamic parent counts.

#![allow(clippy::unused_async_trait_impl)]

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

fn measured(mut operation: impl FnMut()) -> stats_alloc::Stats {
    operation();
    let region = stats_alloc::Region::new(ALLOCATOR);
    operation();
    region.change()
}

#[expect(
    clippy::large_stack_arrays,
    reason = "exercise an oversized future in the same chunk"
)]
async fn oversized_value(value: i32) -> gqlift::Result<i32> {
    let buffer = std::hint::black_box([0_u8; 65536]);
    std::future::ready(()).await;
    std::hint::black_box(&buffer);
    Ok(value)
}

macro_rules! fixture {
    ($name:ident, $schema:literal, $resolvers:literal) => {
        mod $name {
            mod schema {
                gqlift::include_schema!($schema);
            }
            struct Api {
                started: std::sync::atomic::AtomicUsize,
                expected: usize,
            }
            impl Api {
                // Constructors may have synchronous side effects. Every
                // admitted row must start before any of the futures poll.
                fn value(
                    &self,
                    value: i32,
                ) -> impl Future<Output = gqlift::Result<i32>> + Send + '_ {
                    use std::sync::atomic::Ordering;
                    self.started.fetch_add(1, Ordering::Relaxed);
                    async move {
                        assert_eq!(self.started.load(Ordering::Relaxed), self.expected);
                        Ok(value)
                    }
                }
            }
            include!(concat!(env!("OUT_DIR"), $resolvers));

            pub(super) fn allocations(query: &str, count: usize) -> (usize, stats_alloc::Stats) {
                let interpreter =
                    gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
                let plan = interpreter.prepare(query, None).unwrap();
                let variables = serde_json::json!({});
                let binding = super::measured(|| {
                    std::hint::black_box(schema::dynamic::decode(&plan, &variables).unwrap());
                });
                let inputs = schema::dynamic::decode(&plan, &variables).unwrap();
                let context = gqlift::ResolverContext::new((), ());
                let mut storage = schema::dynamic::Storage::default();
                let mut output = Vec::new();
                let execution = super::measured(|| {
                    output.clear();
                    let api = Api {
                        started: Default::default(),
                        expected: count,
                    };
                    let response = futures::executor::block_on(schema::dynamic::execute(
                        &api,
                        &context,
                        &inputs,
                        &mut storage,
                    ));
                    response.encode_into(&mut output).unwrap();
                    std::hint::black_box(&output);
                });
                if count == 1 {
                    assert_eq!(output, br#"{"data":{"item":{"value":42}}}"#);
                } else {
                    let response: serde_json::Value = serde_json::from_slice(&output).unwrap();
                    let items = response["data"]["items"].as_array().unwrap();
                    assert_eq!(items.len(), count);
                    for (row, item) in items.iter().enumerate() {
                        assert_eq!(item["value"], row);
                    }
                }
                (binding.bytes_allocated, execution)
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
    shared,
    "allocations-shared.rs",
    "/allocations-shared-resolvers.rs"
);
fixture!(
    wide,
    "allocations-wide.rs",
    "/allocations-wide-resolvers.rs"
);

fixture!(
    oversized,
    "allocations-oversized.rs",
    "/allocations-oversized-resolvers.rs"
);

// Keep this binary to one test: the allocator counters are process-wide.
#[test]
fn unselected_schema_types_do_not_inflate_request_allocations() {
    futures::executor::block_on(std::future::ready(()));
    let query = r#"{ item(label: "answer") { value } }"#;
    let (narrow_binding, narrow_execution) = narrow::allocations(query, 1);
    let (shared_binding, shared_execution) = shared::allocations(query, 1);
    let (wide_binding, wide_execution) = wide::allocations(query, 1);
    assert_eq!(wide_binding, narrow_binding, "typed argument storage");
    assert_eq!(wide_binding, shared_binding);
    assert_eq!(wide_execution.allocations, narrow_execution.allocations);
    // A singleton skips the shared enum. Compare two shared shapes while
    // widening the unused union from 2 to 70.
    assert_eq!(
        wide_execution.bytes_allocated, shared_execution.bytes_allocated,
        "parents in field futures"
    );

    // A singleton, a shared shape, and a shape spanning multiple chunks
    // should each allocate a fixed number of buffers as parent count grows.
    for measure in [narrow::allocations, shared::allocations, wide::allocations] {
        let calls = |count| {
            let query = format!("{{ items(count: {count}) {{ value }} }}");
            measure(&query, count).1.allocations
        };
        assert_eq!(calls(4), calls(256), "per-row future allocation");
    }

    // An unselected field holds 64 KiB across an await. Its small sibling
    // should pay only for boxing its own future, even for long lists.
    let query = "{ items(count: 256) { value } }";
    let regular = shared::allocations(query, 256).1;
    let large = oversized::allocations(query, 256).1;
    assert!(large.bytes_allocated < regular.bytes_allocated + 256 * 512);
    assert_eq!(large.allocations, regular.allocations + 256);
}
