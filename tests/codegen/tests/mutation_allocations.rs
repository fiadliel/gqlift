//! Budgeted serial execution should allocate independently of root count.

mod support;

use futures::executor::block_on;
use gqlift::{
    ResolverContext,
    execution::{ExecutionBudget, ExecutionLimits},
};
use support::{Api, schema::operations};

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

// Keep this binary to one test because the allocator counters are process-wide.
#[test]
fn budgeted_mutations_do_not_allocate_per_root() {
    let context = ResolverContext::new((), ());
    for yield_once in [false, true] {
        let api = Api { yield_once };
        macro_rules! measure {
            ($operation:ident, $roots:literal) => {{
                let mut storage = operations::$operation::Storage::default();
                let mut output = Vec::new();
                let mut run = || {
                    let budget = ExecutionBudget::new(ExecutionLimits::default());
                    let response = block_on(operations::$operation::execute(
                        &api,
                        context.with_budget(&budget),
                        &mut storage,
                    ));
                    output.clear();
                    response.encode_into(&mut output).unwrap();
                    assert!(response.errors().is_empty());
                    assert_eq!(budget.stats().resolver_calls, $roots);
                };
                // Warm the executor, storage, and reusable encoding buffer.
                run();
                let region = stats_alloc::Region::new(ALLOCATOR);
                run();
                let stats = region.change();
                (stats.allocations, stats.reallocations)
            }};
        }
        let single = measure!(mutation_fields1, 1);
        assert_eq!(
            measure!(mutation_fields50, 50),
            single,
            "yield_once={yield_once}"
        );
        assert_eq!(
            measure!(mutation_fields100, 100),
            single,
            "yield_once={yield_once}"
        );
    }
}
