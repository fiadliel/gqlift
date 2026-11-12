# gqlift-build

Generate Rust resolver contracts and operation entry points from GraphQL files.
Run this crate in a Cargo build script: it validates your schema and named
operations, then writes Rust code for [gqlift](../gqlift/README.md) to execute.

Use it whenever you create a Gqlift API. It runs during the Cargo build; your
application implements the generated traits rather than editing generated code.
For a complete application, follow the
[first-query tutorial](../../docs/tutorials/getting-started.md).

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
| `schema::Schema` | Associate your API with request data, loaders, and model types. |
| `schema::objects::Query` | Implement the greeting field on your API type. |
| `schema::operations::greet` | Execute the compiled `Greet` operation. |
| `schema::Definition` | Connect the schema to `gqlift-server` or `gqlift-axum`. |

Continue with [Implement the resolver](../../docs/tutorials/getting-started.md#4-implement-the-resolver)
and [Compile an operation](../../docs/tutorials/compiled-operations.md) to
supply field values and execute the generated code.

## Add capabilities as needed

- For runtime query text, set `.runtime_dispatch(true)` and enable the runtime
  crate's `interpreter` feature. Servers also set `.runtime_documents(true)`.
- For fixed REST endpoints, declare `.endpoints(...)`; see
  [Expose REST endpoints](../../docs/how-to/expose-rest-endpoints.md).
- For MCP tools or manually constructed endpoint contracts, set
  `.operation_contracts(true)`; see [Expose MCP tools](../../docs/how-to/expose-mcp-tools.md).

The [compiler reference](../../docs/reference/compiler.md) lists all options,
defaults, generated modules, custom scalars, guards, and shared-schema builds.
