# Authorize fields with guards and directives

Protect fields with a shared authorization hook. Mark them with a schema
directive, then check the caller's permissions in `Schema::authorize_field`.

## Prerequisites

Start with generated Gqlift bindings and [authenticate the caller](authenticate-requests.md).
The synchronous guard in this guide checks permissions already in
`Schema::Request`. The first example uses an `admin` flag.

If you need to fetch permissions during execution,
[check field permissions with a loader](authorize-with-loaders.md).

- To require sign-in by default, [mark only public fields with `@public`](authenticate-requests.md#allow-anonymous-access-to-selected-fields).
- To restrict what signed-in callers can read, [check scopes and authentication strength](#check-scopes-and-authentication-strength).

## 1. Annotate fields with custom directives

Declare a directive in `schema.graphql` and apply it to the fields you want to
protect:

<!-- snippet: guard-schema -->
```graphql
directive @auth on FIELD_DEFINITION
directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION
type Query { secret: String @auth @semanticNonNull }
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
#     async fn resolve_secret<'a>(&'a self, _: schema::objects::query::context::Secret<'a, Self>) -> gqlift::Result<std::borrow::Cow<'a, str>> { Ok("secret".into()) }
# }
```

Keep `authorize_field` pure and repeatable:

- Avoid logging, metering, or mutating state inside the guard; Gqlift may
  repeat or share guard checks depending on query shape.
- Contributing cache constraints to `response: &gqlift::ResponsePolicy` is
  idempotent and safe inside the guard.
- If the rule depends on the parent or field arguments,
  [check access to the record](authorize-records.md) in the resolver or the
  service it calls.

If your policy also checks directives on interface fields, call
`schema::directives::metadata()?.interface_fields(field.coordinate)`.
For example, `Person.id` can implement `Node.id`. See how to
[combine permissions from both fields](document-endpoint-security.md#share-the-scope-rule).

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
403 with `introspection_disabled`. To omit `__schema` and `__type` at build
time, set `.introspection(false)` in `build.rs`.

Field guards also run on introspection fields. If your guard denies fields
by default, see [Control schema introspection](control-schema-introspection.md)
to allow schema browsing for selected callers.

## Check the guard

Query `secret` with `Request { admin: false }`. Expect a field error with
`extensions.code` set to `forbidden`. With `admin: true`, the resolver can run.
Guards apply only to fields execution reaches.

If a guarded field always has a value on success, use
[`@semanticNonNull`](../reference/errors.md#semantic-non-nullability-semanticnonnull).
A denial leaves the rest of the response intact. With `secret: String!`,
the default [`onError: PROPAGATE`](../explanation/errors-and-nulls.md#client-selected-error-behavior-onerror)
would null the parent and, here, all of `data`. Clients can opt into
`onError: NULL` to keep the error at the field.

## Check scopes and authentication strength

If you use the [`Viewer` request type](authenticate-requests.md#1-choose-what-resolvers-can-read),
you can check permissions and authentication strength separately. For
example, you might require permission to read an email address and a
stronger sign-in to read a phone number.

Declare the directives in `schema.graphql` and annotate the protected fields.
Here, `mfa` is an example value for the authentication context (`acr`).
Use a value your identity provider recognizes.

<!-- snippet: access-schema -->
```graphql
directive @requiresScope(name: String!) on FIELD_DEFINITION
directive @requiresAcr(value: String!) on FIELD_DEFINITION

type Query {
  displayName: String!
  email: String @requiresScope(name: "people:email")
  phone: String @requiresAcr(value: "mfa")
}
```

Enable `.authorize_field(true)` in `build.rs` and implement the three query
fields as usual. Add this guard to your `schema::Schema` implementation,
keeping any model and loader types your application uses.

<!-- snippet: access-guard -->
```rust
impl schema::Schema for Api {
    type Request = Viewer;
    type Loaders = ();

    fn authorize_field(
        &self,
        viewer: &Viewer,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        let rules = field.directives()?;
        if let Some(scope) = &rules.requires_scope
            && !viewer.scopes.contains(scope.name.as_ref())
        {
            return Err(gqlift::ResolverError::builder()
                .message("You need permission to read this field.")
                .code("insufficient_scope")
                .extension("scope", scope.name.to_string())
                .build());
        }
        if let Some(acr) = &rules.requires_acr
            && viewer.acr.as_deref() != Some(acr.value.as_ref())
        {
            return Err(gqlift::ResolverError::builder()
                .message("Sign in with stronger authentication.")
                .code("insufficient_user_authentication")
                .extension("requiredAcr", acr.value.to_string())
                .build());
        }
        Ok(())
    }
}
```

This guard allows signed-in callers to read unmarked fields. It compares whole scope names and
requires an exact `acr` match. A missing `acr` fails the check.

Try `{ displayName email phone }` with a caller who has `people:email` but
hasn't signed in with `mfa`. Expect a name and email, a null `phone`, and
an error with `path: ["phone"]` and `extensions.requiredAcr` set to `mfa`.
With `mfa` and no email scope, only `email` should fail.

## Choose what to tell the client

- If the entire request needs authentication, let your HTTP middleware
  reject it and send any authentication challenge before execution.
- If one field needs extra access, use [GraphQL error extensions](handle-errors.md#add-public-extensions-to-an-error).
  The client can use the error path to identify the field and still show
  the data it received. These extensions don't set `WWW-Authenticate`.
- If the requirement itself is private, return
  `gqlift::ResolverError::new("Access denied.", "forbidden")` instead.

The codes and extension names above are part of your application's API.
Only include details you're willing to share with the caller.

## Related guides

- Look up `FieldInfo`, directive views, and `ResponsePolicy` in
  [Build compiler and generated API](../reference/compiler.md).
