# Batch your backend reads

Combine the two person lookups into one backend call. You'll add a loader
and run the same query to see what changed.

## Before you begin

Complete [Return domain models](domain-models.md). Use the same `hello-api` crate
and run all Cargo commands from its directory. Keep the HTTP server stopped.

Your `examples/loading.rs` currently prints two person lookups and two team
lookups. Keep the schema, operation, store, CLI, and HTTP handler unchanged.

## 1. Define a batch source

A loader collects keys from your resolvers and passes them to a source in one
batch. Start by defining the source that reads people from the store.

Add `gqlift-loader` to `[dependencies]` in `Cargo.toml`:

```toml
gqlift-loader = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
```

Create `src/people_source.rs`. Its `Source` implementation defines the lookup:

- `Key = String` and `Value = Person` describe what you request and receive.
- `Context = ()` matches your empty request data.
- `Error` names the backend error type.
- `fetch` returns a batch result containing `(id, Ok(person))` for each record.
  An omitted key becomes a missing-record error.

Here, `fetch` reads the store's maps:

<!-- snippet: people-source -->
```rust
use std::sync::Arc;
use gqlift_loader::{Source, SourceRows};
use super::store::{Person, Store};

pub struct PeopleSource(pub Arc<Store>);

impl Source for PeopleSource {
    type Context = ();
    type Key = String;
    type Value = Person;
    type Error = gqlift::ResolverError;

    async fn fetch(
        &self,
        (): &(),
        keys: &[String],
    ) -> SourceRows<String, Person, Self::Error> {
        println!("people batch: {keys:?}");
        Ok(keys.iter().filter_map(|id| {
            self.0.people.get(id).cloned().map(|person| (id.clone(), Ok(person)))
        }).collect())
    }
}
```

## 2. Bind the loaded model

`Loader<PeopleSource>` wraps this source with a queue and cache.
`Loader::new(source)` creates an empty loader. A successful read returns a
`Loaded<Person>` shared handle, which lets your resolvers access the person's
fields as before.

Add the loader imports and module declaration to `src/lib.rs`:

<!-- snippet: one-imports -->
```rust
use gqlift_loader::{Loaded, Loader};
use people_source::PeopleSource;

mod people_source;
```

Replace the `schema::Schema` and `schema::Models` implementations. Use the single loader as
`Schema::Loaders` and bind `Models::Person` to its returned handle:

<!-- snippet: one-models -->
```rust
impl schema::Schema for Api {
    type Request = ();
    type Loaders = Loader<PeopleSource>;
}

impl schema::Models for Api {
    type Person = Loaded<Person>;
    type Team = Team;
}
```

## 3. Queue concurrent reads

Use `cx.loaders.load_ref` to request a person with a borrowed `&str` key.
The loader reuses a cached result or queues the key, then returns a
`Loaded<Person>` handle.

For one person, the call is `cx.loaders.load_ref("1").await?`. The `?` propagates
a load error to GraphQL.

The query needs several people. `try_rows` polls the load futures concurrently
so their keys can enter the same batch. It returns their handles in input order,
or an error if any read fails. Add its import to `src/lib.rs`:

<!-- snippet: rows-import -->
```rust
use gqlift_loader::try_rows;
```

Replace the `query::Resolvers` implementation:

<!-- snippet: one-query -->
```rust
impl query::Resolvers for Api {
    async fn resolve_people(
        &self,
        cx: query::context::People<'_, Self>,
    ) -> gqlift::Result<Vec<Loaded<Person>>> {
        Ok(try_rows(
            cx.args.ids.iter().map(|id| cx.loaders.load_ref(id)),
        ).await?)
    }
}
```

## 4. Create a loader for each execution

Replace the `impl Api` block to create a fresh loader for each execution:

<!-- snippet: one-context -->
```rust
impl Api {
    pub fn context(&self) -> ResolverContext<(), Loader<PeopleSource>> {
        ResolverContext::new((), Loader::new(PeopleSource(Arc::clone(&self.store))))
    }
}
```

## 5. Observe the first batch

Run the same example:

```sh
cargo run -p hello-api --example loading
```

Before the same JSON response, you now see:

```text
people batch: ["1", "2"]
team: research
team: research
```

Both person IDs reach one `fetch` call. Team lookups still run twice.

## Next steps

Continue with [Batch nested reads with a second loader](nested-loaders.md) to
reuse the team lookup that still runs twice.

For the execution model, read
[What a loader does](../explanation/batching-and-mutations.md#what-a-loader-does).
To adapt the pattern to a database or service, see
[Batch backend reads](../how-to/batch-reads.md).
