# Extend your GraphQL server

Give clients a way to find people by name and ask for a personal greeting.
You'll add a field that reads a stored value and one that computes a value
when a client asks for it.

Start with the [Axum quickstart](http-quickstart.md). Stop the server with
**Ctrl+C** and keep working in `people-api`. Leave `Cargo.toml` and `build.rs`
as they are.

## 1. Add a filter and two fields

Replace `schema.graphql` with the following schema.

<!-- snippet: schema -->
```graphql
type Query {
  people(prefix: String): [Person!]!
}

type Person {
  id: ID!
  name: String!
  city: String!
  greeting: String!
}
```

The `prefix` argument is optional. A client that still sends
`{ people { id name } }` can keep using the same query.

## 2. Read the argument and build the greeting

Replace `src/main.rs` with the following file. Look for three changes.

- `resolve_people` reads the filter from `cx.args.prefix`.
- `fields!` reads `city` from each `Person`, just as it reads `name`.
- `resolve_greeting` combines a greeting shared by the server (`self.welcome`)
  with the current person's name (`cx.parent.name`).

<!-- snippet: http-main -->
```rust,no_run
use std::borrow::Cow;

use gqlift_axum::Resolver;
use schema::objects::{person, query};

mod schema {
    gqlift::include_schema!();
}

struct Api {
    welcome: String,
}

struct Person {
    id: String,
    name: String,
    city: String,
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
        cx: query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        let prefix = cx.args.prefix.into_option().unwrap_or_default();
        let people = [
            Person { id: "1".into(), name: "Ada".into(), city: "London".into() },
            Person { id: "2".into(), name: "Grace".into(), city: "New York".into() },
        ];
        Ok(people.into_iter().filter(|p| p.name.starts_with(prefix)).collect())
    }
}

impl person::Resolvers for Api {
    person::fields!(id, name, city);

    async fn resolve_greeting<'a>(
        &'a self,
        cx: person::context::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Owned(format!("{}, {}!", self.welcome, cx.parent.name)))
    }
}

fn app() -> Result<axum::Router, gqlift_axum::ServerError> {
    let api = Api { welcome: "Hello".into() };
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()?;
    Ok(gqlift_axum::router(api, resolver))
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

Gqlift distinguishes a missing argument from an explicit `null`.
Here, both mean “show everyone.” Calling [`into_option()`](../reference/compiler.md#input-presence)
lets you use an empty prefix in either case. Every name starts with that prefix.

The router shares one `Api` across requests. Each call to `resolve_greeting`
creates a new string, so it returns `Cow::Owned`. A resolver that reads an
existing string can [borrow it instead](../how-to/borrow-strings.md).

## 3. Ask for Grace's greeting

From `people-api`, start the server and leave this terminal open.

```sh
cargo run
```

When the server prints the URL, run this command in a second terminal.

<!-- snippet: http-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ people(prefix: \"Gr\") { city greeting } }"}'
```

Only Grace's name starts with `Gr`. Her name appears in the greeting even
though the client didn't ask for a separate `name` field.

<!-- snippet: http-response -->
```json
{"data":{"people":[{"city":"New York","greeting":"Hello, Grace!"}]}}
```

## 4. Try the original query

In the second terminal, run the quickstart query again.

```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ people { id name } }"}'
```

Without a prefix, the filter matches both people. Gqlift skips
`resolve_greeting` because this query doesn't select `greeting`.

```json
{"data":{"people":[{"id":"1","name":"Ada"},{"id":"2","name":"Grace"}]}}
```

Stop the server with **Ctrl+C**. To find the signature for your next field,
[inspect the generated Rust traits](../how-to/work-with-generated-code.md).
To split up `main.rs`, [organize your application](../how-to/organize-an-application.md).
