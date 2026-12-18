# gqlift-openapi

Serve compiled operations as fixed JSON endpoints and describe them in
OpenAPI. HTTP inputs supply the variables, and your existing resolvers handle
the request. A projection can return one root value without a GraphQL envelope.

To serve HTTP requests, [build a REST API with OpenAPI](https://github.com/fiadliel/gqlift/blob/main/docs/tutorials/rest-quickstart.md).
That tutorial starts from a new project and uses [gqlift-axum](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-axum/README.md)
for routing. The example below runs an endpoint directly from Rust.

## Before you begin

Use Rust 1.100 or later. Complete
[Compile an operation](https://github.com/fiadliel/gqlift/blob/main/docs/tutorials/compiled-operations.md), keeping that
lesson's greeting API and `Greet` operation. Add this dependency to the existing
`[dependencies]` table in `hello-api/Cargo.toml`:

```toml
gqlift-openapi = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

Replace `build.rs` to enable operation contracts. A contract describes the
operation's variables and selected response fields:

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .runtime_dispatch(true)
        .schema("schema.graphql")
        .operations("operations.graphql")
        .operation_contracts(true)
        .build()
        .compile_or_exit();
}
```

## Execute and describe an endpoint

The compiled operation from the previous lesson is:

```graphql
query Greet($name: String! = "World") {
  greeting(name: $name)
}
```

Create `examples/endpoint.rs`:

```rust
use gqlift::ResolverContext;
use gqlift_openapi::{Document, Endpoint, EndpointMetadata, Method};
use hello_api::{Api, schema::operations::greet};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let endpoint = Endpoint::<greet::Op>::builder("/greetings/{name}", &[])
        .method(Method::Get)
        .project("greeting")
        .build()?;
    let context = ResolverContext::empty();
    let output =
        futures::executor::block_on(endpoint.run(&Api, &context).path(&[("name", "Ada")]).call())?;
    assert_eq!(
        serde_json::from_slice::<String>(&output.body)?,
        "Hello, Ada!"
    );
    println!("{}", std::str::from_utf8(&output.body)?);

    let mut document = Document::new("Greetings API", "1.0.0");
    document.route(Method::Get, "greet", &endpoint, EndpointMetadata::default())?;
    let openapi = document.into_json()?;
    assert!(openapi["paths"]["/greetings/{name}"]["get"].is_object());
    println!("{}", serde_json::to_string_pretty(&openapi)?);
    Ok(())
}
```

From `hello-api`, run `cargo run --example endpoint`. It first prints the
projected JSON string:

```json
"Hello, Ada!"
```

The `{name}` placeholder binds the operation's `$name` variable. The same
`Endpoint` validates those inputs during execution and describes them in the
OpenAPI document. Document generation happens at startup or export time.

The example also prints the OpenAPI document. Check that it describes a
required string path parameter named `name` and a string response. The response
is a string because `.project("greeting")` selects that field directly.

## Learn more

- [Expose compiled operations as REST endpoints](https://github.com/fiadliel/gqlift/blob/main/docs/how-to/expose-rest-endpoints.md)
  covers PATCH inputs and subscription-backed streams.
- [Endpoint contract reference](https://github.com/fiadliel/gqlift/blob/main/docs/reference/openapi.md): bindings,
  projections, status and header declarations, conditional GET, and error mapping.
- [TypeScript exactly-one inputs](https://github.com/fiadliel/gqlift/blob/main/docs/how-to/generate-typescript-client.md):
  client-generator configuration for GraphQL `@oneOf` inputs.
- [GraphQL and REST from one schema](https://github.com/fiadliel/gqlift/blob/main/docs/explanation/graphql-and-rest.md).
- [People example](https://github.com/fiadliel/gqlift/blob/main/examples/people/http.md#graphql-and-fixed-endpoints).
