# Return domain models

Replace the greeting with people and teams. You'll return plain Rust structs
and read a person's team through its parent model. An in-memory store keeps
the focus on resolvers; there's no database to set up.

## Before you begin

Complete [Compile an operation](compiled-operations.md). Use the same
`hello-api` crate and run all commands from its directory. Keep the server stopped
while you change the schema and application code together.

You don't need a database or any new dependencies. Keep the existing `build.rs`;
it already reads `schema.graphql` and `operations.graphql`.

## 1. Define people and teams

Replace `schema.graphql` with the schema below:

- `Person` and `Team` are objects whose fields clients can select.
- `ID` identifies a record and uses a string here.
- `[Person!]!` is a list that can't be null or contain null items.

<!-- snippet: loading-schema -->
```graphql
type Query {
  people(ids: [ID!]!): [Person!]!
}

type Person {
  id: ID!
  name: String!
  team: Team!
}

type Team {
  id: ID!
  name: String!
}
```

Replace `operations.graphql` with this operation:

<!-- snippet: loading-operation -->
```graphql
query People {
  people(ids: ["1", "2"]) {
    name
    team { name }
  }
}
```

## 2. Create the store

Create `src/store.rs` with plain Rust models and a store seeded with two people
on the same team. Import the resolver prelude to use `.resolver_err()` on
the result of each lookup. If the ID is missing, the client receives the
message and code you supply.

<!-- snippet: loading-store -->
```rust
use std::collections::HashMap;

use gqlift::prelude::*;

#[derive(Clone)]
pub struct Person {
    pub id: String,
    pub name: String,
    pub team_id: String,
}

#[derive(Clone)]
pub struct Team {
    pub id: String,
    pub name: String,
}

pub struct Store {
    pub people: HashMap<String, Person>,
    pub teams: HashMap<String, Team>,
}

impl Store {
    pub fn demo() -> Self {
        let people = [("1", "Ada"), ("2", "Grace")]
            .into_iter()
            .map(|(id, name)| {
                (
                    id.into(),
                    Person {
                        id: id.into(),
                        name: name.into(),
                        team_id: "research".into(),
                    },
                )
            })
            .collect();
        let team = Team {
            id: "research".into(),
            name: "Research".into(),
        };
        Self {
            people,
            teams: [(team.id.clone(), team)].into(),
        }
    }

    pub fn person(&self, id: &str) -> gqlift::Result<Person> {
        println!("person: {id}");
        self.people
            .get(id)
            .cloned()
            .resolver_err("Person not found", "missing_record")
    }

    pub fn team(&self, id: &str) -> gqlift::Result<Team> {
        println!("team: {id}");
        self.teams
            .get(id)
            .cloned()
            .resolver_err("Team not found", "missing_record")
    }
}
```

## 3. Bind the models and resolve fields

Replace `src/lib.rs` with the following blocks, in order.

First, declare the modules and API type. An `Arc<Store>` lets the API and, later,
the loader sources share the store:

<!-- snippet: loading-api -->
```rust
use std::sync::Arc;
use gqlift::ResolverContext;
use schema::objects::{person, query, team};
use store::{Person, Store, Team};

pub mod store;

pub mod schema {
    gqlift::include_schema!();
}

pub struct Api {
    pub store: Arc<Store>,
}
```

Keep `Request` and `Loaders` on `schema::Schema`. The greeting example needed
only the query root. This schema also returns `Person` and `Team`, so implement
`schema::Models` on `Api`. In `type Person = Person;`, the name on the left
comes from the GraphQL schema and the name on the right is the Rust struct
you imported from `store`.

In `resolve_people`, iterate over the requested IDs and pass each one directly
to the store. Rust coerces the borrowed ID to `&str`.

<!-- snippet: zero-bindings -->
```rust
impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::Models for Api {
    type Person = Person;
    type Team = Team;
}

impl query::Resolvers for Api {
    async fn resolve_people(
        &self,
        cx: query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        cx.args.ids.iter().map(|id| self.store.person(id)).collect()
    }
}
```

For a field on `Person`, `cx.parent` refers to the person returned by the query
resolver. Use its `team_id` to look up that person's team.

The generated `fields!(id, name)` macro implements scalar resolvers by reading
the matching model members. Use it for both object types:

<!-- snippet: direct-person -->
```rust
impl person::Resolvers for Api {
    person::fields!(id, name);

    async fn resolve_team(
        &self,
        cx: person::context::Team<'_, Self>,
    ) -> gqlift::Result<Team> {
        self.store.team(&cx.parent.team_id)
    }
}
```

<!-- snippet: team-fields -->
```rust
impl team::Resolvers for Api {
    team::fields!(id, name);
}
```

Add a method to create the execution context. Use `ResolverContext::empty()`
because the resolvers need neither request data nor loaders yet.

<!-- snippet: zero-context -->
```rust
impl Api {
    pub fn context(&self) -> ResolverContext {
        ResolverContext::empty()
    }
}
```

## 4. Update the execution entry points

Delete `examples/cli.rs` and `examples/static.rs`. They query the greeting field,
which you replaced with `people` in this lesson.

Replace `src/main.rs` with this server. Call `Api::context` from
`router_with_context` so the router creates a context for each request.
The API and store stay shared, and GET, HEAD, and POST still work at `/graphql`.

<!-- snippet: model-server -->
```rust,no_run
use std::sync::Arc;

use gqlift_server::{ErrorDisclosure, Resolver};
use hello_api::{Api, schema, store::Store};
use snafu::{ResultExt, Whatever};

fn app() -> Result<axum::Router, Whatever> {
    let api = Api { store: Arc::new(Store::demo()) };
    let resolver = Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .error_disclosure(ErrorDisclosure::Detailed)
        .build()
        .whatever_context("Could not initialize the GraphQL resolver")?;
    Ok(gqlift_axum::router_with_context(api, resolver, |api, _| api.context()))
}

#[snafu::report]
#[tokio::main]
async fn main() -> Result<(), Whatever> {
    let router = app()?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .whatever_context("Could not bind the HTTP listener")?;
    println!("GraphQL endpoint: http://127.0.0.1:3000/graphql");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .whatever_context("The HTTP server failed")?;
    Ok(())
}
```

When you add loaders later, only `Api::context` needs to know how to construct them.

Create `examples/loading.rs`:

<!-- snippet: loading-cli -->
```rust
use std::sync::Arc;
use hello_api::{Api, schema::operations::people, store::Store};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let api = Api { store: Arc::new(Store::demo()) };
    let context = api.context();
    let response = futures::executor::block_on(people::run(
        &api, &context, &serde_json::json!({}),
    ))?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&response.body)?,
        serde_json::json!({"data":{"people":[
            {"name":"Ada","team":{"name":"Research"}},
            {"name":"Grace","team":{"name":"Research"}}
        ]}}),
    );
    println!("{}", response.body_str()?);
    Ok(())
}
```

## 5. Query the objects

Run the example:

```sh
cargo run -p hello-api --example loading
```

Expected application output:

```text
person: 1
person: 2
team: research
team: research
{"data":{"people":[{"name":"Ada","team":{"name":"Research"}},{"name":"Grace","team":{"name":"Research"}}]}}
```

The query resolver returns each `Person`. Its child resolvers read the person's
fields and look up its `Team`. Notice that the team lookup runs twice for the
same key.

## Next steps

Continue with [Batch your backend reads](batch-reads.md). You will run
this same query after adding loaders and compare the number of store lookups.

For more about model bindings and state ownership, read
[Application state, models, and borrowing](../explanation/state-and-borrowing.md).
