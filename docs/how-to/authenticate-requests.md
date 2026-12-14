# Use an authenticated identity in GraphQL resolvers

Pass the identity your Axum middleware has verified to Gqlift. Resolvers
can then read the current user's details from `cx.request`, and field guards
can check permissions before a resolver runs.

## Before you begin

Start with the [Axum quickstart](../tutorials/http-quickstart.md) and an
authentication layer that checks a session or access token. Keep that layer
on the `/graphql` route. It should reject missing or invalid credentials
before the handler reads the request body. If you also serve public fields,
start here and then [allow anonymous access to selected fields](#allow-anonymous-access-to-selected-fields).

## 1. Choose what resolvers can read

In `src/main.rs`, define a request type for the verified details your
application uses. If you already have one, use it in place of `Viewer`.

<!-- snippet: viewer -->
```rust
#[derive(Clone)]
struct Viewer {
    id: String,
    scopes: std::collections::HashSet<String>,
    acr: Option<String>,
}
```

A scope names a permission, such as `people:email`. The authentication
context class reference (`acr`) identifies how the user authenticated.
Use the values your identity provider defines.

Have your middleware insert the verified `Viewer` into the HTTP request
with `request.extensions_mut().insert(viewer)`. Keep tokens and session
cookies in the authentication layer. Don't take permissions from GraphQL
arguments or client-supplied identity headers.

In `impl schema::Schema for Api`, change `type Request = ();` to
`type Request = Viewer;`. Keep `type Loaders = ();` for the quickstart.

## 2. Pass the identity to Gqlift

In `src/main.rs`, replace the quickstart's `app` function with the following
handler and router. Keep the existing `use gqlift_server::Resolver;` import.

<!-- snippet: auth-imports -->
```rust
use std::sync::Arc;

use axum::{Extension, Router, extract::State, routing::get};
use gqlift::ResolverContext;
use gqlift_axum::{GraphqlRequest, GraphqlResponse};
```

Extract the verified identity before reading the GraphQL request.

<!-- snippet: required-handler -->
```rust
async fn graphql(
    State(resolver): State<Arc<Resolver<schema::Definition>>>,
    Extension(viewer): Extension<Viewer>,
    request: GraphqlRequest,
) -> GraphqlResponse {
    let context = ResolverContext::new(viewer, ());
    request.execute(&resolver, &Api, &context).await
}
```

Use the same handler for GET and POST requests.

<!-- snippet: auth-app -->
```rust
fn app() -> Result<Router, gqlift_server::Error> {
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()?;
    Ok(Router::new()
        .route("/graphql", get(graphql).post(graphql))
        .with_state(Arc::new(resolver)))
}
```

In `main`, apply your existing middleware to the router returned by `app()?`
before passing it to `axum::serve`. For example, if your layer is named
`auth`, use `let router = app()?.layer(auth);`.

Keep `GraphqlRequest` last because it reads the body. If your application
uses an extractor that returns a verified identity, use that extractor in
place of `Extension(viewer)`. If you use loaders, create
[fresh loaders for each request](batch-reads.md) in place of `()`.

## 3. Check the route

Send the [quickstart query](../tutorials/http-quickstart.md#4-query-the-server)
with your usual credentials, then repeat it without them.

- With valid credentials, you should get Ada and Grace. In a resolver,
  `cx.request.id` identifies the caller.
- Without credentials, your authentication layer should reject the request
  before the resolver runs. If you get HTTP 500 for a missing `Extension`,
  check that the layer runs on this route and inserts the exact `Viewer` type.

To require more than sign-in, [check scopes and authentication strength](authorize-fields.md#check-scopes-and-authentication-strength).

## Allow anonymous access to selected fields

If your API serves both public and private data, require sign-in for every
application field unless you mark it `@public`. New fields then start out protected.

### Mark public fields in the schema

Declare `@public` in `schema.graphql`. In this example, anyone can read
`greeting`. Only a signed-in caller can read `viewerId`.

<!-- snippet: public-schema -->
```graphql
directive @public on FIELD_DEFINITION

type Query {
  greeting: String! @public
  viewerId: ID
}
```

In `build.rs`, [enable field guards](authorize-fields.md#2-enable-field-guards-in-buildrs)
with `.authorize_field(true)`. The directive only marks a field. The guard
below enforces the rule.

### Let requests without credentials reach the guard

If a request has no credentials, let it reach the handler without a
`Viewer`. Keep rejecting invalid or expired credentials, even for public
fields.

Replace the `graphql` handler in `src/main.rs`. Keep the same router and
imports. The optional extractor gives the guard `None` for anonymous callers.

<!-- snippet: optional-handler -->
```rust
async fn graphql(
    State(resolver): State<Arc<Resolver<schema::Definition>>>,
    viewer: Option<Extension<Viewer>>,
    request: GraphqlRequest,
) -> GraphqlResponse {
    let context = ResolverContext::new(viewer.map(|Extension(user)| user), ());
    request.execute(&resolver, &Api, &context).await
}
```

### Require sign-in by default

Set `type Request = Option<Viewer>;` in your existing `schema::Schema`
implementation and add `authorize_field`. Keep your application's model and
loader types.

<!-- snippet: public-guard -->
```rust
impl schema::Schema for Api {
    type Request = Option<Viewer>;
    type Loaders = ();

    fn allow_introspection(&self, viewer: &Option<Viewer>) -> bool {
        viewer.is_some()
    }

    fn authorize_field(
        &self,
        viewer: &Option<Viewer>,
        field: &'static schema::FieldInfo,
        _response: &gqlift::ResponsePolicy,
    ) -> gqlift::Result<()> {
        if viewer.is_none()
            && field.name != "__typename"
            && field.directives()?.public.is_none()
        {
            return Err(gqlift::ResolverError::new(
                "Sign in to continue.",
                "unauthenticated",
            ));
        }
        Ok(())
    }
}
```

Some GraphQL clients add `__typename` to queries automatically. This guard
lets anonymous callers read the type name. Because `__typename` is non-null,
denying it at the root would make all of `data` null, including `greeting`.

The separate [`allow_introspection` check](authorize-fields.md#5-gate-schema-introspection-per-request-optional)
requires sign-in for `__schema` and `__type`.

The guard checks each field separately. If a public field returns an object,
mark each child field you want anonymous callers to read. A public parent
doesn't make its children public.

If you also check scopes or authentication strength, keep those checks for
protected fields after the sign-in check. Reserve `@public` for fields that
need no credentials.

### Check both kinds of access

In the `viewerId` resolver, use `cx.request.as_ref()` to borrow the viewer.
The guard runs before the resolver. First, send `{ __typename greeting }`
without credentials. You should get `"Query"` and the greeting with no errors.
Then run `{ greeting viewerId }` with each of these credentials.

| Credentials | Expected result |
| --- | --- |
| None | The greeting, a null `viewerId`, and an error with code `unauthenticated` at `["viewerId"]`. |
| Valid | The greeting and the caller's ID. |
| Invalid | The middleware rejects the whole request before execution. |

The example makes `viewerId` nullable so the greeting survives a denied
request for the ID. See [how null propagation works](../explanation/errors-and-nulls.md#how-null-propagation-works).
