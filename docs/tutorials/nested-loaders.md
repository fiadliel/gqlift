# Batch nested reads with a second loader

Add a teams loader alongside the people loader. You will combine them in a
named set and resolve both people's team with one backend lookup.

## Before you begin

Complete [Batch your backend reads](batch-reads.md). Use the same
`hello-api` crate and run all Cargo commands from its directory. Keep the server
stopped while editing.

Keep the schema, operation, store, CLI, and `PeopleSource` unchanged. The CLI
currently prints one people batch and two direct team lookups.

## 1. Define the teams source

Create `src/teams_source.rs`:

<!-- snippet: teams-source -->
```rust
use std::sync::Arc;
use gqlift_loader::{Source, SourceRows};
use super::store::{Store, Team};

pub struct TeamsSource(pub Arc<Store>);

impl Source for TeamsSource {
    type Context = ();
    type Key = String;
    type Value = Team;
    type Error = gqlift::ResolverError;

    async fn fetch(
        &self,
        (): &(),
        keys: &[String],
    ) -> SourceRows<String, Team, Self::Error> {
        println!("teams batch: {keys:?}");
        Ok(keys.iter().filter_map(|id| {
            self.0.teams.get(id).cloned().map(|team| (id.clone(), Ok(team)))
        }).collect())
    }
}
```

## 2. Declare a loader set

To drive two loaders together, use `loaders!` to declare a named set. Its
`people` and `teams` fields will be available through `cx.loaders` once you
bind the set to `Schema::Loaders`.

Add the following to `src/lib.rs` after the imports and module declarations:

<!-- snippet: two-imports -->
```rust
use gqlift_loader::loaders;
use teams_source::TeamsSource;

mod teams_source;

loaders! {
    pub struct Loaders {
        pub people: Loader<PeopleSource>,
        pub teams: Loader<TeamsSource>,
    }
}
```

## 3. Bind the team handle

Replace the `schema::Schema` implementation to use the set. Team reads will now
return `Loaded<Team>`, so update `ModelTeam` too:

<!-- snippet: two-models -->
```rust
impl schema::Schema for Api {
    type Request = ();
    type Loaders = Loaders;
    type ModelPerson = Loaded<Person>;
    type ModelTeam = Loaded<Team>;
}
```

## 4. Route reads through the named loaders

Replace the `schema::objects::Query` implementation to access the people loader
through its new name, `cx.loaders.people`:

<!-- snippet: two-query -->
```rust
impl schema::objects::Query for Api {
    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::People<'a, Self>,
    ) -> gqlift::Result<Vec<Loaded<Person>>> {
        Ok(try_rows(
            cx.args.ids.iter().map(|id| cx.loaders.people.load_ref(id.as_ref())),
        ).await?)
    }
}
```

Replace the `schema::objects::Person` implementation to use the teams loader:

<!-- snippet: loaded-person -->
```rust
impl schema::objects::Person for Api {
    schema::objects::person::fields!(id, name);

    async fn resolve_team<'a>(
        &'a self,
        cx: schema::objects::person::Team<'a, Self>,
    ) -> gqlift::Result<Loaded<Team>> {
        Ok(cx.loaders.teams.load_ref(&cx.parent.team_id).await?)
    }
}
```

## 5. Construct both loaders

Replace the `impl Api` block to construct both loaders:

<!-- snippet: two-context -->
```rust
impl Api {
    pub fn context(&self) -> ResolverContext<(), Loaders> {
        ResolverContext::new((), Loaders {
            people: Loader::new(PeopleSource(Arc::clone(&self.store))),
            teams: Loader::new(TeamsSource(Arc::clone(&self.store))),
        })
    }
}
```

## 6. Observe the shared team lookup

Run the example again:

```sh
cargo run -p hello-api --example loading
```

Before the same JSON response, you now see:

```text
people batch: ["1", "2"]
teams batch: ["research"]
```

The two person resolvers request the same team, and the teams source receives
its key once. You have progressed from direct reads to one loader, then composed
two loaders without changing the GraphQL query or response.

## 7. Query the HTTP server

The HTTP handler already calls `app.api.context()`. With your changes, that
method constructs fresh loaders for each request.

Start the server in your project terminal:

```sh
cargo run -p hello-api
```

Wait for the endpoint message and leave this terminal open. In a second terminal,
send the same people query:

```sh
curl --silent --show-error http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"{ people(ids: [\"1\", \"2\"]) { name team { name } } }"}'
```

Expected response:

```json
{"data":{"people":[{"name":"Ada","team":{"name":"Research"}},{"name":"Grace","team":{"name":"Research"}}]}}
```

In the server terminal, each request prints one people batch and one teams batch.
Press **Ctrl+C** in that terminal to stop the server.

## Next steps

You have built an API from its schema, served it over HTTP, compiled an
operation, returned domain models, and batched reads across nested fields.
For further tasks, choose the guide that matches your application:

- Add writes with [Transact compound mutations](../how-to/transact-mutations.md).
- Explore the [People example](../../examples/people/README.md) to see tenant
  context, mutations, subscriptions, and fixed REST endpoints together.
- Read [What a loader does](../explanation/batching-and-mutations.md#what-a-loader-does)
  for the definition, the N+1 problem, and why loaders have a dedicated API slot.
- Adapt the pattern to your backend in
  [Batch backend reads](../how-to/batch-reads.md).
- Explore [Application state, models, and borrowing](../explanation/state-and-borrowing.md)
  for model bindings and state ownership.
