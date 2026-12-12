# Add a field to your API

Add a farewell alongside the greeting from
[Serve your API over HTTP](../tutorials/serve-graphql.md). Paths and
Cargo commands are relative to that tutorial's `hello-api` directory.

## Define and implement the field

1. Stop the server with **Ctrl+C**.
2. Add `farewell(name: String!): String!` inside `Query` in `schema.graphql`.
   The type now contains both fields:

   <!-- snippet: extended-schema -->
   ```graphql
   type Query {
     greeting(name: String!): String!
     farewell(name: String!): String!
   }
   ```

3. Replace `src/lib.rs` with the complete implementation:

   <!-- snippet: farewell-library -->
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
       async fn resolve_greeting(
           &self,
           cx: schema::objects::query::Greeting<'_, Self>,
       ) -> gqlift::Result<Cow<'_, str>> {
           Ok(Cow::Owned(format!("Hello, {}!", cx.args.name)))
       }

       async fn resolve_farewell(
           &self,
           cx: schema::objects::query::Farewell<'_, Self>,
       ) -> gqlift::Result<Cow<'_, str>> {
           Ok(Cow::Owned(format!("Goodbye, {}!", cx.args.name)))
       }
   }
   ```

4. Rebuild and start the server:

   ```sh
   cargo run -p hello-api
   ```

   Cargo reruns `build.rs` when the schema changes. The generator turns the new
   field into the `resolve_farewell` contract and `query::Farewell` context. If
   you omit the method, the Rust compiler reports an incomplete implementation.
   In rust-analyzer, put the cursor on `impl schema::objects::Query for Api`
   and choose **Implement missing members**. Then put the cursor on `impl` in
   the new method’s `impl Future` return type and choose **Convert `impl Future`
   into async**. The first action alone leaves a `todo!()` body that fails to
   compile because it does not return a future.

   You can also copy the async method from the generated trait method’s doc
   comment. Replace `todo!()` with the field’s logic. See the
   [resolver mapping rules](../reference/compiler.md#resolver-contracts) for
   method names and the [generated modules and types](../reference/compiler.md#generated-modules-and-types)
   for generated contexts and models. Keep your implementation in application
   source; Cargo regenerates files in its output directory.

   Once the implementation compiles, run `cargo doc --no-deps --open` from
   `hello-api` to browse `hello_api::schema::objects::Query`, including each
   method's signature and field context.

## Query the field

In another terminal, run:

```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"{ greeting(name: \"Ada\") farewell(name: \"Ada\") }"}'
```

```json
{"data":{"greeting":"Hello, Ada!","farewell":"Goodbye, Ada!"}}
```

The interpreter executes this selection without a new registered operation.
To compile a client operation for it, first follow
[Compile an operation](../tutorials/compiled-operations.md) to create
`operations.graphql` and include it in `build.rs`. Then append this operation to
`operations.graphql` and rebuild:

<!-- snippet: farewell-operation -->
```graphql
query SayGoodbye($name: String!) {
  farewell(name: $name)
}
```

The generated entry point is `schema::operations::say_goodbye`. See
[Accept only registered operations](registered-operations.md) to use compiled
operations without a runtime interpreter.
