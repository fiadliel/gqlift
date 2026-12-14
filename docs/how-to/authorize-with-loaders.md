# Check field permissions with a loader

Use an async guard when a permission check needs a database or policy
service. Gqlift can batch permission lookups for sibling fields and skip
the lookup entirely when the client doesn't request a protected field.

If the request already contains the permissions you need, use a
[synchronous guard](authorize-fields.md) instead.

## 1. Mark the fields that need a lookup

Start with generated bindings and a [verified viewer](authenticate-requests.md).
In `schema.graphql`, define a directive for the permission your service
checks. Here, everyone can read the title. The budget and forecast each
need a separate permission.

<!-- snippet: async-guard-schema -->
```graphql
directive @permission(action: String!) on FIELD_DEFINITION
directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION

type Query {
  title: String!
  budget: Int @semanticNonNull @permission(action: "budget:read")
  forecast: Int @semanticNonNull @permission(action: "forecast:read")
}
```

In `build.rs`, add `.async_guard_directive("permission")` to the compiler
builder. Omit the `@`. Regenerate the bindings.

If you mark an interface field such as `Node.id` with `@permission`, add
`@permission` to each implementing field, including `Person.id`. Gqlift
reports missing directives at build time. The guard reads the action
from the concrete field.

If you also enable `.authorize_field(true)`, the synchronous guard runs first and can
reject a caller before you make a backend request.

## 2. Connect your permission service

Implement a [loader source](batch-reads.md) named `Permissions` with
`Context = Viewer`, `Key = String`, and `Value = bool`. In `fetch`, ask your
service which actions the viewer can perform. Return a decision for each
requested action. Return an error if the service fails.

In your application, implement the generated method on `Api`. This example
uses a single loader. If you already have a loader set, keep it and use
`cx.loaders.permissions` for the lookup.

<!-- snippet: async-guard-impl -->
```rust
use gqlift::ResolverError;

impl schema::Schema for Api {
    type Request = Viewer;
    type Loaders = gqlift_loader::Loader<Permissions>;

    async fn authorize_field_async(
        &self,
        cx: schema::AuthorizationContext<'_, Self>,
    ) -> gqlift::Result<()> {
        let denied = || ResolverError::from_code("forbidden");
        let permission = cx.field.directives()?.permission.as_ref().ok_or_else(denied)?;
        let allowed = cx.loaders.load_ref(&permission.action).await.map_err(|error| {
            ResolverError::from_load_error(error, |cause| {
                ResolverError::builder()
                    .message("Could not check permissions.")
                    .code("authorization_unavailable")
                    .source(cause)
                    .build()
            })
        })?;
        if !*allowed {
            return Err(denied());
        }
        Ok(())
    }
}
```

Create a fresh `gqlift_loader::Loader::new(permissions)` for each request.
The action alone is a sufficient key here because the viewer stays the
same for the lifetime of that loader.

The guard makes one decision for all parent rows. If the rule depends on a project ID or the current owner,
[check access to the record](authorize-records.md) in the resolver or service.

## 3. Test the guard

Run this query as a viewer who can read the budget but not the forecast.

<!-- snippet: async-guard-operation -->
```graphql
query Costs { title budget forecast }
```

Expect a title and budget, a null forecast, and a `forbidden` error at
`["forecast"]`. The forecast resolver never runs. The
[`@semanticNonNull` directive](../reference/errors.md#semantic-non-nullability-semanticnonnull)
keeps the other fields in the response.

Now make the permission service return an error. Only the title should
have a value. Both protected fields should report `authorization_unavailable`.
The original error stays private so you can diagnose the failure without
exposing service details to clients.

See [async guard execution](../reference/compiler.md#async-field-guards)
for the order of checks and subscription behavior.
