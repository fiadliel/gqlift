# Set query limits, execution budgets, and timeouts

Limit how much work your server does to prepare and run each GraphQL request.
Start with the greeting API from [Serve your API over HTTP](../tutorials/serve-graphql.md).
Make the following changes in `src/main.rs`.

## 1. Choose a query limit

The greeting API accepts runtime documents. Keep `.runtime_documents(true)`
and set `.limits(...)` on the resolver. The example below allows two top-level
fields per operation so you can test it with the greeting API.
Choose a limit that fits your clients' queries.

Exact registered documents bypass these limits. If your server accepts only
registered operations, omit both calls.

## 2. Set execution budgets, timeouts, and cache policy

By default, each route uses a 30-second timeout and `ExecutionLimits::default()`.
Axum's default request body limit is 2 MiB.

Add this function outside `main` to set a 10-second timeout, cap execution work
and request size, and restrict caching to private caches. Keep the settings in
one `RouteOptions` value. A second extension of the same type replaces the
entire configuration.

<!-- snippet: protected-router -->
```rust
fn protected_router() -> Result<axum::Router, snafu::Whatever> {
    use std::time::Duration;

    use gqlift::execution::ExecutionLimits;
    use gqlift_axum::RouteOptions;
    use gqlift_server::Resolver;
    use hello_api::{Api, schema};
    use snafu::ResultExt;

    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .limits(
            gqlift::interpreter::Limits::builder()
                .max_depth(32)
                .max_root_fields(2)
                .max_selections(2_000)
                .max_plan_selections(4_000)
                .build(),
        )
        .build()
        .whatever_context("Could not initialize the GraphQL resolver")?;

    let options = RouteOptions::builder()
        .timeout(Duration::from_secs(10))
        .limits(
            ExecutionLimits::builder()
                .max_resolver_calls(1_000)
                .max_list_items(10_000)
                .max_response_bytes(4 * 1024 * 1024)
                .build(),
        )
        .cache_policy(gqlift::CachePolicy::PrivateOnly)
        .build();

    Ok(gqlift_axum::router(Api, resolver)
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
        .layer(axum::Extension(options)))
}
```

In `main`, replace the resolver and router declarations with
`let router = protected_router()?;`. Keep the listener and shutdown code.
Remove the top-level imports from `gqlift_server` and `hello_api`.

This example uses the default redacted validation messages. For the scope of
each budget and timeout, including subscription events, see
[Execution budgets and timeouts](../reference/http.md#execution-budgets-and-timeouts).

## 3. Check the limits

From `hello-api`, run `cargo run -p hello-api` and leave the server running.
In another terminal, request three greetings in one operation.

<!-- snippet: limit-check -->
```sh
curl -i http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"{ a: greeting(name: \"Ada\") b: greeting(name: \"Grace\") c: greeting(name: \"Lin\") }"}'
```

Expect HTTP `422` with `errors[0].extensions.code` set to `query_limit`.
The server rejects the query before any resolver runs.

To check the execution budget, temporarily set `.max_resolver_calls(1)` and
restart the server. Remove the third field from the query and send it again.
The two fields pass preparation, but the second call exceeds the budget.
Expect HTTP `294` with `execution_limit` for the requested response format.
Restore the original limit after the check.

Timeouts cancel pending async work. They can't preempt synchronous work or
roll back writes that already completed.

## Related guides

- [Control schema introspection](control-schema-introspection.md).
- Look up every limit default and HTTP status code in
  [HTTP and SSE transport](../reference/http.md).
- To eliminate runtime document parsing completely, see
  [Accept only registered operations](registered-operations.md).
