//! Timings only. See the `token_allocations` test for counts without Criterion.
mod workloads;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use workloads::{BACKENDS, cases};

fn measurements(c: &mut Criterion) {
    for case in cases() {
        let mut group = c.benchmark_group(format!("tokens/{}", case.name));
        group.throughput(Throughput::Bytes(case.text.len() as u64));
        for backend in BACKENDS {
            if !case.equivalent(backend) {
                eprintln!("Skipping DOM for marker: it changed the object's type.");
                continue;
            }
            group.bench_function(format!("{backend:?}"), |b| {
                b.iter(|| {
                    black_box(&case).bind(backend, |value| {
                        black_box(value);
                    });
                });
            });
        }
        group.finish();
    }
}
criterion_group!(benches, measurements);
criterion_main!(benches);
