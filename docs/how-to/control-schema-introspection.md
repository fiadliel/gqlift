# Control schema introspection

Choose who can ask for the schema through `__schema` or look up a type
through `__type`. If you want to restrict access to the data itself,
[authorize fields](authorize-fields.md) too.

## Turn off schema introspection for everyone

If no client needs schema discovery, add `.introspection(false)` to the
`Compiler` builder in `build.rs`. Remove any registered operations that
select `__schema` or `__type`, then rebuild. The compiler rejects those
operations even when a selection has `@skip(if: true)`.

Clients can still ask for `__typename`. Many GraphQL clients add it to
queries automatically to identify the type of each result.

## Allow introspection for selected callers

If developers need schema discovery, leave introspection enabled at build
time. Start with the [public field example](authenticate-requests.md#allow-anonymous-access-to-selected-fields).
It passes an optional verified `Viewer` to the API and enables field guards.

In `src/main.rs`, replace the example's `impl schema::Schema for Api`.
Here, your authentication layer grants the `schema:read` scope to callers
who may inspect the schema. Signing in alone still lets callers read
`viewerId`.

<!-- snippet: introspection-guard -->
```rust
impl schema::Schema for Api {
    type Request = Option<Viewer>;
    type Loaders = ();

    fn allow_introspection(&self, viewer: &Self::Request) -> bool {
        viewer.as_ref().is_some_and(|user| user.scopes.contains("schema:read"))
    }

    fn authorize_field(
        &self,
        viewer: &Self::Request,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if field.name.starts_with("__") || field.owner.starts_with("__") {
            return Ok(());
        }
        if viewer.is_some() || field.directives()?.public.is_some() {
            return Ok(());
        }
        Err(gqlift::ResolverError::new("Sign in to continue.", "unauthenticated"))
    }
}
```

Gqlift checks `allow_introspection` before any field guard runs. Once that
check passes, the guard above allows both the entry fields and fields on
introspection types, such as `__Type.name`. It also allows `__typename`
on ordinary queries.

If you use a guard that requires a permission on every field, keep the
first branch before checking application permissions. Otherwise, even
callers with schema access can get field errors while browsing the schema.

## Check the result

On a server that [accepts runtime queries](../reference/server.md#enable-runtime-queries),
send this operation to `/graphql` with each identity. If you accept only
registered operations, register the probe first with introspection enabled.

<!-- snippet: introspection-probe -->
```graphql
query Inspect {
  greeting
  __schema { queryType { name } }
  __type(name: "Query") { name }
}
```

| Caller | Expected result with the example guard |
| --- | --- |
| Anonymous | HTTP 403 with `introspection_disabled`, no greeting |
| Signed in without `schema:read` | HTTP 403 with `introspection_disabled`, no greeting |
| Signed in with `schema:read` | HTTP 200 with the greeting and `Query` in both name fields |

Send `{ __typename greeting }` anonymously. You should get the greeting
and `"__typename": "Query"` with either build setting.

## Check validation messages separately

Keep the default `ErrorDisclosure::Redacted` for public requests. To see
expected types and schema names during development, set
`.error_disclosure(ErrorDisclosure::Detailed)` on the `Resolver` builder.
See [validation error disclosure](../reference/http.md#validation-error-disclosure)
for a complete example.

For other ways clients can learn about your API, see
[What can clients discover about your schema?](../explanation/schema-discovery.md).
