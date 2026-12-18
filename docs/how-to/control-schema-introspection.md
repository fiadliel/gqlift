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

## Hide selected objects from introspection

If callers can browse the schema but some objects are only useful to
staff, add `.introspection_visibility(true)` to the compiler builder in
`build.rs`. Leave `.introspection(true)` enabled.

Suppose your schema includes an audit log. Define `@internal` in your
schema and apply it to the objects you want to hide. Your application
chooses what this directive means.

<!-- snippet: visibility-schema -->
```graphql
directive @internal on OBJECT

type Query {
  greeting: String!
  audit: [AuditEntry!]!
}

type AuditEntry @internal {
  message: String!
}

type Mutation {
  refresh(input: RefreshInput!): Boolean!
}

input RefreshInput {
  force: Boolean!
}
```

Bind `AuditEntry` in `schema::Models` and add the visibility method to
`schema::Schema`. This example uses a Rust
struct named `AuditEntry` and the same `Option<Viewer>` request type as above.

Callers with `schema:internal` can discover the mutation root and internal
objects.
If you also use the earlier `allow_introspection` check, they need
`schema:read` to browse the schema at all.

<!-- snippet: visibility-hook -->
```rust
impl schema::Models for Api {
    type AuditEntry = AuditEntry;
}

impl schema::Schema for Api {
    type Request = Option<Viewer>;
    type Loaders = ();

    fn visible_in_introspection(
        &self,
        viewer: &Self::Request,
        ty: &'static schema::TypeInfo,
    ) -> gqlift::Result<bool> {
        if viewer.as_ref().is_some_and(|user| user.scopes.contains("schema:internal")) {
            return Ok(true);
        }
        Ok(!ty.is_mutation_root() && ty.directives()?.internal.is_none())
    }
}
```

Run this query with and without `schema:internal`.

<!-- snippet: visibility-query -->
```graphql
query Browse {
  __schema { mutationType { name } }
  root: __type(name: "Query") { fields { name } }
  entry: __type(name: "AuditEntry") { name }
  refreshInput: __type(name: "RefreshInput") { name }
}
```

Without the scope, `mutationType`, `entry`, and `refreshInput` are null.
The field list contains only `greeting`. With the scope, you should also
see `Mutation`, `audit`, `AuditEntry`, and `RefreshInput`.

You don't need to mark `RefreshInput` as internal. Gqlift hides it because
only the hidden mutation uses it. If a visible query also accepts that
input, callers can still discover it.

**Hiding an object only changes introspection.** A caller who knows the
field name can still request `audit` or run `refresh`. Keep your
[field authorization](authorize-fields.md) in place.

Anyone who can browse the schema can still see the `@internal` definition
in `__schema.directives`. Introspection doesn't show which objects use it.

## Check validation messages separately

Keep the default `ErrorDisclosure::Redacted` for public requests. To see
expected types and schema names during development, set
`.error_disclosure(ErrorDisclosure::Detailed)` on the `Resolver` builder.
See [validation error disclosure](../reference/http.md#validation-error-disclosure)
for a complete example.

For other ways clients can learn about your API, see
[What can clients discover about your schema?](../explanation/schema-discovery.md).
