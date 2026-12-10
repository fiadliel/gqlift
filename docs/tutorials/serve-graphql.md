# Serve your API over HTTP

Put your greeting API behind an Axum HTTP endpoint, then query it with `curl`.

## Before you begin

Complete [Run your first GraphQL query](getting-started.md). Use the same
`hello-api` crate, with `examples/cli.rs` restored to the `Ada` variables.
Install `curl`. Run Cargo commands from `hello-api`.

Keep `schema.graphql`, `build.rs`, and `src/lib.rs` unchanged in this lesson.

## 1. Add the HTTP dependencies

Add the server and Axum dependencies to `[dependencies]` in `Cargo.toml`:

<!-- snippet: axum-dependencies -->
```toml
gqlift-server = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["interpreter"] }
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
axum = { version = "0.8", default-features = false, features = ["http1", "tokio"] }
tokio = { version = "1.54", features = ["macros", "rt-multi-thread", "net", "signal"] }
```

The server's `interpreter` feature also enables `gqlift/interpreter`, which
you used in the CLI lesson. Your `build.rs` already generates runtime query
support with `.runtime_dispatch(true)`; the server below completes the setup
with `.runtime_documents(true)`. See
[Enable runtime queries](../reference/server.md#enable-runtime-queries) for all
three settings together.

## 2. Create the HTTP server

The server adds three pieces around your existing API:

- `Resolver` selects and prepares incoming queries. `.runtime_documents(true)`
  lets clients send query text.
- `GraphqlRequest` extracts the request and executes it with your API and context.
- `#[snafu::report]` prints startup failures with their causes.

The example enables detailed validation messages to help you spot query mistakes.
For production, omit `.error_disclosure(ErrorDisclosure::Detailed)` to use the
default redacted messages.

Create `src/main.rs`:

<!-- snippet: server-main -->
```rust,no_run
use std::sync::Arc;

use axum::{Router, extract::State, routing::post};
use gqlift::ResolverContext;
use gqlift_axum::{GraphqlRequest, GraphqlResponse};
use gqlift_server::{ErrorDisclosure, Resolver};
use snafu::{ResultExt, WhateverLocal};
use hello_api::{Api, schema};

#[derive(Clone)]
struct Application {
    api: Arc<Api>,
    resolver: Arc<Resolver<schema::Definition>>,
}

async fn graphql(
    State(app): State<Application>,
    request: GraphqlRequest,
) -> GraphqlResponse {
    let context = ResolverContext::empty();
    request
        .execute(&app.resolver, &*app.api, &context)
        .await
}

#[snafu::report]
#[tokio::main]
async fn main() -> Result<(), WhateverLocal> {
    let app = Application {
        api: Arc::new(Api),
        resolver: Arc::new(
            Resolver::builder()
                .runtime_documents(true)
                .error_disclosure(ErrorDisclosure::Detailed)
                .build()
                .whatever_context("Could not initialize the GraphQL resolver")?,
        ),
    };
    let router = Router::new()
        .route("/graphql", post(graphql))
        .with_state(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .whatever_context("Could not bind the HTTP listener")?;
    println!("GraphQL POST endpoint: http://127.0.0.1:3000/graphql");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .whatever_context("The HTTP server failed")?;
    Ok(())
}
```

## 3. Start the server

In your project terminal, start the server:

```sh
cargo run -p hello-api
```

Wait for `GraphQL POST endpoint: http://127.0.0.1:3000/graphql` and leave this
terminal open.

## 4. Query the endpoint

In a second terminal, send the greeting query:

<!-- snippet: http-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"query Greet($name: String! = \"World\") { greeting(name: $name) }","variables":{"name":"Ada"}}'
```

Expected response:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

The HTTP handler uses the same `Api` and `resolve_greeting` implementation as
the CLI. The adapter handles the HTTP request and response around that execution.

## 5. Stop the server

In the server terminal, press **Ctrl+C**. Wait for the shell prompt before
continuing.

## Next steps

Continue with [Compile an operation](compiled-operations.md) to validate this
query at build time and call it through a generated Rust function.

To extend the greeting first, follow [Add a field to your API](../how-to/add-field.md).
For transport settings, see the [HTTP reference](../reference/http.md).
