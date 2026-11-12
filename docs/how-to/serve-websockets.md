# Serve GraphQL over WebSockets

Add a WebSocket route to your Axum application so clients can run queries,
mutations, and subscriptions over one connection.

## Before you begin

You need an Axum application with a generated schema and a shared
`gqlift_server::Resolver`. The examples below use the `Api`, `schema`, and
`Application` types as of lesson 2,
[Serve your API over HTTP](../tutorials/serve-graphql.md). At that stage, the
application's request state and loaders are both `()`. Later lessons change the
`Api` type and its loaders.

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

In `src/main.rs`, add the following handler and route builder. Reuse your
existing `Application` definition if it already contains the shared API and
resolver fields shown below. Replace `hello_api` with your application's crate
name.

This example serves a public API. Its initialization callback accepts the
connection without creating an identity. If your API requires authentication,
apply the changes in the next section before exposing the route.

<!-- snippet: websocket-handler -->
```rust,no_run
use std::sync::Arc;

use axum::{Router, extract::State, response::Response, routing::any};
use gqlift_axum::GraphqlWebSocket;
use gqlift_server::Resolver;
use hello_api::{Api, schema};

#[derive(Clone)]
struct Application {
    api: Arc<Api>,
    resolver: Arc<Resolver<schema::Definition>>,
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

fn websocket_routes(app: Application) -> Router {
    Router::new()
        .route("/graphql/ws", any(graphql_ws))
        .with_state(app)
}
```

Merge `websocket_routes(app.clone())` into your existing router, then serve it
with your existing Axum listener. Use `any` to accept HTTP/1 WebSocket upgrades
and HTTP/2 CONNECT requests when your server supports them.

## 3. Connect authentication and request resources

If your API requires sign-in, authenticate the HTTP handshake through your
existing middleware or extractors before upgrading. Use `request.parts()` to
access the headers and extensions. If you use cookies or other browser-supplied
credentials, validate allowed origins before upgrading.

Replace the two callbacks passed to `request.execute` for your application:

- In the initialization callback, validate the optional `connection_init`
  parameters. Return your connection identity, or reject the connection with a
  public `gqlift_server::ws::Close`, such as `Close::FORBIDDEN`.
- In the resource callback, accept the cloned connection identity and the
  `Arc<gqlift_server::ws::Operation>`. Return your owned request state and fresh
  loaders as a pair. If permissions can change while the connection is open,
  refresh them here. The callback runs for each query or mutation, for
  subscription setup, and for every subscription event.

The resource callback returns `Ok((request_state, loaders))`. The SSE handler
uses the same pair. The JSON handler instead takes a reference to a
`ResolverContext` containing those resources. Return fresh loaders from the
streaming callbacks so each event reads current data.

Keep your resolver's existing document policy. To accept unregistered
subscriptions, enable the `interpreter` feature, generate runtime dispatch,
and set both `.runtime_documents(true)` and `.runtime_subscriptions(true)` on
the resolver builder. See
[Registered and runtime operations](../explanation/operations-and-caching.md)
for the other resolver settings.

## 4. Verify your route

Start your application with its existing Cargo command and leave that terminal
open. The following check assumes the tutorial's `greeting` query and a listener
at `127.0.0.1:3000`. For another schema or address, change the query or set
`GQLIFT_WS_URL`. If your resolver accepts only registered documents, use a
registered document in the check.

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

The client handles subprotocol negotiation and connection initialization. It
uses its default lazy mode to close after each operation and reconnect for the
next. The check runs two operations to exercise this lifecycle. Send query
documents even if your HTTP route accepts name-only requests.

For a check that also sends a mutation and observes a subscription event on the
same socket, [run the People WebSocket client](../../examples/people/README.md#graphql-over-websockets).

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
