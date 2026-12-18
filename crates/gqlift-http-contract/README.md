# gqlift-http-contract

Define and validate HTTP endpoint declarations. The generator and runtime
share these method, binding, response, and path-template rules to keep routes
and OpenAPI in sync.

This crate supports compiler and adapter development. In an application, use
the declarations re-exported by `gqlift-build::endpoints` or
[gqlift-openapi](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-openapi/README.md). For setup, follow
[Expose REST endpoints](https://github.com/fiadliel/gqlift/blob/main/docs/how-to/expose-rest-endpoints.md).

## Validate a route declaration

The validators operate on declarations, before a request executes. For example,
extract a path parameter and check whether a method allows a query:

```rust
use gqlift_http_contract::{Method, OperationKind, placeholders, validate_method};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let names = placeholders("/people/{id}")?;
    assert_eq!(names.into_iter().collect::<Vec<_>>(), ["id"]);
    validate_method(Method::Get, OperationKind::Query, false)?;
    assert!(validate_method(Method::Get, OperationKind::Mutation, false).is_err());
    Ok(())
}
```

`false` means the endpoint has no body bindings. These functions validate the
contract; your application implements the read, create, update, and delete
behavior promised by its chosen HTTP method.

## Find the relevant API

| API | Use |
| --- | --- |
| `Method`, `OperationKind`, `Source` | Describe the operation's method, kind, and input locations. |
| `placeholders`, `binding::resolve` | Parse route templates, infer path and body bindings, and check names and input shapes. |
| `Response`, `ResponseBody`, `StreamFormat` | Declare JSON, empty, or streaming outcomes. |
| `validate_responses`, `validate_response_policy` | Check statuses, headers, and response alternatives. |
| `validate_headers`, `vary_fields` | Validate response header declarations and `Vary`. |

To generate the API documentation, run
`cargo doc -p gqlift-http-contract --no-deps` from the repository root and open
`target/doc/gqlift_http_contract/index.html`. The [source](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-http-contract/src/lib.rs) is also
available on GitHub. See the [endpoint contract reference](https://github.com/fiadliel/gqlift/blob/main/docs/reference/openapi.md)
for the rules applications use through the higher-level crates.
