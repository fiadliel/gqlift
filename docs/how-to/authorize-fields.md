# Authorize fields with guards and directives

Protect fields with a shared authorization hook. Mark them with a schema
directive, then check the caller's permissions in `Schema::authorize_field`.

## Prerequisites

Start with generated Gqlift bindings. Authenticate the caller and fetch roles
before execution, such as in an Axum extractor. Store the result in
`Schema::Request`; field guards run synchronously.

## 1. Annotate fields with custom directives

Declare a directive in `schema.graphql` and apply it to the fields you want to
protect:

<!-- snippet: guard-schema -->
```graphql
directive @auth on FIELD_DEFINITION
type Query { secret: String @auth }
```

## 2. Enable field guards in `build.rs`

Set `.authorize_field(true)` on `gqlift_build::Compiler::builder()`:

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .authorize_field(true)
        .build()
        .compile_or_exit();
}
```

## 3. Implement `Schema::authorize_field`

Implement `authorize_field` on your `Api` type. Read cached, typed directive
annotations through `field.directives()?` (and `field.owner_directives()?` for
annotations on the enclosing object):

```rust
# mod schema { gqlift::include_schema!("guard-example.rs"); }
struct Request { admin: bool }
struct Api;

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = ();

    fn authorize_field(
        &self,
        request: &Request,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if field.directives()?.auth.is_some() && !request.admin {
            return Err(gqlift::ResolverError::new("Access denied", "forbidden"));
        }
        Ok(())
    }
}
# impl schema::objects::query::Resolvers for Api {
#     async fn resolve_secret<'a>(&'a self, _: schema::objects::query::context::Secret<'a, Self>) -> gqlift::Result<Option<std::borrow::Cow<'a, str>>> { Ok(Some("secret".into())) }
# }
```

Keep `authorize_field` pure and repeatable:

- Avoid logging, metering, or mutating state inside the guard; Gqlift may
  repeat or share guard checks depending on query shape.
- Contributing cache constraints to `response: &gqlift::ResponsePolicy` is
  idempotent and safe inside the guard.
- Put checks that depend on parent models or typed field arguments inside the
  field resolver instead.

## 4. Warm directive metadata at startup (optional)

Reading `field.directives()?` initializes the schema's directive cache on first
use. Call `schema::directives::metadata()?` during startup to move that
initialization off the first request and catch invalid custom-scalar directive
arguments early.

## 5. Gate schema introspection per request (optional)

To restrict `__schema` and `__type` by user or role while keeping introspection
enabled at build time, override `Schema::allow_introspection`:

```rust
# use hello_api::schema::{self, Schema};
# struct Request { admin: bool }
# struct Api;
# impl schema::Schema for Api {
# type Request = Request;
# type Loaders = ();
fn allow_introspection(&self, request: &Request) -> bool {
    request.admin
}
# }
# assert!(!Api.allow_introspection(&Request { admin: false }));
# assert!(Api.allow_introspection(&Request { admin: true }));
```

Denials reject the entire operation before any resolver runs and return HTTP
403 with `introspection_disabled`. To remove introspection completely at build
time, set `.introspection(false)` in `build.rs`.

## Check the guard

Query `secret` with `Request { admin: false }`. Expect a field error with
`extensions.code` set to `forbidden`. With `admin: true`, the resolver can run.
Guards apply only to fields execution reaches.

## Related guides

- Look up `FieldInfo`, directive views, and `ResponsePolicy` in
  [Build compiler and generated API](../reference/compiler.md).
