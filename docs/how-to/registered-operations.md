# Accept only registered operations

Complete [Compile an operation](../tutorials/compiled-operations.md), then
configure that tutorial's HTTP server to execute only operations compiled from
`operations.graphql`. Use this when you control client documents and don't need
arbitrary runtime selections. Paths and commands are relative to `hello-api`.

## Configure the resolver

1. Stop the server.
2. In `src/main.rs`, remove `.runtime_documents(true)` from the
   resolver builder. The field initializer becomes:

   <!-- snippet: registered-resolver -->
   ```rust
   # use std::sync::Arc;
   # use gqlift_server::Resolver;
   # use hello_api::schema;
   # struct Application { resolver: Arc<Resolver<schema::Definition>> }
   # fn main() -> Result<(), Box<dyn std::error::Error>> {
   # let app = Application {
   resolver: Arc::new(Resolver::builder().build()?),
   # };
   # std::assert_matches!(app.resolver.resolve(gqlift_server::OperationRequest::Document {
   #     text: "{ greeting(name: \"Ada\") }", name: None,
   # }), Err(gqlift_server::Error::DocumentsDisabled));
   # Ok(())
   # }
   ```

   This disables runtime document preparation on this resolver instance. It
   keeps interpretation available to `examples/cli.rs`; the Cargo feature alone
   doesn't accept runtime queries on the HTTP route.

3. To allow clients to select registered operations by name, add this layer to
   the router before `.with_state(app)`:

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
#     .runtime_documents(true).build().unwrap();
# let resolved = resolver.resolve(gqlift_server::OperationRequest::Document {
#     text: include_str!(concat!(env!("OUT_DIR"), "/operations.graphql")), name: None,
# }).unwrap();
# std::assert_matches!(resolved, gqlift_server::Resolved::Registered(_));
```

If you require query documents on the route, leave `.allow_registered_names(true)`
off the `RouteOptions` builder. Other route settings still apply.
That preserves the adapter's default request policy.

Register a new operation by adding a named operation to `operations.graphql`
and rebuilding. See [Registered and runtime operations](../explanation/operations-and-caching.md)
for document matching and plan caching.
