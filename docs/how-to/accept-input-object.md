# Accept an input object

Group search options into one argument. This example uses a `Person` model
with a `name: String` member and a `people()` function returning `Vec<Person>`.
The schema already exposes `Person.name`.

## 1. Update the schema

Add this definition to `schema.graphql`.

<!-- snippet: definition -->
```graphql
input PeopleFilter { prefix: String }
```

Add this field inside `type Query`.

<!-- snippet: field -->
```graphql
findPeople(filter: PeopleFilter!): [Person!]!
```

## 2. Implement the resolver

Import the query module with `use schema::objects::query;`.
Add this method to `impl query::Resolvers for Api`.

<!-- snippet: resolver -->
```rust
async fn resolve_find_people(
    &self,
    cx: query::context::FindPeople<'_, Self>,
) -> gqlift::Result<Vec<Person>> {
    let prefix = cx.args.filter.prefix.as_ref().into_option();
    Ok(people().into_iter()
        .filter(|person| prefix.is_none_or(|p| person.name.starts_with(p.as_ref())))
        .collect())
}
```

Borrow the input field with `as_ref()`. Here a missing prefix and an
explicit `null` both mean “return everyone,” so `into_option()` is enough.

## 3. Check the result

Rebuild and restart your server. With Ada and Grace in your list, try
the following operation.

<!-- snippet: operation -->
```graphql
{ findPeople(filter: { prefix: "Ad" }) { name } }
```

Expected response

<!-- snippet: response -->
```json
{"data":{"findPeople":[{"name":"Ada"}]}}
```

Try `filter: {}` to get the full list. For changes where `null` clears
a value, [preserve the difference between missing and null](../explanation/input-values.md).
