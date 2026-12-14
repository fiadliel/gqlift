# Accept only registered operations

Restrict your HTTP server to operations compiled from `operations.graphql`.
This fits clients whose queries you control.

Start from [Compile an operation](../tutorials/compiled-operations.md). Run
commands from that lesson's `hello-api` directory.

## Configure the resolver

1. Stop the server.
2. In `src/main.rs`, change `.runtime_documents(true)` to
   `.runtime_documents(false)` on the resolver builder. The tutorial enabled
   runtime documents explicitly; new resolvers default to `false`.

   This disables runtime document preparation on this resolver instance. It
   keeps interpretation available to `examples/cli.rs` and remains restrictive
   even when another dependency enables the `interpreter` feature.

3. To allow clients to select registered operations by name, add this layer to
   the router returned by `gqlift_axum::router(Api, resolver)`:

   <!-- snippet: registered-layer -->
   ```rust
   # let router = axum::Router::<()>::new()
   .layer(axum::Extension(
       gqlift_axum::RouteOptions::builder()
           .allow_registered_names(true)
           .build(),
   ))
   # ;
   ```

   `operationName` without `query` is a Gqlift extension to GraphQL-over-HTTP,
   disabled by default. Enable it only for clients that use that extension.

4. Restart the server:

   ```sh
   cargo run -p hello-api
   ```

5. Send a registered-name request:

   ```sh
   curl --silent --show-error http://127.0.0.1:3000/graphql \
     -H 'Content-Type: application/json' \
     -H 'Accept: application/graphql-response+json' \
     --data '{"operationName":"Greet","variables":{"name":"Ada"}}'
   ```

   ```json
   {"data":{"greeting":"Hello, Ada!"}}
   ```

6. Send an unregistered document to check that it is rejected:

   ```sh
   curl --include http://127.0.0.1:3000/graphql \
     -H 'Content-Type: application/json' \
     -H 'Accept: application/graphql-response+json' \
     --data '{"query":"{ greeting(name: \"Ada\") }"}'
   ```

   The response uses HTTP 422 and `errors[0].extensions.code` is
   `documents_disabled`.

Names are case-sensitive: use `Greet`, the GraphQL name, rather than `greet`,
its Rust module name.

## Choose operations for each route

If the same build includes REST endpoints, MCP tools or internal operations,
select the compiled operations that clients can use on each GraphQL route.
For example, expose only `Greet` on a public route and keep the full registry
for an internal route.

```rust
use hello_api::schema;
use gqlift_server::Resolver;

let public = Resolver::<schema::Definition>::builder()
    .registered_operations([schema::operations::greet::OPERATION])
    .build()?;
let internal = Resolver::<schema::Definition>::builder().build()?;
# let request = gqlift_server::OperationRequest::Registered { name: "Greet" };
# assert!(public.resolve(request).is_ok());
# assert!(internal.resolve(request).is_ok());
# Ok::<(), gqlift_server::Error>(())
```

Pass the appropriate resolver to each HTTP, SSE or WebSocket handler. Each
resolver has its own registry and cache. Use `.registered_operations([])`
to register nothing. REST endpoint and MCP tool registration remain independent.

Leave runtime documents disabled to enforce the list. With
`.runtime_documents(true)`, excluded documents can still run through the
interpreter, subject to runtime subscription policy. Keep field authorization
in place wherever clients can submit arbitrary queries.

## Use clients that send query documents

Without an interpreter, a request can still supply `query` if its text exactly
matches the registered operation's `document()`. Whitespace and comments must
match, and any `operationName` must identify that operation. Sending the entire
source `operations.graphql` file isn't a substitute for the individual document.

Obtain that text in Rust through the generated registry:

<!-- snippet: registered-document -->
```rust
# use hello_api::schema;
use gqlift::operation::Registered;

let operation = schema::registered::Operation::by_name("Greet").unwrap();
let document = operation.document();
# let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
#     .build().unwrap();
# let resolved = resolver.resolve(gqlift_server::OperationRequest::Document {
#     text: document, name: None,
# }).unwrap();
# std::assert_matches!(resolved, gqlift_server::Resolved::Registered(_));
```

If you require query documents on the route, leave `.allow_registered_names(true)`
off the `RouteOptions` builder. Other route settings still apply.
That preserves the adapter's default request policy.

If a client receives `documents_disabled`, [check the query text and resolver settings](troubleshooting.md#the-server-returns-documents_disabled).

Register a new operation by adding a named operation to `operations.graphql`
and rebuilding. See [Registered and runtime operations](../explanation/operations-and-caching.md)
for document matching and plan caching.
