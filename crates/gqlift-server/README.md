# gqlift-server

Select an incoming operation, then execute it against a generated schema.
This crate handles compiled-operation lookup, optional runtime preparation,
and HTTP, SSE, and WebSocket protocol helpers.

Use it to build a transport adapter or embed request handling. For Axum,
start with [gqlift-axum](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-axum/README.md). Your application supplies the
listener and async runtime.

## Add the dependency

Use Rust 1.100 or later. If `gqlift-server` is not already in your application's
`Cargo.toml`, add it under `[dependencies]`. Keep any features you already use:

```toml
[dependencies]
gqlift-server = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

You also need an API with generated bindings and resolver implementations. The
following example continues from [Compile an operation](https://github.com/fiadliel/gqlift/blob/main/docs/tutorials/compiled-operations.md),
using that lesson's `hello_api::{Api, schema}`, `Greet` operation, `futures`, and
`serde_json` dependencies.

## Resolve and execute an operation

Create `examples/resolve.rs` in `hello-api`:

```rust
use gqlift::ResolverContext;
use gqlift::operation::Registered;
use gqlift_server::{Document, OperationRequest, Resolver};
use hello_api::{Api, schema};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let resolver = Resolver::<schema::Definition>::builder().build()?;
    let operation = resolver.resolve(OperationRequest {
        document: Document::Id(schema::operations::greet::OPERATION.document_id()),
        operation_name: None,
    })?;
    let context = ResolverContext::empty();
    let variables = serde_json::json!({"name": "Ada"});
    let response = futures::executor::block_on(operation.run(&Api, &context, &variables))?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&response.body)?,
        serde_json::json!({"data":{"greeting":"Hello, Ada!"}}),
    );
    println!("{}", response.body_str()?);
    Ok(())
}
```

From `hello-api`, run `cargo run --example resolve`. It prints:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

`Resolver<schema::Definition>` selects an operation. The returned `Resolved`
value binds variables, calls your resolvers, and writes JSON into your buffer.
Share the resolver across requests; construct request data and loaders for each
execution. If you already know which operation to call in Rust, you can call
its generated `run` function directly instead.

## Choose which operations to accept

| Input | Requirements |
| --- | --- |
| A persisted document ID | `Document::Id(id)` selects a compiled operation directly. |
| An exact registered document | `Document::Text(text)` and any supplied operation name must match the registered operation. |
| Arbitrary query text or formatting variants | Enable the `interpreter` Cargo feature and set `.runtime_documents(true)`; code generation infers dispatch. |
| An unregistered subscription | Also set `.runtime_subscriptions(true)` on the resolver. |

Runtime documents and subscriptions both default to off, regardless of Cargo
feature unification. Enabling the interpreter in another dependency does not
change which operations a default resolver accepts.

HTTP, SSE and WebSocket requests accept either `query` or `documentId`.
Use `DocumentPolicy::TrustedOnly` to require IDs. An optional `operationName`
must match the identified operation.

With runtime documents enabled, the resolver caches successful preparation
results (1,024 entries by default). It binds variables again on every execution;
the cache contains no identities, loader caches, or response data. See
[Registered and runtime operations](https://github.com/fiadliel/gqlift/blob/main/docs/explanation/operations-and-caching.md)
for matching, caching, and configuration choices.

## Build a transport adapter

| API | Responsibility |
| --- | --- |
| `http::Request` | Decode a GraphQL JSON envelope and provide borrowed variables. |
| `http::get_envelope` | Decode GET query parameters. |
| `http::MediaType` | Negotiate response formats and encode request errors. |
| `Resolved::run` | Return owned GraphQL bytes and execution metadata. |
| `Resolved::run_into` | Append GraphQL bytes to a supplied buffer and return execution metadata. |
| `Resolved::subscribe` | Execute a subscription with resources supplied for setup and each event. |
| `sse`, `ws`, `streaming` | Validate streaming requests, manage protocol messages, and encode public errors. |

Your adapter supplies body and method limits, authentication, execution budgets,
timeouts, and response transport. Execution metadata determines HTTP status
without parsing the response body. The
[Axum adapter source](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-axum/src/lib.rs) demonstrates this integration.

## Learn more

- [Operation resolution and HTTP policy](https://github.com/fiadliel/gqlift/blob/main/docs/reference/server.md): exact
  matching, normalization, cache lifetime, input borrowing, and streaming execution.
- [HTTP transport reference](https://github.com/fiadliel/gqlift/blob/main/docs/reference/http.md): configuration,
  status codes, limits, cache headers, and streaming protocols.
- [People server example](https://github.com/fiadliel/gqlift/blob/main/examples/people/http.md#start-the-server).
