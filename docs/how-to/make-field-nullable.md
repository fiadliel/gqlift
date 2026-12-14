# Make a field nullable

Return `null` when the server can't find a person. Start with a required
`person(id: ID!): Person!` field and a `people()` function that returns
`Vec<Person>`. Each person has an `id: String` member. The query below
assumes `Person` exposes a `name` field.

## 1. Update the schema

Replace the existing field in `type Query` in `schema.graphql`.

<!-- snippet: field -->
```graphql
person(id: ID!): Person
```

Keep the `!` on `ID`. Only the result can now be null. Update clients that
assume a person always exists before deploying this change.

## 2. Return an optional person

Import the query module with `use schema::objects::query;`.
Replace the method in `impl query::Resolvers for Api`.

<!-- snippet: resolver -->
```rust
async fn resolve_person(
    &self,
    cx: query::context::Person<'_, Self>,
) -> gqlift::Result<Option<Person>> {
    Ok(people().into_iter().find(|p| p.id == cx.args.id))
}
```

`find` returns `None` for a missing ID. If you use a database, propagate
read failures with `?` so clients can distinguish an error from a missing row.

## 3. Check the result

Rebuild and restart your server. Send the following operation.

<!-- snippet: operation -->
```graphql
{ person(id: "missing") { name } }
```

Expected response for an unknown ID

<!-- snippet: response -->
```json
{"data":{"person":null}}
```

Check for the absence of an `errors` entry. A failed resolver can also
produce `null`, but the response includes an error with the field path.
See [how errors propagate](../explanation/errors-and-nulls.md).
