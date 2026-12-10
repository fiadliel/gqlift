# gqlift

Run GraphQL queries, mutations, and subscriptions in Rust. Gqlift executes
operations against generated resolver contracts and encodes the results as
JSON. Your domain models stay ordinary Rust types.

Use [gqlift-build](../gqlift-build/README.md) to generate the contracts and
[gqlift-axum](../gqlift-axum/README.md) to add HTTP. You can also call operations
directly without a server.

## Get started

Use Rust 1.100 or later. Follow [Run your first GraphQL query](../../docs/tutorials/getting-started.md)
to create an application with a schema, build script, and resolver. Continue
with [Compile an operation](../../docs/tutorials/compiled-operations.md) for a
generated Rust entry point.

Once you have that lesson's `hello-api` crate and `Greet` operation, create
`examples/query.rs`:

```rust
use gqlift::ResolverContext;
use hello_api::{Api, schema::operations::greet};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let context: ResolverContext = ResolverContext::default();
    let variables = serde_json::json!({"name": "Ada"});
    let response = futures::executor::block_on(greet::run(&Api, &context, &variables))?;
    println!("{}", std::str::from_utf8(&response.body)?);
    Ok(())
}
```

Run `cargo run --example query` from `hello-api`. It prints:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

## Choose an execution path

| Path | Use it when… | Setup |
| --- | --- | --- |
| Compiled operation | You know the queries in advance. | Register named operations in `build.rs`. |
| Runtime query text | Clients choose their selections. | Enable `interpreter` and generate `.runtime_dispatch(true)`. Servers also opt in with `.runtime_documents(true)`. |

Both paths use the same resolvers, loaders, and encoder. See
[Registered and runtime operations](../../docs/explanation/operations-and-caching.md)
for the tradeoffs.

## Find your next step

- [Return domain models](../../docs/tutorials/domain-models.md).
- [Batch backend reads](../../docs/how-to/batch-reads.md).
- [Look up generated contracts and Cargo features](../../docs/reference/compiler.md).
- [Understand state and borrowing](../../docs/explanation/state-and-borrowing.md).
