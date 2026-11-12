# gqlift-http-contract

Shared HTTP endpoint declarations and validation for Gqlift. This crate defines
methods, input binding locations, response alternatives, and route-template
rules used by both the build-time generator and runtime endpoint registration.
The shared rules keep generated endpoints and their OpenAPI descriptions in sync.

This is a support crate for compiler and adapter development. For an application,
use the re-exported declarations in
[`gqlift-build::endpoints`](../gqlift-build/src/endpoints.rs) and
[gqlift-openapi](../gqlift-openapi/README.md). Start with
[Expose REST endpoints](../../docs/how-to/expose-rest-endpoints.md) for a complete
application path.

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
| `placeholders`, `infer_path_bindings`, `validate_path_bindings` | Parse route templates and check their variable bindings. |
| `Response`, `ResponseBody`, `StreamFormat` | Declare JSON, empty, or streaming outcomes. |
| `validate_responses`, `validate_response_policy` | Check statuses, headers, and response alternatives. |
| `validate_headers`, `vary_fields` | Validate response header declarations and `Vary`. |

To generate the API documentation, run
`cargo doc -p gqlift-http-contract --no-deps` from the repository root and open
`target/doc/gqlift_http_contract/index.html`. The [source](src/lib.rs) is also
available on GitHub. See the [endpoint contract reference](../../docs/reference/openapi.md)
for the rules applications use through the higher-level crates.
