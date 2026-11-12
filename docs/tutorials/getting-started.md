# Run your first GraphQL query

Create a GraphQL application in Rust from an empty directory. You will define a
schema, generate typed resolver contracts, and run a query from a CLI. By the
end, your resolver will return a greeting using a name supplied in variables.

## Before you begin

Install Rust 1.100 or later and Git. You need basic familiarity with Rust,
Cargo, and async functions. Use a POSIX shell such as Bash or Zsh.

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

Cargo runs `build.rs` before compiling your crate. `Compiler` validates
`schema.graphql`, writes generated Rust bindings to `OUT_DIR/schema.rs`, and
tracks file changes. Setting `.runtime_dispatch(true)` emits the dispatch table
needed to execute runtime query strings. If compilation fails,
`compile_or_exit()` prints a diagnostic report and exits with status 1.

Create `build.rs` beside `Cargo.toml`:

<!-- snippet: cli-build -->
```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("schema.graphql")
        .build()
        .compile_or_exit();
}
```

## 4. Implement the resolver

A resolver supplies the value of a GraphQL field. You implement the generated
contracts on your `Api` type:

- `gqlift::include_schema!()` brings the generated bindings into `pub mod schema`.
- `schema::Schema` binds your `Api` type to per-request data (`Request`) and
  loaders (`Loaders`). Both are `()` here: this greeting needs neither request
  data nor loaders. You can also read a backend directly from a resolver.
- `schema::objects::Query` requires one async method per field on `Query`.
  The generated field context, `cx`, provides arguments through `cx.args`.
  `cx.args.name` is already validated as `&str`. The return type, `Cow<'a, str>`,
  lets you return borrowed text or an owned string; use `Cow::Owned` for the
  greeting you construct here.

Replace `src/lib.rs` with the following code:

<!-- snippet: library -->
```rust
use std::borrow::Cow;

pub mod schema {
    gqlift::include_schema!();
}

pub struct Api;

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::objects::Query for Api {
    async fn resolve_greeting<'a>(
        &'a self,
        cx: schema::objects::query::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Owned(format!("Hello, {}!", cx.args.name)))
    }
}
```

## 5. Run a query from a CLI

Next, run the resolver without a network server. `ResolverContext` holds the
request data and loaders; its default value supplies `()` for both here.
The interpreter's `prepare` method validates a query and selects its named
operation. `dynamic::run` executes the prepared operation with the supplied
variables and context. `block_on` runs that async work from a synchronous `main`.

The query declares a `$name` variable with a default of `"World"`. The JSON
variables object supplies a value separately from the query text.

Create the `examples` directory:

```sh
mkdir examples
```

Create `examples/cli.rs`:

<!-- snippet: cli-main -->
```rust
use gqlift::ResolverContext;
use hello_api::{Api, schema::dynamic};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let interpreter = gqlift::interpreter::Schema::new(&dynamic::SCHEMA)?;
    let plan = interpreter.prepare(
        "query Greet($name: String! = \"World\") { greeting(name: $name) }",
        Some("Greet"),
    )?;
    let variables = serde_json::json!({"name": "Ada"});
    let context: ResolverContext = ResolverContext::default();
    let response = futures::executor::block_on(dynamic::run(
        &Api,
        &context,
        &plan,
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

Run the CLI:

```sh
cargo run -p hello-api --example cli
```

The command prints:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

Change `variables` to `serde_json::json!({})` and the assertion's expected
greeting to `"Hello, World!"`, then rerun the CLI. The operation's default
`"World"` applies. The response is:

```json
{"data":{"greeting":"Hello, World!"}}
```

Restore the variables and assertion to `Ada` before continuing.

## Next steps

You have defined a schema, implemented its generated resolver contract, and
executed a query with variables.

Continue with [Serve your API over HTTP](serve-graphql.md) to send the same query
from an HTTP client. Keep this crate; the next lessons build on it.
