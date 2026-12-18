# Start a GraphQL server with Axum

Build a Rust service that returns two people at `/graphql`. You'll write one
resolver and use ordinary struct fields for the rest. You'll need Rust 1.100
or later, Git, and `curl`.

## 1. Create the project

```sh
cargo new people-api
cd people-api
```

Replace `Cargo.toml` with the following manifest. Gqlift is under development,
so the dependencies use the repository's `main` branch.

<!-- snippet: http-manifest -->
```toml
[package]
name = "people-api"
version = "0.1.0"
edition = "2024"

[dependencies]
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["interpreter"] }
gqlift-server = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
gqlift-axum = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
axum = { version = "0.8", default-features = false, features = ["http1", "tokio"] }
tokio = { version = "1.54", features = ["macros", "rt-multi-thread", "net"] }

[build-dependencies]
gqlift-build = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

## 2. Define the API

Create `schema.graphql` beside `Cargo.toml`.

<!-- snippet: schema -->
```graphql
type Query {
  people: [Person!]!
}

type Person {
  id: ID!
  name: String!
}
```

Create `build.rs` in the same directory. Cargo runs it to generate Rust
traits from the schema. The `interpreter` feature also enables generated
support for queries sent by clients.

<!-- snippet: http-build -->
```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .build()
        .compile_or_exit();
}
```

## 3. Implement the server

Replace `src/main.rs` with this file. The `people` resolver returns Rust
structs. The generated `fields!` macro reads their `id` and `name` members
when a client selects them.

<!-- snippet: http-main -->
```rust,no_run
use gqlift_server::Resolver;
use schema::objects::{person, query};

mod schema {
    gqlift::include_schema!();
}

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

impl query::Resolvers for Api {
    async fn resolve_people(
        &self,
        _cx: query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        Ok(vec![
            Person { id: "1".into(), name: "Ada".into() },
            Person { id: "2".into(), name: "Grace".into() },
        ])
    }
}

impl person::Resolvers for Api {
    person::fields!(id, name);
}

fn app() -> Result<axum::Router, gqlift_server::Error> {
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()?;
    Ok(gqlift_axum::router(Api, resolver))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let router = app()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    println!("Listening on http://127.0.0.1:3000/graphql");
    axum::serve(listener, router).await?;
    Ok(())
}
```

`schema::Schema` sets request data and loaders to `()` for this server.
`schema::Models` binds the GraphQL `Person` object to the Rust struct
returned by `resolve_people`. The `query` and `person` modules each have a `Resolvers` trait.
The `context` module defines the input types for resolvers. For example,
`query::context::People` is the input to `resolve_people`.
The `fields!` macro writes methods for fields that read model members.

The server accepts client query text because `app()` opts in with
`.runtime_documents(true)`. By default the resolver accepts only registered
operations.

## 4. Query the server

Run the server from `people-api` and leave this terminal open.

```sh
cargo run
```

When the server prints the URL, run this command in a second terminal.

<!-- snippet: http-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ people { id name } }"}'
```

You should see both people.

<!-- snippet: http-response -->
```json
{"data":{"people":[{"id":"1","name":"Ada"},{"id":"2","name":"Grace"}]}}
```

Try removing `id` from the query. The server now returns just the names.
Press **Ctrl+C** in the server terminal to stop it.

Next, [filter people by name](extend-http-server.md),
[search for people and teams](search.md), or [rename a person](rename-person.md).
Each lesson starts with the server you just built.

If your web app runs on another origin, [configure CORS](../how-to/configure-cors.md).
