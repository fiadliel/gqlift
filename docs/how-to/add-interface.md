# Add an interface

Let clients request a name from either a person or a team without repeating
that selection in two fragments. Start with `Person` and `Team` objects that
both have `name: String!`. The example uses a `Person::new(id, name)`
constructor that takes two `&str` values and a `Team` with `id` and `name` strings.

## 1. Update the schema

Add this definition to `schema.graphql`.

<!-- snippet: definition -->
```graphql
interface Named { name: String! }
```

Add this field inside `type Query`.

<!-- snippet: field -->
```graphql
directory: [Named!]!
```

On both existing types, add `implements Named` after the type name.
For example, change `type Person {` to `type Person implements Named {`.
Keep the existing fields and their resolvers.

## 2. Implement the resolver

Import the query module with `use schema::objects::query;`.
Add this method to `impl query::Resolvers for Api`.

<!-- snippet: resolver -->
```rust
async fn resolve_directory(
    &self,
    _cx: query::context::Directory<'_, Self>,
) -> gqlift::Result<Vec<schema::interfaces::Named<Self>>> {
    use schema::interfaces::Named;

    Ok(vec![
        Named::Person(Person::new("1", "Ada")),
        Named::Team(Team { id: "2".into(), name: "Research".into() }),
    ])
}
```

Keep the `name` resolver on each concrete object. Gqlift uses the variant
to choose the right implementation.

## 3. Check the result

Rebuild and restart your server. Send the following operation.

<!-- snippet: operation -->
```graphql
{ directory { __typename name } }
```

Expected response

<!-- snippet: response -->
```json
{"data":{"directory":[{"__typename":"Person","name":"Ada"},{"__typename":"Team","name":"Research"}]}}
```

For a field that only a person has, add an inline fragment such as
`... on Person { id }`. See [unions and interfaces](../explanation/unions-and-interfaces.md)
for help choosing between them.
