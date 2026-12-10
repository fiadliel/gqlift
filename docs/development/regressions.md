# Engine regression contracts

Use these contracts when changing execution or generated code. The
[testing guide](testing.md) identifies which suites own the checks.

## Regression contracts

Gqlift guards its layout, allocation, and parity guarantees with automated
tests in the workspace suite:

- **Future-size budgets (`tests/codegen/tests/future_sizes.rs`):** Checks
  generated 1-, 50-, and 100-field queries and mutations with both ready and
  suspending resolvers. Every 100-field query stays under 7,168 bytes (and
  serial mutations under 6,144 bytes in debug / 5,120 bytes in release), and
  per-field growth above the one-field baseline stays within 2× response-size
  growth for queries and 1.25× for serial mutations.
- **Loader allocation budget (`crates/gqlift-loader`):** Asserts that queuing
  100 pending demands under a driver task waker performs one allocation (for
  pending keys) rather than 101 allocations.
- **Staggered-subtree batching:** Verifies that concurrent ready subtrees share
  one batch (`[1, 2]` + `[2, 3]` → `[1, 2, 3]`), while delayed subtrees reuse
  cached keys from earlier batches.
- **Depth boundaries:** Opt-in depth tests exercise registered and interpreted
  queries and mutations at depths up to 128 (Apollo's accepted limit) and
  confirm rejection at 129.
- **Registered vs. interpreted parity:** Integration fixtures assert exact
  response byte parity, field order, resolver call counts, loader batches, and
  error behavior (modulo optional interpreted source locations) across scalars,
  lists, inputs, enums, custom scalars, unions/interfaces, conditional
  directives, mutations, subscriptions, and introspection.
- **Generated-source snapshots (`gqlift-build`):** Insta snapshots lock down
  emitted Rust across nested, conditional, wide (> 32 fields), flat, mutation,
  and subscription layouts.

For commands to run these suites and benchmarks, see the
[testing guide](testing.md).
