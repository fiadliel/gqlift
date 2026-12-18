# Engine regression contracts

Use these checks when changing execution or generated code. The
[testing guide](testing.md) covers how to run the suites.

## Loader lifecycle

The [loader unit tests](../../crates/gqlift-loader/src/tests.rs) check
which loads register waiters and how much pending work survives teardown.
They don't assert a fixed allocation count for an entire batch.

| Behavior to preserve | Representative test |
| --- | --- |
| Directly polled rows leave waiter tables empty, including across groups that finish out of order. | `grouped_rows_preserve_order_when_groups_complete_out_of_order` |
| A scan of 65 borrowed loads needs no per-key waiter registrations. | `unpin_rows_share_the_driver_waker_for_large_borrowed_batches` |
| Separate consumers receive success and cancellation notifications when the driver moves between tasks. | `separate_consumers_are_woken_across_driver_migration` |
| A nested driver restores the outer poll scope on return and panic. | `nested_driver_restores_the_outer_operation_poll` |
| Invalidated keys from a cancelled driver can't fail the replacement batch. | `cancelled_driver_cannot_retry_an_invalidated_key_and_fail_a_live_batch` |
| Repeated cancellation releases empty queues and bounds vacant slots. | `repeated_cancellation_releases_empty_queues_and_bounds_sparse_queues` |
| Compaction preserves retry order and updates the slot used by later invalidations. | `cancellation_compacts_a_large_batch_and_preserves_retry_order` |

The [object execution tests](../../tests/codegen/tests/objects.rs) also check
that ready subtrees batch shared keys and delayed subtrees reuse cached
outcomes. See [Loader architecture](loader.md) for the polling and cache rules.

## Execution and encoding

- [Operation budget tests](../../tests/codegen/tests/contracts/budgets.rs) check that
  projected REST endpoints and MCP tools charge the same resolver calls and
  list items as GraphQL. Projection changes the output size. The byte limit
  applies to the result each transport encodes.
- [Transport limits](../../tests/codegen/tests/support/transport_limits.rs)
  check exact-fit and oversized responses, including the escaped text and
  request ID in an MCP tool reply.
- [Subscription lifecycle tests](../../tests/codegen/tests/subscriptions/lifecycle_fuzz.rs)
  compare registered and interpreted execution across retries and replay each
  path against its own encoded byte boundaries. The
  [SSE tests](../../tests/codegen/tests/subscriptions/timeouts.rs) verify that
  a smaller GraphQL event can succeed after a response limit error.
- The [response comparison helper](../../tests/codegen/tests/support/response.rs)
  removes interpreted error locations before comparing bytes. Field order,
  escaping, numeric spelling, and application data named `locations` still
  participate in the comparison.

## Generated code and layout

[Future-size tests](../../tests/codegen/tests/future_sizes.rs) measure
1-, 50-, and 100-field operations with ready and suspending resolvers.
They check both the absolute size and growth above the one-field baseline.
The growth allowance uses the increase in completed result size.

| Fixture | Future size must stay below | Maximum growth |
| --- | --- | --- |
| Query | 7,168 bytes | 2× result growth |
| Conditional query | 14,336 bytes | 4× result growth plus 128 bytes |
| Serial mutation | 6,144 bytes with debug assertions, 5,120 otherwise | 1.25× result growth |

Opt-in depth tests exercise registered and interpreted queries and mutations
at the accepted depth boundary. Generated-source snapshots in `gqlift-build`
cover nested, conditional, wide, flat, mutation, and subscription layouts.
