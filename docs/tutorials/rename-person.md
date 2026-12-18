# Rename a person with a mutation

Change a person's name, read it back in a separate request, and see what
happens when a client sends a blank name.

Start with the [Axum quickstart](http-quickstart.md). Stop the server with
**Ctrl+C**. In `people-api`, keep `Cargo.toml` and `build.rs` unchanged.
This lesson replaces the quickstart's schema and server. If you've already
extended them, save your changes first.

## 1. Describe the change

Replace `schema.graphql` with this schema.

<!-- snippet: schema -->
```graphql
type Query { people: [Person!]! }
type Person { id: ID! name: String! }

input RenameInput {
  id: ID!
  name: String!
}

type Mutation {
  renamePerson(input: RenameInput!): Person!
}
```

The client sends a `RenameInput` with the person's ID and new name.
The mutation returns a `Person` so the client can choose which fields to
read after the change.

## 2. Share the list across requests

The quickstart builds a new list every time you ask for people. To keep
changes between requests, move the list onto `Api`. A `Mutex` lets one
request at a time read or change the list. Restarting the server resets it.

Replace `src/main.rs` with this file.

<!-- snippet: http-main -->
```rust,no_run
use std::sync::{Mutex, MutexGuard};

use gqlift::ResolverError;
use gqlift_axum::Resolver;
use schema::objects::{mutation, person, query};

mod schema {
    gqlift::include_schema!();
}

struct Api {
    people: Mutex<Vec<Person>>,
}

#[derive(Clone)]
struct Person {
    id: String,
    name: String,
}

impl Api {
    fn people(&self) -> gqlift::Result<MutexGuard<'_, Vec<Person>>> {
        self.people.lock().map_err(|_| {
            ResolverError::new("The directory is unavailable.", "directory_unavailable")
        })
    }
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
        Ok(self.people()?.clone())
    }
}

impl mutation::Resolvers for Api {
    async fn resolve_rename_person(
        &self,
        cx: mutation::context::RenamePerson<'_, Self>,
    ) -> gqlift::Result<Person> {
        let input = cx.args.input;
        let name = input.name.trim();
        if name.is_empty() {
            return Err(ResolverError::new("Enter a name.", "name_required"));
        }

        let mut people = self.people()?;
        let person = people.iter_mut()
            .find(|person| person.id == input.id.as_ref())
            .ok_or_else(|| ResolverError::new("Person not found.", "not_found"))?;
        person.name = name.to_owned();
        Ok(person.clone())
    }
}

impl person::Resolvers for Api {
    person::fields!(id, name);
}

fn app() -> Result<axum::Router, gqlift_axum::ServerError> {
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()?;
    let api = Api {
        people: Mutex::new(vec![
            Person { id: "1".into(), name: "Ada".into() },
            Person { id: "2".into(), name: "Grace".into() },
        ]),
    };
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

## 3. Change Ada's name

From `people-api`, start the server and leave this terminal open.

```sh
cargo run
```

When the server prints the URL, run this command in a second terminal.

<!-- snippet: http-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"mutation { renamePerson(input: { id: \"1\", name: \"Ada Lovelace\" }) { name } }"}'
```

The mutation returns the new name.

<!-- snippet: http-response -->
```json
{"data":{"renamePerson":{"name":"Ada Lovelace"}}}
```

## 4. Read the list again

In the second terminal, send the original query.

<!-- snippet: read-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ people { id name } }"}'
```

Ada's name has changed. Grace's name is still the same.

<!-- snippet: read-response -->
```json
{"data":{"people":[{"id":"1","name":"Ada Lovelace"},{"id":"2","name":"Grace"}]}}
```

## 5. Try a blank name

In the same terminal, send a name that contains only a space.

<!-- snippet: blank-query -->
```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"mutation { renamePerson(input: { id: \"1\", name: \" \" }) { name } }"}'
```

Look for `Enter a name.` and the code `name_required` in `errors`. GraphQL
accepts a space as a string. Your resolver checks that the name contains
more than whitespace before it changes the list.

Repeat the query from step 4. You should still see Ada Lovelace.
Stop the server with **Ctrl+C**.

For updates where clients can leave fields out, see
[how Gqlift handles missing inputs](../explanation/input-values.md).
