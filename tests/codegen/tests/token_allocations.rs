//! Isolate global allocation counters from timing and other tests.
#[path = "../../../bench/json/workloads.rs"]
mod workloads;

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

#[test]
fn token_allocations() {
    for case in workloads::cases() {
        for backend in workloads::BACKENDS {
            if !case.equivalent(backend) {
                continue;
            }
            let run = || {
                case.bind(backend, |value| {
                    std::hint::black_box(value);
                });
            };
            run();
            let region = stats_alloc::Region::new(ALLOCATOR);
            run();
            let stats = region.change();
            println!(
                "{} {backend:?} alloc={} realloc={} bytes={}",
                case.name, stats.allocations, stats.reallocations, stats.bytes_allocated
            );
        }
    }
}
