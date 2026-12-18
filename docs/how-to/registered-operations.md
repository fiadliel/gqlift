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

3. Add `.export_document_manifest("documents.json")` to the compiler builder
   in `build.rs`. To require Trusted Documents, add this layer to the router
   returned by `gqlift_axum::router(Api, resolver)`.

   <!-- snippet: registered-layer -->
   ```rust
   # let router = axum::Router::<()>::new()
   .layer(axum::Extension(
       gqlift_axum::RouteOptions::builder()
           .document_policy(gqlift_axum::DocumentPolicy::TrustedOnly)
           .build(),
   ))
   # ;
   ```

   The default `Standard` policy accepts either `query` or `documentId`.
   `TrustedOnly` rejects query text even if runtime interpretation is enabled.

4. Restart the server:

   ```sh
   cargo run -p hello-api
   ```

5. Send the persisted ID exported for the tutorial’s `Greet` operation.

   ```sh
   curl --silent --show-error http://127.0.0.1:3000/graphql \
     -H 'Content-Type: application/json' \
     -H 'Accept: application/graphql-response+json' \
     --data '{"documentId":"sha256:e02b0a4b86a62ca4843bb7d55e17da7b8476ab00341dcf0637edded04252f9d4","variables":{"name":"Ada"}}'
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
   `invalid_request`. An unknown ID returns a single `unknown_document` error.
   An optional `operationName` must match the operation identified by the ID.

## Import or export a manifest

The manifest is a JSON object mapping unique IDs to GraphQL source strings.
Use `.document_manifest("client.json")` on the compiler builder to import one.
Each entry must contain one named operation and all its reachable fragments.

```json
{"greet-v1":"query Greet($name: String!) { greeting(name: $name) }"}
```

Send `{"documentId":"greet-v1","variables":{"name":"Ada"}}` for that entry.
Choose a new ID whenever the source changes. Custom IDs are nonempty strings
without a colon or use an application prefix such as `x-app:42`. Gqlift requires
both the name after `x-` and the payload after the first colon to be nonempty. The compiler
verifies `sha256:` IDs against the exact UTF-8 bytes of each imported source,
including whitespace. Other prefixes are reserved.

You can combine imports with `.operations(...)` if operation names are unique.
For rolling deployments, give overlapping versions distinct operation names
such as `GetPerson` and `GetPersonV2`. Shared fragments must have identical
definitions. Export preserves imported IDs and source text. For local operations
the compiler exports the canonical single-operation document with reachable
fragments and hashes those exported bytes using SHA-256, with a `sha256:`
prefix and lowercase hex digits. Relative export paths use Cargo's `OUT_DIR`.
Read the ID in Rust with `Registered::document_id()`.

## Choose operations for each route

The exported manifest includes every compiled operation, including all imported
entries. Calling `.registered_operations(...)` restricts a resolver at runtime.
An ID excluded from that resolver returns `unknown_document` even if it appears
in the manifest. Give clients only the entries their route accepts.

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
# use gqlift::operation::Registered;
# let request = gqlift_server::OperationRequest {
#     document: gqlift_server::Document::Id(schema::operations::greet::OPERATION.document_id()),
#     operation_name: None,
# };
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

Under `Standard` without an interpreter, a request can still supply `query` if its text exactly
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
# let resolved = resolver.resolve(gqlift_server::OperationRequest {
#     document: gqlift_server::Document::Text(document), operation_name: None,
# }).unwrap();
# std::assert_matches!(resolved, gqlift_server::Resolved::Registered(_));
```

If a client receives `documents_disabled`, [check the query text and resolver settings](troubleshooting.md#the-server-returns-documents_disabled).

Register a new operation by adding a named operation to `operations.graphql`
and rebuilding. See [Registered and runtime operations](../explanation/operations-and-caching.md)
for document matching and plan caching.
