# Add an enum

Restrict a field to a fixed set of values. This example adds a status to
an existing `Person` object. The Rust model has an `archived: bool` member.
The check uses a `people: [Person!]!` query field.

## 1. Update the schema

Add this definition to `schema.graphql`.

<!-- snippet: definition -->
```graphql
enum Status { ACTIVE ARCHIVED }
```

Add this field inside `type Person`.

<!-- snippet: field -->
```graphql
status: Status!
```

## 2. Implement the resolver

Import the person module with `use schema::objects::person;`.
Add this method to `impl person::Resolvers for Api`.

<!-- snippet: resolver -->
```rust
async fn resolve_status(
    &self,
    cx: person::context::Status<'_, Self>,
) -> gqlift::Result<schema::enums::Status> {
    use schema::enums::Status;

    Ok(if cx.parent.archived { Status::Archived } else { Status::Active })
}
```

The generated Rust variants use `Active` and `Archived`. Gqlift writes the
GraphQL spelling in the response.

## 3. Check the result

Rebuild and restart your server. With Ada active and Grace archived,
query their names and statuses.

<!-- snippet: operation -->
```graphql
{ people { name status } }
```

Expected response

<!-- snippet: response -->
```json
{"data":{"people":[{"name":"Ada","status":"ACTIVE"},{"name":"Grace","status":"ARCHIVED"}]}}
```

If your model already uses a Rust enum, you can
[map it in the compiler](../reference/compiler.md#domain-enum-mappings).
