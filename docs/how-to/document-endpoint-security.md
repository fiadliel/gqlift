# Document endpoint security from schema directives

If your application already checks permissions on GraphQL fields, you can
use the same directives to document OAuth scopes in OpenAPI. This guide
assumes you've [set up REST endpoints](expose-rest-endpoints.md).

OpenAPI describes what callers need. Keep
[checking permissions](authorize-fields.md) when you handle each request.

## Describe the permission

Suppose your application uses `@permission` to describe an action on a
resource. In this example, reading the list of people requires the
`people:read` scope.

<!-- snippet: security-schema -->
```graphql
directive @permission(resource: String!, action: String!) on FIELD_DEFINITION

type Query {
  people: [String!]! @permission(resource: "people", action: "read")
}
```

Compile this operation with `.operation_contracts(true)` in your
`Compiler` configuration.

<!-- snippet: security-operation -->
```graphql
query ListPeople {
  names: people
}
```

## Map the directive to a scope

Use the response key (`names`) for projection. Use the schema coordinate
(`Query.people`) to find the directive, even if the operation uses an alias.

This helper accepts one unconditional root field. It returns an error if
the permission is missing or the operation needs a more specific policy.
Adapt the mapping to your own directive and scope names.

<!-- snippet: security-mapping -->
```rust
use std::collections::BTreeMap;

use gqlift::contract::OperationType;
use gqlift_openapi::{Endpoint, EndpointMetadata};

fn metadata<O: OperationType>(
    endpoint: &Endpoint<O>,
) -> Result<EndpointMetadata, Box<dyn std::error::Error>> {
    let [root] = endpoint.contract().fields else {
        return Err("Expected one root field".into());
    };
    if root.conditional {
        return Err("Expected an unconditional root field".into());
    }

    let permission = schema::directives::metadata()?
        .get(root.coordinate)
        .and_then(|directives| directives.permission)
        .ok_or_else(|| format!("Missing @permission on {}", root.coordinate))?;
    let scope = format!("{}:{}", permission.resource, permission.action);

    Ok(EndpointMetadata {
        security: Some(vec![BTreeMap::from([("oauth".to_owned(), vec![scope])])]),
        ..EndpointMetadata::default()
    })
}
```

Use directive metadata from the same schema as the operation. Projection
changes the response, but the operation can still execute other root fields.
For operations with multiple roots or conditional selections, decide which
permissions every caller needs. A nested field might require a scope only
when the response includes that field.

If you check nested fields, remember that [directive lookups use the
concrete type](../reference/openapi.md#contract-generation). For example,
looking up `Person.id` won't find a permission declared only on `Node.id`.

## Register the security scheme and route

Register the scheme under the same name the helper uses. Replace the
example URLs and scopes with those from your authorization server.

<!-- snippet: security-document -->
```rust
use gqlift_openapi::{Document, Method};
use serde_json::json;

fn document() -> Result<Document, Box<dyn std::error::Error>> {
    let mut doc = Document::new("People", "1.0");
    doc.security_scheme("oauth", json!({
        "type": "oauth2",
        "flows": {
            "authorizationCode": {
                "authorizationUrl": "https://auth.example.com/authorize",
                "tokenUrl": "https://auth.example.com/token",
                "scopes": { "people:read": "List people" }
            }
        }
    }))?;

    let endpoint = Endpoint::<schema::operations::list_people::Op>::new("/people", &[])?
        .project("names")?;
    doc.route(Method::Get, "listPeople", &endpoint, metadata(&endpoint)?)?;
    Ok(doc)
}
```

Check `paths["/people"].get.security` in the generated document. It should
contain `[{"oauth":["people:read"]}]`.

If you register routes with Axum's `EndpointRouter`, pass the same
`EndpointMetadata` to `.metadata(...)` in `route_with`. Setting `security`
overrides the document's default requirements. Leave it as `None` to inherit
them. Use `Some(vec![])` only when you intend to document public access.
