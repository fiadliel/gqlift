# Batch your backend reads

Add a loader to the people API from the previous lesson. You will batch the two
person lookups in one backend call. Keep the GraphQL query and response
unchanged so you can observe the effect of the loader.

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

Create `src/people_source.rs` to implement `Source`, the backend lookup that
the loader calls with a batch of keys. Set `Key` to `String` and `Value` to
`Person`. `Context = ()` matches this API's empty request data; `Error` is the
error type the source can return.

`SourceRows` is a result containing keyed row results: `Ok` for the batch, then
`(id, Ok(person))` for each record found. The loader reports an omitted key as a
missing-record error. Here, `fetch` reads the maps directly:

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

Replace the `schema::Schema` implementation. Use the single loader as
`Schema::Loaders` and bind `ModelPerson` to its returned handle:

<!-- snippet: one-models -->
```rust
impl schema::Schema for Api {
    type Request = ();
    type Loaders = Loader<PeopleSource>;
    type ModelPerson = Loaded<Person>;
    type ModelTeam = Team;
}
```

## 3. Queue concurrent reads

In the query resolver, `cx.loaders` now refers to that `Loader<PeopleSource>`.
Its `load_ref` method accepts a borrowed key, here `&str`, even though the source
stores keys as `String`. Awaiting the read reuses a cached result or queues the
key for fetching. The loader copies the key only when it needs to queue a new
lookup. A successful read yields a `Loaded<Person>`.

For one person, the call is `cx.loaders.load_ref("1").await?`. The `?` propagates
a load error to GraphQL.

The query needs several people. `try_rows` polls the load futures concurrently
so their keys can enter the same batch. It returns their handles in input order,
or an error if any read fails. Add its import to `src/lib.rs`:

<!-- snippet: rows-import -->
```rust
use gqlift_loader::try_rows;
```

Replace the `schema::objects::Query` implementation:

<!-- snippet: one-query -->
```rust
impl schema::objects::Query for Api {
    async fn resolve_people<'a>(
        &'a self,
        cx: schema::objects::query::People<'a, Self>,
    ) -> gqlift::Result<Vec<Loaded<Person>>> {
        Ok(try_rows(
            cx.args.ids.iter().map(|id| cx.loaders.load_ref(id.as_ref())),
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
