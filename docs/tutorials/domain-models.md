# Return domain models

Replace the greeting with a query for people and their teams. You will bind
GraphQL object types to plain Rust structs and resolve a field using its parent
model. This lesson reads directly from an in-memory store.

## Before you begin

Complete [Compile an operation](compiled-operations.md). Use the same
`hello-api` crate and run all commands from its directory. Keep the server stopped
while you change the schema and application code together.

You don't need a database or any new dependencies. Keep the existing `build.rs`;
it already reads `schema.graphql` and `operations.graphql`.

## 1. Define people and teams

Replace `schema.graphql` with the following schema. `Person` and `Team` are
object types: a query can select their individual fields. `ID` identifies a
record and is represented as a string here. Square brackets mark a list;
`[Person!]!` is a non-null list whose items are also non-null.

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
on the same team. Each lookup returns a model or a `ResolverError`; its `new`
constructor takes a public message and an error code:

<!-- snippet: loading-store -->
```rust
use std::collections::HashMap;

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
            .map(|(id, name)| (id.into(), Person {
                id: id.into(), name: name.into(), team_id: "research".into(),
            }))
            .collect();
        let team = Team { id: "research".into(), name: "Research".into() };
        Self { people, teams: [(team.id.clone(), team)].into() }
    }

    pub fn person(&self, id: &str) -> gqlift::Result<Person> {
        println!("person: {id}");
        self.people.get(id).cloned().ok_or_else(|| {
            gqlift::ResolverError::new("Person not found", "missing_record")
        })
    }

    pub fn team(&self, id: &str) -> gqlift::Result<Team> {
        println!("team: {id}");
        self.teams.get(id).cloned().ok_or_else(|| {
            gqlift::ResolverError::new("Team not found", "missing_record")
        })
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
use store::{Person, Store, Team};

pub mod store;

pub mod schema {
    gqlift::include_schema!();
}

pub struct Api {
    pub store: Arc<Store>,
}
```

The generated `Schema` trait has a `ModelPerson` associated type for the Rust
value returned by a field of GraphQL type `Person`. `ModelTeam` does the same
for `Team`. Bind them to the structs you just created.

In `resolve_people`, `cx.args.ids` contains the requested IDs. Use `as_ref()`
to pass each ID to the store as `&str`:

<!-- snippet: zero-bindings -->
```rust
impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
    type ModelPerson = Person;
    type ModelTeam = Team;
}

impl schema::objects::Query for Api {
    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::People<'a, Self>,
    ) -> gqlift::Result<Vec<Person>> {
        cx.args.ids.iter().map(|id| self.store.person(id.as_ref())).collect()
    }
}
```

For a field on `Person`, `cx.parent` refers to the person returned by the query
resolver. Use its `team_id` to look up that person's team.

The generated `fields!(id, name)` macro implements scalar resolvers by reading
the matching model members. Use it for both object types:

<!-- snippet: direct-person -->
```rust
impl schema::objects::Person for Api {
    schema::objects::person::fields!(id, name);

    async fn resolve_team<'a>(
        &'a self,
        cx: schema::objects::person::Team<'a, Self>,
    ) -> gqlift::Result<Team> {
        self.store.team(&cx.parent.team_id)
    }
}
```

<!-- snippet: team-fields -->
```rust
impl schema::objects::Team for Api {
    schema::objects::team::fields!(id, name);
}
```

Add a method to create the execution context. `ResolverContext::new(request,
loaders)` takes the two resources in that order. Both are `()` at this stage:

<!-- snippet: zero-context -->
```rust
impl Api {
    pub fn context(&self) -> ResolverContext {
        ResolverContext::new((), ())
    }
}
```

## 4. Update the execution entry points

Delete `examples/cli.rs` and `examples/static.rs`. They query the greeting field,
which you replaced with `people` in this lesson.

In `src/main.rs`, replace `api: Arc::new(Api),` with this initializer:

<!-- snippet: model-server-api -->
```rust
api: Arc::new(Api {
    store: Arc::new(hello_api::store::Store::demo()),
}),
```

In the `graphql` handler, replace the context declaration with:

<!-- snippet: model-server-context -->
```rust
let context = app.api.context();
```

Remove the unused `use gqlift::ResolverContext;` import from `src/main.rs`.
The server now shares the store through `Api` and creates its execution context
through the same method as the CLI. Keep this call when you add loaders later.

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
    println!("{}", std::str::from_utf8(&response.body)?);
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
