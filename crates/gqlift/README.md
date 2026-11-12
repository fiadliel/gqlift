# gqlift

Build a GraphQL API in Rust from a schema written in GraphQL SDL. Define the
fields your API exposes, generate Rust resolver contracts at build time, and
implement them on your API type. Your domain models remain ordinary Rust types.

This crate runs queries, mutations, and subscriptions and encodes their results
as JSON. Pair it with [gqlift-build](../gqlift-build/README.md) to generate the
bindings, and [gqlift-axum](../gqlift-axum/README.md) to serve them over HTTP.
You can also execute operations directly in Rust without an HTTP server.

For a guided first application, start with
[Run your first GraphQL query](../../docs/tutorials/getting-started.md).

## Create a crate

Use Rust 1.100 or later. From the directory where you keep projects, create the
`hello-api` library crate used by the linked CLI lesson:

```sh
cargo new hello-api --lib
cd hello-api
```

Replace `Cargo.toml` with:

<!-- snippet: runtime-manifest -->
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

Both Gqlift crates come from the same Git branch while Gqlift is under
development. The `interpreter` feature and runtime dispatch enable the CLI
lesson's runtime query path. `futures` runs its async execution, and `serde_json`
constructs its variables.

## Define and implement an API

Create `schema.graphql` beside `Cargo.toml`:

<!-- snippet: runtime-schema -->
```graphql
type Query {
  greeting(name: String!): String!
}
```

Create `build.rs` to generate the resolver contracts and runtime dispatch:

<!-- snippet: runtime-build -->
```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("schema.graphql")
        .build()
        .compile_or_exit();
}
```

Set `src/lib.rs` to the following code:

<!-- snippet: runtime-library -->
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

`schema::Schema` connects the API to request data and loaders; neither is needed
for this greeting, so both are `()`. `schema::objects::Query` defines the
resolver methods you must implement. Each method receives typed arguments in
`cx.args` and returns a `gqlift::Result`.

From your application directory, run `cargo build`. Cargo validates the schema,
generates the contracts, and checks that your API implements them. For the next
step, follow the [first-query lesson](../../docs/tutorials/getting-started.md#5-run-a-query-from-a-cli)
to execute this resolver.

## Choose how to execute operations

| Path | Setup | When to use it |
| --- | --- | --- |
| Compiled operation | Add named operations to `operations.graphql` and include it in `build.rs`. | You control the queries and want them checked at build time. |
| Runtime query text | Enable the `interpreter` feature and generate `.runtime_dispatch(true)`. HTTP servers also opt in with `.runtime_documents(true)`. | Clients choose their selections at request time. |

Both paths call the same resolvers. See
[Compile an operation](../../docs/tutorials/compiled-operations.md) and
[Registered and runtime operations](../../docs/explanation/operations-and-caching.md).

To try a complete compiled query from a repository checkout, run this from the
repository root:

```sh
cargo run -p gqlift-example-getting-started -- '{"name":"Ada"}'
```

Expected output:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

## Learn more

- [Serve an API with Axum](../../docs/tutorials/serve-graphql.md).
- [Return domain models](../../docs/tutorials/domain-models.md) and
  [batch backend reads](../../docs/tutorials/batch-reads.md).
- [Generated API and feature reference](../../docs/reference/compiler.md):
  model bindings, scalar codecs, guards, lookahead, and telemetry.
- [Application state and borrowing](../../docs/explanation/state-and-borrowing.md).
- [Documentation index](../../docs/README.md) for all tutorials and guides.
