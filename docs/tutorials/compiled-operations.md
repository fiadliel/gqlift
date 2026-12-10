# Compile an operation

Move your greeting query into a file and call it through a generated Rust
function. You'll get the same response, with the query checked during the build,
then supply its variables through a generated Rust type.

## Before you begin

Complete [Serve your API over HTTP](serve-graphql.md) and stop the server. Use
the same `hello-api` crate and run all commands from its directory.

Keep the schema, resolver implementation, and HTTP server unchanged.

## 1. Save the operation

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
use snafu::{ResultExt, Whatever};

#[snafu::report]
fn main() -> Result<(), Whatever> {
    let variables = serde_json::json!({"name": "Ada"});
    let context = ResolverContext::empty();
    let response = futures::executor::block_on(greet::run(&Api, &context, &variables))
        .whatever_context("Could not run query")?;
    let body = std::str::from_utf8(&response.body)
        .whatever_context("Could not decode the response as UTF-8")?;
    println!("{body}");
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

## 5. Supply typed variables

The compiled operation also generates `Variables`, a Rust type for its inputs.
Its builder checks Rust types during compilation. `bind` applies GraphQL defaults
and validates values before execution.

Replace `examples/static.rs` with this version:

<!-- snippet: typed-static-main -->
```rust
use std::io::Write as _;

use gqlift::ResolverContext;
use hello_api::{Api, schema::operations::greet};
use snafu::{ResultExt, Whatever};

#[snafu::report]
fn main() -> Result<(), Whatever> {
    let variables = greet::Variables::builder().name("Ada").build();
    let inputs = greet::bind(variables)
        .whatever_context("Could not bind variables")?;
    let context = ResolverContext::empty();
    let mut storage = greet::Storage::<Api>::default();
    let response = futures::executor::block_on(
        greet::execute(&Api, &context, &inputs, &mut storage),
    );

    for error in response.errors() {
        eprintln!("Resolver error: {}", error.error.message());
    }
    let mut body = Vec::new();
    response.encode_into(&mut body)
        .whatever_context("Could not encode response")?;
    body.push(b'\n');
    std::io::stdout().write_all(&body)
        .whatever_context("Could not print response")?;
    Ok(())
}
```

You can inspect resolver failures through `response.errors()` before encoding.
`encode_into` writes the GraphQL response, including any resolver errors, to your
buffer. Keep the inputs, context, and storage alive until encoding finishes.

Run the same command:

```sh
cargo run -p hello-api --example static
```

It prints the same greeting:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

Remove `.name("Ada")` from the builder and run it again. The operation's
`"World"` default applies, producing `"Hello, World!"`.

If the operation instead declared `$name: String!` without a default,
`greet::Variables::builder().build()` would fail during compilation. The compiler
identifies `name` as the missing member (abridged):

```text
error[E0277]: the member `Unset<…::name>` was not set, but this method requires it to be set
```

Calling `.name("Ada")` before `.build()` supplies that required variable.

## Next steps

Continue with [Return domain models](domain-models.md) to return objects and
resolve their nested fields.

To restrict your HTTP endpoint to compiled operations, follow
[Accept only registered operations](../how-to/registered-operations.md).
For the relationship between the execution paths, read
[Registered and runtime operations](../explanation/operations-and-caching.md).
