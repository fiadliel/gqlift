# gqlift-openapi

Expose a compiled Gqlift operation as a fixed JSON endpoint and describe it in
OpenAPI. HTTP path, query, and body inputs become GraphQL variables; execution
uses your existing resolvers, request data, and loaders. An optional projection
returns one root field directly, without a GraphQL response envelope.

Use this crate when an API needs REST endpoints alongside GraphQL, or when you
want OpenAPI descriptions for generated clients. It provides endpoint execution
and document generation; [gqlift-axum](../gqlift-axum/README.md) supplies HTTP
routing and extraction.

## Before you begin

Use Rust 1.100 or later. Complete
[Compile an operation](../../docs/tutorials/compiled-operations.md), keeping that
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
    let endpoint = Endpoint::<greet::Op>::new("/greetings/{name}", &[])?
        .with_method(Method::Get)?
        .project("greeting")?;
    let context: ResolverContext = ResolverContext::default();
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

### Generated OpenAPI document

The example then prints this complete OpenAPI document:

```json
{
  "components": {
    "schemas": {
      "greet.ResponseBody": {
        "type": "string"
      }
    }
  },
  "info": {
    "title": "Greetings API",
    "version": "1.0.0"
  },
  "openapi": "3.1.0",
  "paths": {
    "/greetings/{name}": {
      "get": {
        "operationId": "greet",
        "parameters": [
          {
            "explode": false,
            "in": "path",
            "name": "name",
            "required": true,
            "schema": {
              "default": "World",
              "minLength": 1,
              "type": "string"
            },
            "style": "simple"
          }
        ],
        "responses": {
          "200": {
            "content": {
              "application/json": {
                "schema": {
                  "$ref": "#/components/schemas/greet.ResponseBody"
                }
              }
            },
            "description": "Successful operation data",
            "headers": {
              "Cache-Control": {
                "description": "Completed execution and transport cache constraints.",
                "required": true,
                "schema": {
                  "type": "string"
                }
              }
            }
          }
        }
      }
    }
  }
}
```

The path binding makes `name` a required string parameter. The response schema
is a string because `.project("greeting")` returns that field directly. Both
schemas come from the compiled operation; you don't write them separately.

## Serve it over HTTP

For Axum, enable `gqlift-axum`'s `openapi` feature. Follow
[Expose REST endpoints](../../docs/how-to/expose-rest-endpoints.md) to declare
endpoints in `build.rs`, register generated constructors through `EndpointRouter`,
and serve the document at `/openapi.json`. The guide also covers PATCH inputs,
subscription-backed SSE, and errors.

Finite endpoints use OpenAPI 3.1. Registering a streaming subscription upgrades
the document to OpenAPI 3.2 and adds `itemSchema` descriptions. Fixed subscriptions
need both `openapi` and `sse` on the Axum adapter.

## Learn more

- [Endpoint contract reference](../../docs/reference/openapi.md): bindings,
  projections, status and header declarations, conditional GET, and error mapping.
- [TypeScript exactly-one inputs](../../docs/reference/openapi.md#typescript-exactly-one-inputs):
  client-generator configuration for GraphQL `@oneOf` inputs.
- [GraphQL and REST from one schema](../../docs/explanation/graphql-and-rest.md).
- [People example](../../examples/people/README.md#graphql-and-fixed-endpoints).
