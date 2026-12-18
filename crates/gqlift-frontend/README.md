# gqlift-frontend

Analyze validated GraphQL documents for Gqlift's compiler and interpreter.
Both execution paths share field collection, inclusion conditions, document
normalization, and introspection detection.

Use this crate when working on the compiler or interpreter. For an application,
use [gqlift-build](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-build/README.md) and [gqlift](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift/README.md).

## Analyze a validated operation

The analysis APIs take Apollo Compiler schemas and executable documents that
have already passed validation. For example, normalize one operation and check
whether it uses schema introspection:

```rust
use apollo_compiler::{ExecutableDocument, Schema};
use gqlift_frontend::{operation_document, uses_introspection};

fn main() {
    let schema =
        Schema::parse_and_validate("type Query { greeting: String! }", "schema.graphql").unwrap();
    let document = ExecutableDocument::parse_and_validate(
        &schema,
        "query Greet { greeting }",
        "operations.graphql",
    )
    .unwrap();
    let operation = document.operations.get(Some("Greet")).unwrap();
    let normalized = operation_document(&document, operation);
    assert!(normalized.contains("greeting"));
    assert!(!uses_introspection(&document, operation));
}
```

`operation_document` includes the selected operation and its reachable fragments.
It removes formatting differences for registered-operation matching.
`uses_introspection` detects `__schema` and `__type`, including fields in
reachable fragments; `__typename` is allowed independently.

## Find the relevant API

| API | Use |
| --- | --- |
| `collect::fields` | Collect and merge fields for a concrete object type. |
| `collect::Guard`, `collect::ConditionalSet` | Represent conditions from `@skip` and `@include`. |
| `collect::concrete_types` | Discover possible concrete types of an interface or union. |
| `operation_document` | Normalize one operation and its fragment dependencies. |
| `uses_introspection` | Detect schema introspection before pruning selections. |
| `Location` | Represent source positions without runtime execution types. |

Use the Apollo Compiler version pinned in the workspace; the public analysis
APIs accept its types directly. To generate the API documentation, run
`cargo doc -p gqlift-frontend --no-deps` from the repository root and open
`target/doc/gqlift_frontend/index.html`. The [source](https://github.com/fiadliel/gqlift/blob/main/crates/gqlift-frontend/src/lib.rs) is also
available on GitHub.

See the [architecture guide](https://github.com/fiadliel/gqlift/blob/main/docs/development/architecture.md) for where this
analysis participates in generation and runtime preparation. For matching and
caching behavior, read
[Registered and runtime operations](https://github.com/fiadliel/gqlift/blob/main/docs/explanation/operations-and-caching.md).
