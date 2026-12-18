# Organize a Gqlift application

Split a growing `src/main.rs` into smaller files while keeping the same
GraphQL API. Start with the server from
[Extend your GraphQL server](../tutorials/extend-http-server.md).

Before moving code, save a query and its response so you can compare them
afterward. Stop the server and run commands from the application directory.

## 1. Group files by what you'll change together

For the people server, start with this layout. Keep `Cargo.toml`, `build.rs`,
and `schema.graphql` where they are.

```text
src/
  main.rs
  models.rs
  resolvers/
    mod.rs
    people.rs
```

1. Move `struct Person` to `src/models.rs`. Give the struct and the fields
   your resolvers read `pub(crate)` visibility.
2. In `src/main.rs`, declare `mod models;` and `mod resolvers;`. Import
   `use models::Person;` for the `Models::Person` binding. Keep `Api`, `mod schema`,
   `impl schema::Schema for Api`, `impl schema::Models for Api`, and the server setup in this file.
3. Create `src/resolvers/mod.rs` with the declaration `mod people;`.
4. Move the `query::Resolvers` and `person::Resolvers` implementations into
   `src/resolvers/people.rs`. Import `use crate::{Api, models::Person, schema};`
   there. Move `use std::borrow::Cow;` and `use schema::objects::{person, query};`
   there too.

Run `cargo check`. If Rust reports a private field, check its visibility in
`models.rs`. If it reports a duplicate implementation, remove the original
block from `main.rs`.

## 2. Decide which data to share

Keep the server's welcome message on `Api`. Each resolver can read it through
`&self`. As you add data sources, use the lifetime of the data to decide
where it belongs.

| Data | Where to put it | How a resolver reads it |
| --- | --- | --- |
| Database pool or shared configuration | `Api` | `self` |
| Current user or tenant | Request data | `cx.request` |
| Cached lookups for the current request | Loader set | `cx.loaders` |
| The person whose field you're resolving | Parent model | `cx.parent` |

If you add request data or loaders, update the `Request` and `Loaders` types
in `schema::Schema`. Use [a context factory or a handler](../reference/axum.md)
to create fresh resources for each request. The quickstart's
`gqlift_axum::router` expects both types to be `()`.

## 3. Check the result

Run `cargo run` and leave the server running. In another terminal, send your
saved query. You should get the same response as before the move.

When you add teams, put the `team::Resolvers` implementation in `resolvers/teams.rs`
and declare `mod teams;` in `resolvers/mod.rs`.

If you keep one schema file, use a single `query::Resolvers` implementation
and call functions in the people and teams modules.

If you split the schema into separate files, use
[`.schema_group(...)` to group root resolvers by domain](../reference/compiler.md#group-root-resolvers-by-domain).
For example, `.schema_group("Teams", "teams.graphql")` lets you implement
`query::groups::Teams` in `resolvers/teams.rs` for the query fields in that file.

For a larger application, see how the [portfolio example](../../examples/portfolio/README.md)
splits work across crates.
