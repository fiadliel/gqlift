# Compile an operation

Run the greeting query through a generated Rust function. You will move the
query into a GraphQL file, validate it at build time, and compare its response
with the runtime query from the first lesson.

## Before you begin

Complete [Serve your API over HTTP](serve-graphql.md) and stop the server. Use
the same `hello-api` crate and run all commands from its directory.

Keep the schema, resolver implementation, and HTTP server unchanged.

## 1. Save the operation

When you know a query in advance, Gqlift can validate it at build time and
generate a direct Rust entry point that runs without runtime GraphQL parsing.

Create `operations.graphql` in the crate root:

<!-- snippet: operations -->
```graphql
query Greet($name: String! = "World") {
  greeting(name: $name)
}
```

## 2. Include the operation in the build

Replace `build.rs` with the following code, which adds
`.operations("operations.graphql")` after `.schema("schema.graphql")`:

<!-- snippet: registered-build -->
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

## 3. Call the generated entry point

The compiler generates `schema::operations::greet` from the operation named
`Greet`. Its `run` function takes the API, context, and variables directly;
you no longer need to prepare a query string before execution.

Create `examples/static.rs`:

<!-- snippet: static-main -->
```rust
use gqlift::ResolverContext;
use hello_api::{Api, schema::operations::greet};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let variables = serde_json::json!({"name": "Ada"});
    let context: ResolverContext = ResolverContext::default();
    let response = futures::executor::block_on(greet::run(
        &Api,
        &context,
        &variables,
    ))?;
    assert_eq!(
        std::str::from_utf8(&response.body)?,
        r#"{"data":{"greeting":"Hello, Ada!"}}"#,
    );
    println!("{}", std::str::from_utf8(&response.body)?);
    Ok(())
}
```

## 4. Compare the results

Run the compiled operation:

```sh
cargo run -p hello-api --example static
```

Expected output:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

Both `dynamic::run` and `greet::run` invoke the same `resolve_greeting` method
on `Api`.

Run the runtime query again:

```sh
cargo run -p hello-api --example cli
```

Both commands print the same JSON response. A mistake in `operations.graphql`,
such as selecting an unknown field, is now reported during the Cargo build.

## Next steps

Continue with [Return domain models](domain-models.md) to return objects and
resolve their nested fields.

To restrict your HTTP endpoint to compiled operations, follow
[Accept only registered operations](../how-to/registered-operations.md).
For the relationship between the execution paths, read
[Registered and runtime operations](../explanation/operations-and-caching.md).
