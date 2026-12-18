# Build a REST API with OpenAPI

You'll serve `GET /people/1` with Axum and publish an OpenAPI 3.1 document
at `/openapi.json`. Clients send an ordinary HTTP request and receive JSON.

```json
{"id":"1","name":"Ada"}
```

You'll use GraphQL files to describe the data and choose the response fields
at build time. The server won't expose a GraphQL endpoint.

You'll need Rust 1.100 or later and `curl`. You can start here without
completing another lesson.

## 1. Create the project

Run these commands in the directory where you keep your Rust projects.

```sh
cargo new people-rest
cd people-rest
```

Work in `people-rest` for the rest of the lesson. Replace `Cargo.toml` with
the following manifest. The `openapi` feature enables the Axum endpoint router.

<!-- snippet: rest-manifest -->
```toml
[package]
name = "people-rest"
version = "0.1.0"
edition = "2024"

[dependencies]
axum = { version = "0.8", default-features = false, features = ["http1", "tokio"] }
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["openapi"] }
gqlift-openapi = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
tokio = { version = "1.54", features = ["macros", "rt-multi-thread", "net"] }

[build-dependencies]
gqlift-build = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

## 2. Choose the response fields

Create `schema.graphql` beside `Cargo.toml`. A person has an ID and a name.
The `!` means a value is required. The lookup can return no person, so
`person` returns `Person` without a `!`.

<!-- snippet: schema -->
```graphql
type Query {
  person(id: ID!): Person
}

type Person {
  id: ID!
  name: String!
}
```

Create `operations.graphql` in the same directory. This operation names the
lookup, takes an ID, and selects the two fields to send back.

<!-- snippet: rest-operations -->
```graphql
query GetPerson($id: ID!) {
  person(id: $id) { id name }
}
```

## 3. Map the lookup to a URL

Create `build.rs` beside `Cargo.toml`. The path parameter `{id}` supplies
`$id`. The projection selects `person` as the entire JSON body. If the
lookup finds no match, the endpoint returns an empty `404` response.

<!-- snippet: rest-build -->
```rust,no_run
use gqlift_build::{
    Compiler,
    endpoints::{Endpoint, Method, Response},
};

fn main() {
    Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .endpoints(vec![
            Endpoint::builder()
                .operation("GetPerson")
                .name("by_id")
                .method(Method::Get)
                .path("/people/{id}")
                .projection("person")
                .on_null(Response::empty(404).description("Person not found"))
                .build(),
        ])
        .build()
        .compile_or_exit();
}
```

Run the build while `src/main.rs` still contains Cargo's starter program.

```sh
cargo build
```

A successful build means Gqlift accepted the operation and route. It also
generated the `by_id()` constructor you'll use to register the route.

## 4. Serve the lookup

Replace `src/main.rs` with the following code. A resolver is a function that
supplies a field's value. You'll write the lookup yourself and use
`person::fields!` to read `id` and `name` from the Rust struct.
The `schema::Models` implementation tells Gqlift which struct backs `Person`.
The `schema::Schema` implementation sets request data and loaders to `()`,
so the route can use `EndpointHandler::empty()`.

<!-- snippet: rest-main -->
```rust,no_run
use gqlift_axum::{EndpointHandler, EndpointRouter, RouteOptions};
use gqlift_openapi::Document;
use schema::objects::{person, query};

mod schema {
    gqlift::include_schema!();
}

#[derive(Clone)]
struct Api;

struct Person {
    id: String,
    name: String,
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
}

impl person::Resolvers for Api {
    person::fields!(id, name);
}

impl query::Resolvers for Api {
    async fn resolve_person<'a>(
        &'a self,
        cx: query::context::Person<'a, Self>,
    ) -> gqlift::Result<Option<Person>> {
        Ok((cx.args.id == "1").then(|| Person {
            id: "1".into(),
            name: "Ada".into(),
        }))
    }
}

fn router() -> Result<axum::Router, Box<dyn std::error::Error>> {
    let handler = EndpointHandler::empty();
    let mut routes = EndpointRouter::builder()
        .document(Document::new("People API", "1.0.0"))
        .options(RouteOptions::default())
        .build()?;
    routes
        .route_with(schema::operations::get_person::endpoints::by_id()?, &handler)
        .call()?;

    Ok(routes.into_router()?.with_state(Api))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let app = router()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    axum::serve(listener, app).await?;
    Ok(())
}
```

Start the server and leave this terminal open.

```sh
cargo run
```

## 5. Check the HTTP responses

In a second terminal, request the person with ID `1`.

```sh
curl -sS http://127.0.0.1:3000/people/1
```

Check that you see Ada's record as shown at the start of the lesson.
Then try an unknown ID and print the status code.

```sh
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:3000/people/2
```

```text
404
```

Fetch the document that the router generated from the same route declaration.

```sh
curl -sS http://127.0.0.1:3000/openapi.json
```

Under `paths`, find `/people/{id}` and its `get` operation. Check that `id` is
a required path parameter and that `responses` includes both `200` and `404`.

Press **Ctrl+C** in the server terminal to stop it.

To handle updates or stream changes, see
[Expose compiled operations as REST endpoints](../how-to/expose-rest-endpoints.md).
