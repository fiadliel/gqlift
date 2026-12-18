# Document endpoint security from schema directives

If your application already checks permissions on GraphQL fields, you can
use the same directives to document OAuth scopes in OpenAPI. This guide
assumes you've [set up REST endpoints](expose-rest-endpoints.md).

OpenAPI describes what callers need. Keep
[checking permissions](authorize-fields.md) when you handle each request.

## Describe the permission

Suppose your application uses `@permission` to describe an action on a
resource. Listing people requires `people:read`. Reading an ID also requires
`ids:read`, and reading an email address requires `email:read`.

<!-- snippet: security-schema -->
```graphql
directive @permission(resource: String!, action: String!) on FIELD_DEFINITION

interface Node {
  id: ID! @permission(resource: "ids", action: "read")
}

type Person implements Node {
  id: ID! @permission(resource: "people", action: "read")
  email: String @permission(resource: "email", action: "read")
}

type Query {
  people: [Node!]! @permission(resource: "people", action: "read")
}
```

Enable `.authorize_field(true)` and `.operation_contracts(true)` in your
`Compiler` configuration, then compile this operation.

<!-- snippet: security-operation -->
```graphql
query ListPeople($details: Boolean! = false) {
  results: people {
    kind: __typename
    id
    ... on Person {
      contact: email @include(if: $details)
    }
  }
}
```

## Share the scope rule

Use the same function in the field guard and the OpenAPI helper. This
example requires **all** permissions declared on a field and its matching
interface fields. For example, `Person.id` requires both `people:read` and
`ids:read`.

Build a table once for the whole schema. Include fields without their own
directives because an interface can still supply a permission. Store only
the entries that require scopes.

The first lookup builds the table. Build the OpenAPI document at startup
so the guard can borrow the stored scope names on every request.

<!-- snippet: security-scopes -->
```rust
use std::{collections::HashMap, sync::LazyLock};

use gqlift::input::InputError;
use schema::directives;

type ScopeMap = HashMap<&'static str, Vec<String>>;

static SCOPES: LazyLock<Result<ScopeMap, InputError>> = LazyLock::new(|| {
    let metadata = directives::metadata()?;
    let mut table = HashMap::new();
    for coordinate in metadata.coordinates() {
        let interfaces = metadata.interface_fields(coordinate);
        let scopes: Vec<_> = std::iter::once(coordinate)
            .chain(interfaces.iter().copied())
            .filter_map(|key| metadata.get(key)?.permission)
            .map(|p| format!("{}:{}", p.resource, p.action))
            .collect();
        if !scopes.is_empty() {
            table.insert(coordinate, scopes);
        }
    }
    Ok(table)
});

fn scopes_for(coordinate: &str) -> Result<&'static [String], &'static InputError> {
    let table = SCOPES.as_ref()?;
    Ok(table.get(coordinate).map_or(&[], Vec::as_slice))
}

fn is_typename(coordinate: &str) -> bool {
    coordinate.ends_with(".__typename")
}
```

Use your application's `Person` model and pass verified scopes from the
[authentication layer](authenticate-requests.md) to the guard. This
example allows `__typename` and denies access to other fields if no
permission applies or the caller lacks any required scope.

<!-- snippet: security-guard -->
```rust
use std::collections::HashSet;

struct Api;

impl schema::Schema for Api {
    type Request = HashSet<String>;
    type Loaders = ();

    fn authorize_field(
        &self,
        scopes: &Self::Request,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if is_typename(field.coordinate) {
            return Ok(());
        }
        let required = scopes_for(field.coordinate).map_err(InputError::resolver_error)?;
        if !required.is_empty() && required.iter().all(|scope| scopes.contains(scope)) {
            return Ok(());
        }
        Err(gqlift::ResolverError::new("Access denied", "forbidden"))
    }
}

impl schema::Models for Api {
    type Person = Person;
}
```

This guard denies schema introspection because the built-in fields
`__schema` and `__type` have no `@permission`. To let selected callers
browse the schema, [combine the request check with a guard for introspection fields](control-schema-introspection.md#allow-introspection-for-selected-callers).

## Collect scopes for the whole operation

OpenAPI can't make a scope depend on a GraphQL selection. This example
lists **every scope a caller might need**, including scopes for fields
with `@include` or `@skip` and every possible result type. That gives
clients enough access for any response.

For example, OpenAPI lists `email:read` even when `details` defaults to
`false`. The guard checks that scope only when it runs for `Person.email`.
The same distinction applies when a parent is null or a list is empty.

`contract.coordinates()` visits all selected fields, including other
roots that can execute even when you project one field. It returns the
original coordinate and a flag for conditional selections. This example
keeps both conditional and unconditional fields.
See [Inspect schema metadata](inspect-schema-metadata.md) to check which fields are conditional.

Put the distinct scopes together under one OAuth scheme in a single
[security requirement](https://spec.openapis.org/oas/v3.1.1.html#security-requirement-object).
This tells clients they need all the listed scopes.

<!-- snippet: security-mapping -->
```rust
use std::collections::{BTreeMap, BTreeSet};

use gqlift::contract::Operation;
use gqlift_openapi::EndpointMetadata;

fn metadata(contract: &Operation) -> Result<EndpointMetadata, Box<dyn std::error::Error>> {
    let mut scopes = BTreeSet::new();
    for (coordinate, _conditional) in contract.coordinates() {
        if is_typename(coordinate) {
            continue;
        }
        let required = scopes_for(coordinate)?;
        if required.is_empty() {
            return Err(format!("Missing @permission on {coordinate}").into());
        }
        scopes.extend(required.iter().cloned());
    }
    let oauth = BTreeMap::from([("oauth".to_owned(), scopes.into_iter().collect())]);
    Ok(EndpointMetadata {
        security: Some(vec![oauth]),
        ..EndpointMetadata::default()
    })
}
```

Use directive metadata from the same schema as the operation. The lookup
uses a string key. A missing permission causes an error when you build
the document.

## Register the security scheme and route

Register the scheme under the same name the helper uses. Replace the
example URLs and scopes with those from your authorization server.
Bind `details` to a query parameter so clients can request email addresses
with `GET /people?details=true`.

<!-- snippet: security-document -->
```rust
use gqlift_openapi::{Binding, Document, Endpoint, Method};
use serde_json::json;

fn document() -> Result<Document, Box<dyn std::error::Error>> {
    let mut doc = Document::new("People", "1.0");
    doc.security_scheme("oauth", json!({
        "type": "oauth2",
        "flows": {
            "authorizationCode": {
                "authorizationUrl": "https://auth.example.com/authorize",
                "tokenUrl": "https://auth.example.com/token",
                "scopes": {
                    "people:read": "List people",
                    "ids:read": "Read IDs",
                    "email:read": "Read email addresses"
                }
            }
        }
    }))?;

    let bindings = [Binding::Query { variable: "details", name: "details" }];
    let endpoint = Endpoint::<schema::operations::list_people::Op>::new("/people", &bindings)?
        .project("results")?;
    doc.route(Method::Get, "listPeople", &endpoint, metadata(endpoint.contract())?)?;
    Ok(doc)
}
```

Check `paths["/people"].get.security` in the generated document. It should
contain `[{"oauth":["email:read","ids:read","people:read"]}]`.

If you register routes with Axum's `EndpointRouter`, pass the same
`EndpointMetadata` to `.metadata(...)` in `route_with`. Setting `security`
overrides the document's default requirements. Leave it as `None` to inherit
them. Use `Some(vec![])` only when you intend to document public access.
