# Add a mutation

Expose an existing write through GraphQL. This example assumes that
`Api::rename(&self, id: &str, name: &str)` is async and returns
`gqlift::Result<Person>`. For a complete in-memory implementation,
[rename a person](../tutorials/rename-person.md).

## 1. Update the schema

Add this field inside `type Mutation` in `schema.graphql`.

<!-- snippet: field -->
```graphql
renamePerson(id: ID!, name: String!): Person!
```

If this is your first mutation, create `type Mutation` around the field
and add an `impl schema::objects::Mutation for Api` block in Rust.
If you have an explicit `schema` block, add `mutation: Mutation` there.

## 2. Implement the resolver

Add this method to `impl schema::objects::Mutation for Api`.

<!-- snippet: resolver -->
```rust
async fn resolve_rename_person(
    &self,
    cx: schema::objects::mutation::RenamePerson<'_, Self>,
) -> gqlift::Result<Person> {
    let name = cx.args.name.trim();
    if name.is_empty() {
        return Err(gqlift::ResolverError::new("Enter a name.", "name_required"));
    }
    self.rename(cx.args.id, name).await
}
```

Check the input before calling the write method. Return the updated model
so the client can select fields from it.

## 3. Check the result

Rebuild and restart your server. For an existing person with ID `1`, send
the following operation over POST.

<!-- snippet: operation -->
```graphql
mutation { renamePerson(id: "1", name: "Ada Lovelace") { name } }
```

Expected response

<!-- snippet: response -->
```json
{"data":{"renamePerson":{"name":"Ada Lovelace"}}}
```

Read person `1` again to confirm the change. If a loader caches people,
[invalidate the key after a successful write](batch-reads.md#5-invalidate-keys-after-writes).
For several writes that must succeed together, [use a transaction](transact-mutations.md).
