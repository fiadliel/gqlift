# Add a union

Return either a person or a team from one field. You'll need existing
`Person` and `Team` objects with `id: ID!` and `name: String!`. This example
binds them to Rust structs with `id` and `name` strings.

## 1. Update the schema

Add this definition to `schema.graphql`.

<!-- snippet: definition -->
```graphql
union Match = Person | Team
```

Add this field inside `type Query`.

<!-- snippet: field -->
```graphql
featured: Match!
```

## 2. Implement the resolver

Import the query module with `use schema::objects::query;`.
Add this method to `impl query::Resolvers for Api`.

<!-- snippet: resolver -->
```rust
async fn resolve_featured(
    &self,
    _cx: query::context::Featured<'_, Self>,
) -> gqlift::Result<schema::unions::Match<Self>> {
    use schema::unions::Match;

    Ok(Match::Team(Team { id: "2".into(), name: "Research".into() }))
}
```

Wrap each model in the variant for its GraphQL type. To return a person,
use `Match::Person(person)`. Keep the existing field resolvers on `Api`.

## 3. Check the result

Rebuild and restart your server. Send the following operation.

<!-- snippet: operation -->
```graphql
{
  featured {
    __typename
    ... on Person { id }
    ... on Team { name }
  }
}
```

Expected response

<!-- snippet: response -->
```json
{"data":{"featured":{"__typename":"Team","name":"Research"}}}
```

To try both variants in one list, [build a search field](../tutorials/search.md).
If clients need to select `name` on every result, [add an interface](add-interface.md).
