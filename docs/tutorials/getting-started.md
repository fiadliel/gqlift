# Run your first GraphQL query

Build a small API that greets someone by name. You'll write a GraphQL schema,
implement one Rust resolver, and run it from a CLI.

## Before you begin

You'll need:

- Rust 1.100 or later and Git.
- Basic familiarity with Rust, Cargo, and async functions.
- A POSIX shell, such as Bash or Zsh.

This tutorial uses Git dependencies from Gqlift's `main` branch, so you don't
need a local Gqlift checkout or a database.

## 1. Create the crate

From the directory where you keep your projects, create a library crate:

```sh
cargo new hello-api --lib
cd hello-api
```

Using `--lib` lets a CLI example and an HTTP server binary share the same schema
and resolvers. Run the remaining Cargo commands from `hello-api`.

Replace `Cargo.toml` with the following manifest:

<!-- snippet: cli-manifest -->
```toml
[package]
name = "hello-api"
version = "0.1.0"
edition = "2024"
rust-version = "1.100"
publish = false

[dependencies]
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["interpreter"] }
futures = "0.3"
serde_json = "1"
snafu = "0.9"

[build-dependencies]
gqlift-build = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

## 2. Define the schema

`Query` is the root type for read operations. Add a `greeting` field that requires
a non-null `name` string and returns a non-null string. The `!` suffix marks a
type as non-null.

Create `schema.graphql` in the crate root:

<!-- snippet: schema -->
```graphql
type Query {
  greeting(name: String!): String!
}
```

## 3. Generate resolver contracts

Cargo runs `build.rs` to check your schema and generate Rust bindings.
The `interpreter` feature from step 1 also tells the build script to generate
support for runtime queries.

Create `build.rs` beside `Cargo.toml`:

<!-- snippet: cli-build -->
```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .build()
        .compile_or_exit();
}
```

## 4. Implement the resolver

A resolver supplies the value of a GraphQL field. You implement the generated
contracts on your `Api` type:

- `gqlift::include_schema!()` brings the generated bindings into `pub mod schema`.
- `schema::Schema` is the application binding trait. Implement it on `Api` to
  set the Rust types for request data and loaders. Both are `()` because this
  greeting doesn't need them.
- Gqlift implements `schema::Models` automatically here because the only
  object is the query root. You'll [bind models](domain-models.md#3-bind-the-models-and-resolve-fields)
  when a field returns an object such as `Person`.
- `query::Resolvers` requires an async resolver for each query field.
- `cx.args.name` is the validated name, passed as `&str`.
- String fields return `Cow<'_, str>`, which holds borrowed or owned text.
  `.into()` converts the `String` from `format!` to an owned `Cow`.

Replace `src/lib.rs` with the following code:

<!-- snippet: library -->
```rust
use std::borrow::Cow;
use schema::objects::query;

pub mod schema {
    gqlift::include_schema!();
}

pub struct Api;

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl query::Resolvers for Api {
    async fn resolve_greeting(
        &self,
        cx: query::context::Greeting<'_, Self>,
    ) -> gqlift::Result<Cow<'_, str>> {
        Ok(format!("Hello, {}!", cx.args.name).into())
    }
}
```

## 5. Run a query from a CLI

You can run a resolver without a server. `Interpreter` reads
`dynamic::METADATA`, the generated data describing your GraphQL types and fields.
Its `prepare` method validates query text and produces a plan for `dynamic::run`
to execute with your API and variables.

The CLI also uses:

- `ResolverContext::empty()` for the empty request data and loaders.
- `block_on` to run the async work from `main`.
- Snafu's `Whatever` and `whatever_context` to describe failed steps, with
  `#[snafu::report]` printing the full error chain.

The query declares a `$name` variable with a default of `"World"`. The JSON
variables object supplies a value separately from the query text.

Create the `examples` directory:

```sh
mkdir examples
```

Create `examples/cli.rs`:

<!-- snippet: cli-main -->
```rust
use gqlift::{ResolverContext, interpreter::Interpreter};
use hello_api::{Api, schema::dynamic};
use snafu::{ResultExt, Whatever};

#[snafu::report]
fn main() -> Result<(), Whatever> {
    let interpreter = Interpreter::new(&dynamic::METADATA)
        .whatever_context("Could not initialize the GraphQL interpreter")?;
    let plan = interpreter
        .prepare(
            "query Greet($name: String! = \"World\") { greeting(name: $name) }",
            Some("Greet"),
        )
        .whatever_context("Could not prepare query")?;
    let variables = serde_json::json!({"name": "Ada"});
    let context = ResolverContext::empty();
    let response = futures::executor::block_on(dynamic::run(&Api, &context, &plan, &variables))
        .whatever_context("Could not run query")?;
    println!("{}", response.body_str().whatever_context("Could not read the response body")?);
    Ok(())
}
```

Run the CLI:

```sh
cargo run -p hello-api --example cli
```

The command prints:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

Change `variables` to `serde_json::json!({})`, then rerun the CLI. The
operation's default `"World"` applies. The response is:

```json
{"data":{"greeting":"Hello, World!"}}
```

Restore `variables` to `serde_json::json!({"name": "Ada"})` before continuing.

## Next steps

Continue with [Serve your API over HTTP](serve-graphql.md) to send the same query
from an HTTP client. Keep this crate; the next lessons build on it.
