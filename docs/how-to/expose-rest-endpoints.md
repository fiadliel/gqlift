# Expose compiled operations as REST endpoints

Serve compiled operations as fixed HTTP endpoints and generate their OpenAPI
document from the same declarations. You can reuse the resolvers from a
GraphQL API.

This example stores one person in memory. It provides `GET` and `PATCH` routes
at `/people/{id}`, a subscription at `/people/{id}/events`, and an OpenAPI
document at `/openapi.json`.

## Before you begin

Start with a Rust application crate named `hello_api`. If your crate has a
different name, replace `hello_api` in the `src/main.rs` import. Add these
dependencies to `Cargo.toml`:

```toml
[dependencies]
axum = "0.8"
snafu = "0.9"
futures = "0.3"
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
gqlift-openapi = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["openapi", "sse"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread", "net", "sync"] }

[build-dependencies]
gqlift-build = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

Run the following commands from your application directory.

## 1. Declare the schema and operations

Set `schema.graphql` to:

<!-- snippet: rest-schema -->
```graphql
type Query {
  person(id: ID!): Person
}

type Mutation {
  patchPerson(id: ID!, name: String!): Person
}

type Subscription {
  personUpdated(id: ID!): Person!
}

type Person {
  id: ID!
  name: String!
}
```

Set `operations.graphql` to:

<!-- snippet: rest-operations -->
```graphql
query GetPerson($id: ID!) {
  person(id: $id) { id name }
}

mutation PatchPerson($id: ID!, $name: String!) {
  patchPerson(id: $id, name: $name) { id name }
}

subscription PersonUpdated($id: ID!) {
  personUpdated(id: $id) { id name }
}
```

To share a response shape across endpoints, select it through a
[named fragment](../reference/openapi.md#object-response-components-and-named-fragments).
The fragment name gives the shared shape a unique, readable name in OpenAPI
and generated clients.

## 2. Declare endpoints in `build.rs`

Set `build.rs` to the code below. Each declaration names a generated endpoint
constructor:

- `{id}` binds `$id` from the URL path.
- The unbound `$name` in `PatchPerson` becomes a JSON body property.
- `.projection(...)` returns one root value without a GraphQL envelope.

<!-- snippet: rest-build -->
```rust,no_run
use gqlift_build::{
    Compiler,
    endpoints::{Endpoint, Method, Response, StreamFormat},
};

fn main() {
    Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .endpoints(vec![
            Endpoint::builder()
                .operation("GetPerson")
                .name("by_id")
                .method(Method::Get)
                .path("/people/{id}")
                .projection("person")
                .build(),
            Endpoint::builder()
                .operation("PatchPerson")
                .name("patch")
                .method(Method::Patch)
                .path("/people/{id}")
                .projection("patchPerson")
                .build(),
            Endpoint::builder()
                .operation("PersonUpdated")
                .name("stream")
                .method(Method::Get)
                .path("/people/{id}/events")
                .projection("personUpdated")
                .responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
                .build(),
        ])
        .build()
        .compile_or_exit();
}
```

The compiler validates methods, path placeholders, bindings, and root
projections. `compile_or_exit()` prints a readable report and exits on failure.
`.projection("person")` makes the selected root field the JSON body, without a
`{"data": ...}` wrapper. For subscriptions, projection applies to each event.

### Read a request header

To let clients omit the person's name, replace the `GetPerson` operation with
this version. The default keeps the original response when the header is absent.

```graphql
query GetPerson($id: ID!, $includeName: Boolean! = true) {
  person(id: $id) { id name @include(if: $includeName) }
}
```

Import `gqlift_build::endpoints::Binding` and add this call before `.build()`
on the `GetPerson` endpoint.

```rust
# use gqlift_build::endpoints::{Binding, Endpoint, Method};
# let endpoint = Endpoint::builder()
# .operation("GetPerson").name("by_id").method(Method::Get).path("/people/{id}")
.bindings(vec![Binding::header("X-Include-Name").variable("includeName")])
# .build();
# assert_eq!(endpoint.bindings[0].variable, "includeName");
```

A request to `GET /people/1` with `X-Include-Name: false` now returns only
the person's ID. Axum reads the header, OpenAPI describes it as an optional
boolean, and the response includes `X-Include-Name` in `Vary` whether or not
the client sent it. See [request header bindings](../reference/openapi.md#request-header-bindings)
for supported values and direct execution.

### Bind an entire body or return an empty response

If a mutation takes `$id: ID!` and `$input: PatchPersonInput!`, use
`.path("/people/{id}").bindings(vec![Binding::body_root("input")])`
to accept `{"name":"Ada"}` directly. See
[Whole request body](../reference/openapi.md#whole-request-body) for defaults
and validation.

For a nullable lookup such as `author(id: ID!): Author`, add these calls to
the endpoint builder before `.build()` to return an empty 404 when no author
matches.

```rust
# use gqlift_build::endpoints::{Endpoint, Method, Response};
# let endpoint = Endpoint::builder()
# .operation("GetAuthor").name("by_id").method(Method::Get).path("/authors/{id}")
.projection("author")
.on_null(Response::empty(404).description("Author not found"))
# .build();
# assert_eq!(endpoint.on_null.unwrap().status, 404);
```

OpenAPI documents the 404 separately and excludes null from the success
schema. The description appears in OpenAPI. The HTTP response has no body.
Resolver errors still follow the normal error path. Omit `.on_null(...)` to
return JSON `null` on a successful lookup with no match.

For finite responses, `GET` and `HEAD` require a query, `PUT`, `PATCH`, and
`DELETE` require a mutation, and `POST` allows either. Streaming responses
require a subscription.

## 3. Implement the resolvers

Set `src/lib.rs` to:

<!-- snippet: rest-library -->
```rust,no_run
use std::sync::Mutex;

use futures::stream;
use gqlift::subscription::{Source, SourceEvent};
use tokio::sync::broadcast;
use schema::objects::{mutation, person, query, subscription};

pub mod schema {
    gqlift::include_schema!();
}

#[derive(Clone)]
pub struct Person {
    id: String,
    name: String,
}

pub struct Api {
    person: Mutex<Person>,
    updates: broadcast::Sender<Person>,
}

impl Default for Api {
    fn default() -> Self {
        let (updates, _) = broadcast::channel(16);
        Self {
            person: Mutex::new(Person { id: "1".into(), name: "Ada".into() }),
            updates,
        }
    }
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
    type ModelPerson = Person;
}

impl person::Resolvers for Api {
    person::fields!(id, name);
}

impl query::Resolvers for Api {
    async fn resolve_person<'a>(
        &'a self,
        cx: query::context::Person<'a, Self>,
    ) -> gqlift::Result<Option<Person>> {
        let person = self.person.lock().unwrap();
        Ok((person.id == cx.args.id).then(|| person.clone()))
    }
}

impl mutation::Resolvers for Api {
    async fn resolve_patch_person<'a>(
        &'a self,
        cx: mutation::context::PatchPerson<'a, Self>,
    ) -> gqlift::Result<Option<Person>> {
        let mut person = self.person.lock().unwrap();
        if person.id != cx.args.id {
            return Ok(None);
        }
        person.name = cx.args.name.to_owned();
        let updated = person.clone();
        // A send error means that no subscribers are connected.
        let _ = self.updates.send(updated.clone());
        Ok(Some(updated))
    }
}

impl subscription::Resolvers for Api {
    async fn subscribe_person_updated<'a>(
        &'a self,
        cx: subscription::context::PersonUpdated<'a, Self>,
        _setup_loaders: &Self::Loaders,
    ) -> gqlift::Result<Source<'a, Person>> {
        let receiver = self.updates.subscribe();
        let id = cx.args.id.to_owned();
        Ok(Box::pin(stream::unfold(
            (receiver, id),
            |(mut receiver, id)| async move {
                loop {
                    let event = match receiver.recv().await {
                        Ok(person) if person.id == id => SourceEvent::Event(Ok(person)),
                        Ok(_) => continue,
                        Err(broadcast::error::RecvError::Closed) => return None,
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            SourceEvent::Failed(gqlift::ResolverError::new(
                                "The subscriber could not keep up with updates.",
                                "subscription_lagged",
                            ))
                        }
                    };
                    return Some((event, (receiver, id)));
                }
            },
        )))
    }
}
```

If your GraphQL route requires sign-in, [protect the REST routes with the
same middleware](authenticate-requests.md#protect-graphql-rest-and-mcp-routes-together).
Read the verified caller from `parts.extensions` in the context factory.
OpenAPI security requirements describe the credentials clients need.
Your application checks them.

This example uses `()` for request state and loaders. In your application,
return fresh request state and loaders from each context factory. Subscription
factories run for setup and for each event. See
[Serve GraphQL subscriptions over SSE](serve-subscriptions.md) for source
lifetimes and setup checks.

A missing person returns JSON `null` from the finite endpoints. The subscription
waits for future updates to the requested ID; it doesn't send an initial value
or replay earlier updates.

## 4. Mount routes and serve the OpenAPI document

Set `src/main.rs` to the following code. `EndpointHandler` borrows the shared
API from Axum state and creates a request context for each finite request.
The streaming handler uses an asynchronous resource factory instead.

<!-- snippet: rest-server -->
```rust,no_run
use std::{convert::Infallible, sync::Arc};

use axum::{Extension, Router, extract::State, http::request::Parts, response::IntoResponse};
use gqlift::ResolverContext;
use gqlift_axum::{EndpointHandler, EndpointRequest, EndpointRouter, RouteOptions};
use gqlift_openapi::{Document, Endpoint};
use snafu::{ResultExt, WhateverLocal};
use hello_api::{Api, schema};

fn rest_routes(api: Arc<Api>) -> Result<Router, Box<dyn std::error::Error>> {
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_api: &Arc<Api>, _parts: &Parts| {
            Ok::<_, Infallible>(ResolverContext::new((), ()))
        },
    );
    let mut routes = EndpointRouter::builder()
        .document(Document::new("People API", "1.0.0"))
        .options(RouteOptions::default())
        .build()?;
    routes
        .route_with(schema::operations::get_person::endpoints::by_id()?, &handler)
        .call()?;
    routes
        .route_with(schema::operations::patch_person::endpoints::patch()?, &handler)
        .call()?;
    routes
        .route(schema::operations::person_updated::endpoints::stream()?, person_events)
        .call()?;
    Ok(routes.into_router()?.with_state(api))
}

async fn person_events(
    State(api): State<Arc<Api>>,
    Extension(endpoint): Extension<Arc<Endpoint<schema::operations::person_updated::Op>>>,
    request: EndpointRequest,
) -> impl IntoResponse {
    request
        .execute_stream(endpoint, api, || async { Ok(((), ())) })
        .await
}

#[snafu::report]
#[tokio::main]
async fn main() -> Result<(), WhateverLocal> {
    let router = rest_routes(Arc::new(Api::default()))
        .whatever_context("Could not register REST endpoints")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .whatever_context("Could not bind the HTTP listener")?;
    axum::serve(listener, router)
        .await
        .whatever_context("The HTTP server failed")?;
    Ok(())
}
```

Call `.call()?` for each route registration. `into_router()?` also serves
`/openapi.json`, using the mounted routes' declarations.

This example keeps the default error policy. To change it, set
`.endpoint_errors(...)` on `RouteOptions::builder()`.

For creation endpoints, see [Location headers](../reference/openapi.md#created-resources-and-location-headers).
A declared template can fill the header from the returned object.

For asynchronous setup or work after execution, such as a transaction commit,
use `.route(...)` with a custom Axum handler and `EndpointRequest`. Use
`.route_with(...)` for finite responses with synchronous context setup.

## 5. Verify the endpoints and OpenAPI document

Start the server and leave its terminal open:

```sh
cargo run
```

In another terminal, read the person:

```sh
curl --silent --show-error http://127.0.0.1:3000/people/1
```

The response is:

```json
{"id":"1","name":"Ada"}
```

Update the name, then repeat the `GET` request to verify the change:

```sh
curl --silent --show-error --request PATCH http://127.0.0.1:3000/people/1 \
  -H 'Content-Type: application/json' --data '{"name":"Grace"}'
curl --silent --show-error http://127.0.0.1:3000/people/1
```

Both responses contain:

```json
{"id":"1","name":"Grace"}
```

Fetch the generated document:

```sh
curl --silent --show-error http://127.0.0.1:3000/openapi.json
```

Verify that `paths` contains `get` and `patch` under `/people/{id}` and `get`
under `/people/{id}/events`. Because this example registers a streaming endpoint,
the document uses OpenAPI `3.2.0` and describes SSE events with `itemSchema`.
Documents with only finite endpoints use OpenAPI `3.1.0`.

Malformed JSON returns `400`. Well-formed inputs that fail required-field,
type, enum, or other schema validation return `422`. See
[Default error status codes](../reference/openapi.md#default-error-status-codes)
for the complete mapping.

## Stream a subscription over SSE

With the server running, open a third terminal and connect to the subscription:

```sh
curl --no-buffer --silent --show-error \
  -H 'Accept: text/event-stream' \
  http://127.0.0.1:3000/people/1/events
```

Leave the connection open. In your second terminal, repeat the `PATCH` request.
The subscription receives the projected person without a GraphQL envelope:

```text
event: next
data: {"id":"1","name":"Grace"}
```

After setup, a failure sends a terminal `event: problem` with RFC 9457 Problem
Details. Normal completion sends `event: complete` with `data: null`. This
broadcast source stays open until you disconnect or stop the server. Press
**Ctrl+C** in the client and server terminals when you finish.

For browser clients, this `GET` route works with `EventSource`. Close the
`EventSource` on `problem` or `complete` to prevent automatic reconnection.

## Related guides

- [Document endpoint security from schema directives](document-endpoint-security.md)
  shows how to map a permission to an OAuth scope.
- [Serving GraphQL and REST from one schema](../explanation/graphql-and-rest.md)
  explains HTTP coercion and streaming semantics.
- [Fixed-operation contracts and OpenAPI](../reference/openapi.md) describes
  parameter bindings, conditional `GET`/ETags, streaming contracts, and error
  policies.
- [Transact compound mutations](transact-mutations.md) shows a custom handler
  that commits a transaction after execution.
