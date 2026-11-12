# gqlift-loader

Batch and cache backend reads within a request. Concurrent reads for several
keys share one backend call, and repeated reads of the same key reuse its
result. Use this crate with Gqlift, another GraphQL library, or ordinary async
Rust code.

You provide the batch lookup and an async executor. The loader collects reads
while your operation runs; it starts no background task and uses no timer window.
Values and errors do not need to implement `Clone`.

## Add the dependency

Use Rust 1.100 or later. Add this to your application's `Cargo.toml`:

```toml
[dependencies]
gqlift-loader = { git = "https://github.com/fiadliel/gqlift.git", branch = "main" }
futures = "0.3"
```

`futures` supplies the executor used below. Your application can use Tokio or
another executor instead.

## Batch your first reads

Set `src/main.rs` to the following code. `Source::fetch` is the batch lookup;
replace its in-memory results with a database or HTTP request in your application.
`Loader` queues and caches reads, and `drive` runs the lookup while callers await
their results:

```rust
use gqlift_loader::{Loader, Source, SourceRows, drive, try_rows};

struct Users;

impl Source for Users {
    type Context = ();
    type Key = u64;
    type Value = String;
    type Error = std::io::Error;

    async fn fetch(&self, (): &(), keys: &[u64]) -> SourceRows<u64, String, Self::Error> {
        println!("Fetching {} users", keys.len());
        Ok(keys
            .iter()
            .map(|&id| (id, Ok(format!("User {id}"))))
            .collect())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let users = Loader::new(Users);
    let results = futures::executor::block_on(drive(
        try_rows([1, 2, 1].map(|id| users.load(id))),
        &users,
        &(),
    ))?;
    let names: Vec<_> = results.iter().map(|user| user.as_str()).collect();
    assert_eq!(names, ["User 1", "User 2", "User 1"]);
    println!("{names:?}");
    Ok(())
}
```

From your application directory, run `cargo run`. The output is:

```text
Fetching 2 users
["User 1", "User 2", "User 1"]
```

`try_rows` polls the reads concurrently and preserves input order. The repeated
key `1` shares one result. Each successful read returns a `Loaded<String>`
handle that dereferences to the stored string. Use `rows` instead when you need
to handle each read's error separately.

## Use it in an application

- Create fresh loaders for each request and keep identity and tenant data fixed
  for their lifetime. Share backend pools through the source.
- Await loads inside an operation driven by `drive` or `drive_with`. Use one
  active driver per loader set. Gqlift's generated operation entry points drive
  loaders automatically.
- After a write, use `invalidate` or `reload_ref` for affected keys so later
  reads see the new data. Existing handles retain their previous values.
- For several sources, use `loaders!` to declare a named loader set. Follow
  [Batch nested reads](../../docs/tutorials/nested-loaders.md) for an example.

For async-graphql integration, run the included example from the repository root:

```sh
cargo run -p gqlift-loader --example async-graphql
```

It wraps async-graphql's execution future with `drive` and stores request-local
loaders in its request data. See the [example source](examples/async-graphql.rs).

## Learn more

- [Add a loader to a Gqlift API](../../docs/tutorials/batch-reads.md).
- [Adapt loaders to your backend](../../docs/how-to/batch-reads.md).
- [Loader API and lifecycle reference](../../docs/reference/loader.md): batch
  errors, `Loaded` and `Projected` handles, `MapContext`, cancellation, and caches.
- [Loader architecture](../../docs/development/loader.md): driver internals and
  custom serving implementations.
