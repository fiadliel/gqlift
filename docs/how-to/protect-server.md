# Set query limits, execution budgets, and timeouts

Bound query preparation, execution work, and request time on your HTTP server.
These controls cover different stages, so configure each one you need.

## Prerequisites

You have an Axum server using `gqlift-server` and `gqlift-axum` (see
[Serve your API over HTTP](../tutorials/serve-graphql.md)).

## 1. Bound runtime query preparation

If your server accepts runtime GraphQL documents, configure
`gqlift::interpreter::Limits` on `Resolver::builder()`:

```rust
# use hello_api::schema;
let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
    .limits(
        gqlift::interpreter::Limits::builder()
            .max_depth(32)
            .max_selections(2_000)
            .max_plan_selections(4_000)
            .build(),
    )
    .build()?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

Exceeding any preparation limit returns HTTP 422 with `query_limit` before any
resolver runs. Exact registered documents bypass preparation limits.

## 2. Customize execution budgets and timeouts on routes

Every `gqlift-axum` route enforces `RouteOptions::default()` automatically
(a 30-second timeout and `ExecutionLimits::default()`). Attach one
`axum::Extension<gqlift_axum::RouteOptions>` to override those defaults (or
`RouteOptions::without_limits_and_timeout()` to disable them):

```rust,no_run
use std::time::Duration;
use gqlift::execution::ExecutionLimits;
use gqlift_axum::RouteOptions;

# async fn graphql() {}
let options = RouteOptions::builder()
    .timeout(Duration::from_secs(10))
    .limits(
        ExecutionLimits::builder()
            .max_resolver_calls(1_000)
            .max_list_items(10_000)
            .max_response_bytes(4 * 1024 * 1024)
            .build(),
    )
    .build();

let router: axum::Router = axum::Router::new().route(
    "/graphql",
    axum::routing::post(graphql)
        .get(graphql)
        .layer(axum::Extension(options)),
);
```

Keep using `request.execute(...)` in the handler:

| Transport | Budget and timeout scope |
| --- | --- |
| JSON and fixed endpoints | One budget per request; the timeout starts after extraction. |
| SSE and WebSockets | One budget per query or mutation; fresh budgets per subscription event. Timeouts bound setup and event execution. |

A subscription budget error leaves the source open; a setup or event timeout
terminates it. Idle waits and total stream lifetime need shutdown handling.
JSON timeouts return HTTP `504`, code `execution_timeout`, and `no-store`.

To inspect admitted counts after execution (`budget.stats()`), construct an
`ExecutionBudget` yourself and pass `context.with_budget(&budget)` to `request.execute(...)`.

## 3. Bound HTTP request bodies and cache scope

Add Axum's `DefaultBodyLimit` (default is 2 MiB) and, when serving `GET`
queries, set a route-wide cache floor on `RouteOptions`:

```rust,no_run
use axum::{Extension, Router, extract::DefaultBodyLimit, routing::post};
use gqlift::CachePolicy;
use gqlift_axum::RouteOptions;

# async fn graphql() {}
let options = RouteOptions::builder()
    .cache_policy(CachePolicy::PrivateOnly)
    .build();

let router: Router = Router::new()
    .route("/graphql", post(graphql).get(graphql))
    .layer(DefaultBodyLimit::max(64 * 1024))
    .layer(Extension(options));
```

## Check the limits

Send a runtime query deeper than the configured maximum. Expect HTTP `422`
with `query_limit` before any resolver runs. Then use an execution limit small
enough for a known query to exceed and check for `execution_limit`.

Timeouts cancel pending async work. They can't preempt synchronous work or
roll back writes that already completed.

## Related guides

- Look up every limit default and HTTP status code in
  [HTTP and SSE transport](../reference/http.md).
- To eliminate runtime document parsing completely, see
  [Accept only registered operations](registered-operations.md).
