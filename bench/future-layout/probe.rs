//! Measures generated operation execution and reports future and response sizes.

use std::{
    hint::black_box,
    mem::{size_of, size_of_val},
};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};

#[path = "../../tests/codegen/tests/support/mod.rs"]
mod support;

use support::{Api, schema};

fn benchmarks(c: &mut Criterion) {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    println!(
        "scalar_bytes={}, inline_cell_bytes={}",
        size_of::<gqlift::wiring::output::Value<'_>>(),
        size_of::<
            gqlift::wiring::output::Cell<
                '_,
                gqlift::wiring::output::Scalar<gqlift::wiring::output::Text>,
            >,
        >(),
    );
    let mut group = c.benchmark_group("future-layout");
    group.throughput(Throughput::Elements(1));
    macro_rules! probe {
        ($count:literal, $operation:ident) => {{
            let fields = (0..$count)
                .map(|index| format!("\"field{index}\":\"value\""))
                .collect::<Vec<_>>()
                .join(",");
            let expected = format!("{{\"data\":{{{fields}}}}}");
            for yield_once in [false, true] {
                let mode = if yield_once { "yield" } else { "ready" };
                let api = Api { yield_once };
                let mut storage = schema::operations::$operation::Storage::default();
                let future =
                    schema::operations::$operation::execute(&api, &execution_context, &mut storage);
                let future_bytes = size_of_val(&future);
                let response = futures::executor::block_on(future);
                let completed_bytes = size_of_val(&response);
                assert!(response.errors().is_empty());
                let mut output = Vec::new();
                response.encode_into(&mut output).unwrap();
                assert_eq!(output, expected.as_bytes());
                println!(
                    "fields={}, mode={mode}, future_bytes={future_bytes}, completed_bytes={completed_bytes}, response_bytes={}",
                    $count, output.len()
                );
                drop(response);
                group.bench_function(
                    BenchmarkId::new(format!("{mode}/execute_drop"), $count),
                    |b| b.iter(|| {
                        let response =
                            futures::executor::block_on(schema::operations::$operation::execute(
                                black_box(&api),
                                &execution_context,
                                &mut storage,
                            ));
                        black_box(&response);
                        drop(response);
                    }),
                );
                group.bench_function(
                    BenchmarkId::new(format!("{mode}/execute_encode_drop"), $count),
                    |b| b.iter(|| {
                        let response = futures::executor::block_on(
                            schema::operations::$operation::execute(
                                black_box(&api),
                                &execution_context,
                                &mut storage,
                            ),
                        );
                        output.clear();
                        response.encode_into(&mut output).unwrap();
                        black_box(&output);
                        drop(response);
                    }),
                );
            }
        }};
    }
    probe!(1, fields1);
    probe!(50, fields50);
    probe!(100, fields100);
    group.finish();
}

criterion_group!(benches, benchmarks);
criterion_main!(benches);
