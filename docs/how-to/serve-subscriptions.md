# Serve GraphQL subscriptions over SSE

Stream subscription events over HTTP with GraphQL-over-SSE
distinct-connections mode. The same subscription resolver also works with
[WebSocket connections](serve-websockets.md).

## Before you begin

You need an Axum application with a generated schema and a shared
`gqlift_server::Resolver`. Enable the `sse` feature on `gqlift-axum`, and add
`futures` and Tokio's `sync` feature for the broadcast example:

```toml
[dependencies]
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["sse"] }
futures = "0.3"
tokio = { version = "1", features = ["macros", "rt-multi-thread", "net", "sync"] }
```

Keep any other dependencies and features your application already uses.

## 1. Declare the subscription

This example uses a broadcast channel to send greetings to connected
subscribers. Set `schema.graphql` to:

<!-- snippet: subscription-schema -->
```graphql
type Query {
  greeting: String!
}

type Subscription {
  greeted: String!
}
```

Register this operation in `operations.graphql`:

<!-- snippet: subscription-operation -->
```graphql
subscription Greetings {
  greeted
}
```

Add `.operations("operations.graphql")` to your existing compiler configuration
in `build.rs`. Keep your other compiler settings. For the
[tutorial HTTP server](../tutorials/serve-graphql.md), keep
`.runtime_dispatch(true)`:

<!-- snippet: subscription-build -->
```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build()
        .compile_or_exit();
}
```

If startup says the schema must be generated with runtime dispatch, add
`.runtime_dispatch(true)` to the compiler configuration and rebuild. The tutorial's
`.runtime_documents(true)` resolver setting requires generated runtime dispatch.

## 2. Implement the source resolver

Set `src/lib.rs` to the following code:

<!-- snippet: subscription-library -->
```rust,no_run
use std::borrow::Cow;

use futures::stream;
use gqlift::subscription::{Source, SourceEvent};
use tokio::sync::broadcast;

pub mod schema {
    gqlift::include_schema!();
}

pub struct Api {
    pub greetings: broadcast::Sender<String>,
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::objects::Query for Api {
    async fn resolve_greeting<'a>(
        &'a self,
        _cx: schema::objects::query::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok("Hello!".into())
    }
}

impl schema::objects::Subscription for Api {
    async fn subscribe_greeted<'a>(
        &'a self,
        _cx: schema::objects::subscription::Greeted<'a, Self>,
        _setup_loaders: &Self::Loaders,
    ) -> gqlift::Result<Source<'a, Cow<'a, str>>> {
        let receiver = self.greetings.subscribe();
        Ok(Box::pin(stream::unfold(receiver, |mut receiver| async move {
            let event = match receiver.recv().await {
                Ok(greeting) => SourceEvent::Event(Ok(greeting.into())),
                Err(broadcast::error::RecvError::Closed) => return None,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    SourceEvent::Failed(gqlift::ResolverError::new(
                        "The subscriber could not keep up with greetings.",
                        "subscription_lagged",
                    ))
                }
            };
            Some((event, receiver))
        })))
    }
}
```

The source resolver has a few lifecycle rules:

- Its name starts with `subscribe_`.
- Its field context carries arguments and setup request state.
- `setup_loaders` serves setup checks and is dropped after the source opens.
- The source can borrow the API and setup request state for its lifetime, `'a`.

Register the receiver before awaiting authorization or existence checks so
events can queue during those checks.

`Source<'a, T>` yields events with the field's value type. You don't need to
wrap object models in `Arc`; generated event execution handles sharing.

| Yield | Effect |
| --- | --- |
| `SourceEvent::Event(Ok(value))` | Execute an event with the value. |
| `SourceEvent::Event(Err(error))` | Report a field error and keep listening. |
| `SourceEvent::Failed(error)` | End the subscription. |

This example ends the subscription if the receiver falls behind the channel's
capacity.

## 3. Mount the SSE handler

Add the following handler and route builder to `src/main.rs`. Replace
`hello_api` with your application's crate name:

<!-- snippet: subscription-handler -->
```rust,no_run
use std::sync::Arc;

use axum::{Router, extract::State, routing::post};
use gqlift_axum::{GraphqlSseRequest, GraphqlSseResponse};
use gqlift_server::Resolver;
use hello_api::{Api, schema};

#[derive(Clone)]
struct Application {
    api: Arc<Api>,
    resolver: Arc<Resolver<schema::Definition>>,
}

async fn graphql_stream(
    State(app): State<Application>,
    request: GraphqlSseRequest,
) -> GraphqlSseResponse {
    request.execute(app.resolver, app.api, || async { Ok(((), ())) })
}

fn subscription_routes(app: Application) -> Router {
    Router::new()
        .route("/graphql/stream", post(graphql_stream))
        .with_state(app)
}
```

Create the shared API with `broadcast::channel(16)` and store the sender in
`Api::greetings`. Merge `subscription_routes(app.clone())` into your router.
From a mutation or another application task, call
`app.api.greetings.send("Hello, Ada!".to_owned())` to publish a greeting.
The channel delivers each greeting to current subscribers; it doesn't replay
greetings sent before they connected. `send` returns an error if no receivers
are listening.

The transport APIs accept request resources in different forms:

| Transport | Request resources passed to `execute` |
| --- | --- |
| JSON (`GraphqlRequest`) | A reference to a `ResolverContext` containing request state and loaders. |
| SSE (`GraphqlSseRequest`) | A factory returning `Ok((request_state, loaders))`. |
| WebSocket (`GraphqlWebSocket`) | A factory taking the connection identity and operation, and returning `Ok((request_state, loaders))`. |

The SSE and WebSocket factories run once for each query or mutation, once for
subscription setup, and once for each event execution. Return fresh loaders
for each call so events don't reuse cached data from earlier events. This
example uses `()` for both resources because it doesn't need either.

To accept unregistered subscription documents, enable the `interpreter`
feature, generate runtime dispatch, and set both `.runtime_documents(true)`
and `.runtime_subscriptions(true)` on `Resolver::builder()`. Registered
operations don't need these settings.

For graceful shutdown, attach `.with_shutdown(future)` to the
`GraphqlSseResponse`. The future must complete when your application begins
shutting down.

## 4. Connect an SSE client

Start the application, then run:

```sh
curl --no-buffer --silent --show-error http://127.0.0.1:3000/graphql/stream \
  -H 'Content-Type: application/json' \
  -H 'Accept: text/event-stream' \
  --data '{"query":"subscription Greetings { greeted }"}'
```

Publish a greeting from your application after the client connects. The client
receives:

```text
event: next
data: {"data":{"greeted":"Hello, Ada!"}}
```

Completion sends `event: complete` with `data: null`. Disconnecting cancels
in-flight execution and drops the source and its receiver.

GraphQL validation and setup errors also use HTTP 200: the stream sends a
`next` event containing `errors`, followed by `complete`. For errors rejected
before streaming starts, see the [SSE transport reference](../reference/http.md#subscription-streams-sse).

For a browser client, use a `fetch`-based SSE client. Native `EventSource` sends
`GET` and can't carry the JSON body required by this route.

## Related guides

- [Expose a subscription as a fixed SSE endpoint](expose-rest-endpoints.md#stream-a-subscription-over-sse)
  for browser `EventSource` and OpenAPI 3.2 `itemSchema` support.
- [Run the People subscription example](../../examples/people/subscriptions.md#subscriptions-over-http)
  for tenant-scoped setup checks, event loaders, and cleanup guards.
- [HTTP and SSE transport](../reference/http.md) for framing, heartbeats, and
  per-event budgets.
