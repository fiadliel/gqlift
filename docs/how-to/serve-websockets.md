# Serve GraphQL over WebSockets

Add a WebSocket route to your Axum application so clients can run queries,
mutations, and subscriptions over one connection.

## Before you begin

Start with the greeting API from [Serve your API over HTTP](../tutorials/serve-graphql.md).
The example uses that lesson's `Api` and `schema`, with
`()` for request state and loaders. If you already have your own application,
adapt the resource callback to your types.

If you need subscriptions, first [implement a subscription source](serve-subscriptions.md#2-implement-the-source-resolver).
The WebSocket route uses the same sources as SSE.

To run the client check, you also need Node.js 22 or later and npm.

## 1. Enable WebSocket support

In your application's `Cargo.toml`, add `ws` to the existing `gqlift-axum`
feature list. Keep any features your application already uses:

```toml
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["ws"] }
```

## 2. Add the handler and route

In `src/main.rs`, replace `let router = gqlift_axum::router(Api, resolver);`
with `let router = routes(Api, resolver);`. Keep the resolver, listener, and
shutdown code. Add the function below after `main`. It shares the same API and
resolver across both routes.

This example serves a public API. Its initialization callback accepts the
connection without creating an identity. If your API requires authentication,
apply the changes in the next section before exposing the route.

<!-- snippet: websocket-handler -->
```rust,no_run
fn routes(
    api: hello_api::Api,
    resolver: gqlift_server::Resolver<hello_api::schema::Definition>,
) -> axum::Router {
    use std::sync::Arc;

    use axum::{
        extract::State,
        response::Response,
        routing::{any, get},
    };
    use gqlift_axum::{GraphqlRequest, GraphqlResponse, GraphqlWebSocket};
    use gqlift_server::Resolver;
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
        let context = gqlift::ResolverContext::empty();
        request.execute(&app.resolver, app.api.as_ref(), &context).await
    }

    async fn graphql_ws(
        State(app): State<Application>,
        request: GraphqlWebSocket,
    ) -> Response {
        request.execute(
            app.resolver,
            app.api,
            |_parameters| async { Ok(()) },
            |(), _operation| async { Ok(((), ())) },
        )
    }

    axum::Router::new()
        .route("/graphql", get(graphql).post(graphql))
        .route("/graphql/ws", any(graphql_ws))
        .with_state(Application {
            api: Arc::new(api),
            resolver: Arc::new(resolver),
        })
}
```

The HTTP route still accepts GET, HEAD, and POST. The WebSocket route uses
`any` to accept HTTP/1 upgrades and HTTP/2 CONNECT requests when your server
supports them.

## 3. Connect authentication and request resources

If your API requires sign-in, authenticate the HTTP handshake through your
existing middleware or extractors before upgrading. Use `request.parts()` to
access the headers and extensions. If you use cookies or other browser-supplied
credentials, add this helper and call `let request = restrict_origins(request);`
at the start of `graphql_ws`.

```rust
use gqlift_axum::{GraphqlWebSocket, OriginPolicy, WebSocketOptions};

fn restrict_origins(request: GraphqlWebSocket) -> GraphqlWebSocket {
    let options = WebSocketOptions::builder()
        .origins(OriginPolicy::AllowList(vec![
            "https://app.example.com".into(),
        ]))
        .build();
    request.with_options(options)
}
```

The WebSocket default allows any origin for compatibility. The allowlist compares
scheme, host, and effective port. A rejected origin receives HTTP 403 before
upgrade. Clients without an Origin header can still connect and must authenticate
through the usual application checks.

In `graphql_ws`, adapt the two callbacks passed to `request.execute` to your application.

- In the initialization callback, validate the optional `connection_init`
  parameters. Return your connection identity, or reject the connection with a
  public `gqlift_server::ws::Close`, such as `Close::FORBIDDEN`.
- In the resource callback, accept the cloned connection identity and the
  `Arc<gqlift_server::ws::Operation>`. Use `operation.request()` for the decoded
  request and `operation.payload()` for the original JSON as `&str`, including extensions.
  Return your owned request state and fresh
  loaders as a pair. If permissions can change while the connection is open,
  refresh them here. The callback runs for each query or mutation, for
  subscription setup, and for every subscription event.

Return `Ok((request_state, loaders))` from the resource callback. Use fresh
loaders each time so events read current data.

The default `DocumentPolicy::Standard` accepts either `query` or `documentId`
in each `subscribe` payload. If you set `DocumentPolicy::TrustedOnly` on the
route, sending query text closes the entire connection with code `4400`,
ending all active operations. An unknown `documentId` returns an `error`
message for that operation and leaves the connection open.

To accept unregistered
subscriptions, enable the `interpreter` feature and set both
`.runtime_documents(true)` and `.runtime_subscriptions(true)` on your resolver.
Both policy settings default to `false`, regardless of Cargo feature unification. See
[Registered and runtime operations](../explanation/operations-and-caching.md)
for the other resolver settings.

## 4. Verify your route

From `hello-api`, run `cargo run -p hello-api` and leave that terminal open. The following check assumes the tutorial's `greeting` query and a listener
at `127.0.0.1:3000`. For another schema or address, change the query or set
`GQLIFT_WS_URL`. If your resolver accepts only registered documents, use a
registered document in the check. On a `TrustedOnly` route, replace `query`
in the payload with the corresponding `documentId`.

1. In another terminal, from your JavaScript client project, install the client:

   ```sh
   npm install graphql-ws
   ```

2. In that directory, create `check-websocket.mjs`:

   <!-- snippet: websocket-client -->
   ```js
   import { createClient } from 'graphql-ws';

   let onClosed;
   const client = createClient({
     url: process.env.GQLIFT_WS_URL ?? 'ws://127.0.0.1:3000/graphql/ws',
     webSocketImpl: WebSocket,
     retryAttempts: 0,
     on: { closed: (event) => onClosed?.(event) },
   });

   try {
     for (const name of ['Ada', 'Grace']) {
       const closed = new Promise((resolve) => { onClosed = resolve; });
       for await (const result of client.iterate({
         query: 'query ($name: String!) { greeting(name: $name) }',
         variables: { name },
       })) {
         if (result.errors) throw new Error(JSON.stringify(result.errors));
         console.log(JSON.stringify(result));
       }
       const event = await closed;
       if (event.code !== 1000) {
         throw new Error(`Unexpected WebSocket close code: ${event.code}`);
       }
     }
   } finally {
     await client.dispose();
   }
   ```

3. Run the check:

   ```sh
   node check-websocket.mjs
   ```

   Expected output:

   ```json
   {"data":{"greeting":"Hello, Ada!"}}
   {"data":{"greeting":"Hello, Grace!"}}
   ```

The check runs two operations, closing and reconnecting between them through
the client's default lazy mode. The example sends query text. Clients that support `documentId` can also send persisted IDs.

For a check that also sends a mutation and observes a subscription event on the
same socket, [run the People WebSocket client](../../examples/people/subscriptions.md#graphql-over-websockets).

## 5. Set connection limits and shutdown handling

Before calling `.execute(...)`, pass your connection options to
`request.with_options(options)`. For example, limit a connection to 16 operations:

```rust
use std::num::NonZeroUsize;
use gqlift_axum::WebSocketOptions;

let options = WebSocketOptions::builder()
    .max_operations(NonZeroUsize::new(16).unwrap())
    .build();
```

Use `WebSocketOptions` to bound incoming message size and set initialization,
write, and heartbeat deadlines. `DefaultBodyLimit` applies to HTTP request
bodies; it does not limit messages after an upgrade.

Attach `Extension<RouteOptions>` to set execution timeouts and budgets for
resolver calls, list items, and response bytes. For exact defaults and per-event
behavior, see the [transport reference](../reference/http.md#websocket-connections).

To close active connections during application shutdown, call
`request.with_shutdown(signal)` before `.execute(...)`. Supply a future that
completes when your application begins shutting down. The adapter cancels active
operations, discards queued frames, and attempts to send close code `1001`.
The [People handler](../../examples/people/src/server.rs) uses a shared shutdown
signal for its HTTP server and WebSocket connections.
