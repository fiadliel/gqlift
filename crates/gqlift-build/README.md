# gqlift-build

Generate Rust contracts from your GraphQL schema and named operations. Add
this crate to your Cargo build script, then implement the generated traits
with [gqlift](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift/README.md).

You edit the schema and your resolvers; Cargo regenerates the bindings. For a
guided application, use the [first-query tutorial](https://github.com/fiadliel/gqlift/blob/main/docs/tutorials/getting-started.md).

## Add the dependencies

Use Rust 1.100 or later. Add this to your application's `Cargo.toml`:

```toml
[dependencies]
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }

[build-dependencies]
gqlift-build = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

Keep the two crates on the same revision.

## Generate bindings

1. Create `schema.graphql` beside `Cargo.toml`:

   ```graphql
   type Query {
     greeting(name: String!): String!
   }
   ```

2. Create `operations.graphql` in the same directory:

   ```graphql
   query Greet($name: String! = "World") {
     greeting(name: $name)
   }
   ```

3. Create `build.rs`:

   ```rust,no_run
   fn main() {
       gqlift_build::Compiler::builder()
           .schema("schema.graphql")
           .operations("operations.graphql")
           .build()
           .compile_or_exit();
   }
   ```

4. Include the generated code in `src/lib.rs`:

   ```rust
   pub mod schema {
       gqlift::include_schema!();
   }
   ```

5. From your application directory, run `cargo build`.

Cargo writes the bindings to `OUT_DIR/schema.rs`. The build script tracks both
GraphQL files and regenerates bindings when either changes. Invalid input
produces a diagnostic with the source file and location. `compile_or_exit()`
prints the failure and exits with status 1; use `compile()` to handle the
`Result` yourself.

The generated API contains:

| Item | Purpose |
| --- | --- |
| `schema::Schema` | Associate your API with request data and loaders. |
| `schema::Models` | [Bind non-root objects](https://github.com/fiadliel/gqlift/blob/main/docs/reference/compiler.md#model-bindings) to Rust types. Gqlift implements this trait automatically for the greeting example. |
| `schema::objects::query::Resolvers` | Implement the greeting field on your API type. |
| `schema::operations::greet` | Execute the compiled `Greet` operation. |
| `schema::Definition` | Connect the schema to `gqlift-server` or `gqlift-axum`. |

Continue with [Implement the resolver](https://github.com/fiadliel/gqlift/blob/main/docs/tutorials/getting-started.md#4-implement-the-resolver)
and [Compile an operation](https://github.com/fiadliel/gqlift/blob/main/docs/tutorials/compiled-operations.md) to
supply field values and execute the generated code.

## Add capabilities as needed

- For runtime query text, enable the runtime crate's `interpreter` feature.
  Code generation infers dispatch from that capability. Servers explicitly opt
  in with `.runtime_documents(true)` and, for unregistered subscriptions,
  `.runtime_subscriptions(true)`. Use `.runtime_dispatch(false)` for an explicit
  compiled-only schema.
- For [domain enum mappings](https://github.com/fiadliel/gqlift/blob/main/docs/reference/compiler.md#domain-enum-mappings),
  use `.enum_mapping("Status", "crate::domain::Status")` to generate exhaustive
  conversions and project domain values directly with `fields!`.
- For fixed REST endpoints, declare `.endpoints(...)`; see
  [Expose REST endpoints](https://github.com/fiadliel/gqlift/blob/main/docs/how-to/expose-rest-endpoints.md).
- For MCP tools or manually constructed endpoint contracts, set
  `.operation_contracts(true)`; see [Expose MCP tools](https://github.com/fiadliel/gqlift/blob/main/docs/how-to/expose-mcp-tools.md).

The [compiler reference](https://github.com/fiadliel/gqlift/blob/main/docs/reference/compiler.md) lists all options,
defaults, generated modules, custom scalars, guards, and shared-schema builds.
