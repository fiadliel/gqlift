# Tutorials

## Build a REST API

[Build a REST API with OpenAPI](rest-quickstart.md). Start from an empty
project and serve JSON and an OpenAPI document without a GraphQL endpoint.

## Build a GraphQL server

[Start a GraphQL server with Axum](http-quickstart.md). Then choose a
lesson to try in `people-api`. Each starts from the original quickstart.

- [Filter people and compute a greeting](extend-http-server.md).
- [Search for people and teams](search.md) with a union.
- [Rename a person](rename-person.md) with a mutation and read back the change.

## Step-by-step lessons

Build one API, a little at a time. You'll start with a greeting, serve it over
HTTP, then add models and batched reads.

You'll need Rust 1.100 or later, Git, and basic Rust and async experience. Each
lesson lists any extra tools it uses. You don't need a database.

| Lesson | What you'll have at the end |
| --- | --- |
| 1. [Run your first query](getting-started.md) | A CLI that returns a greeting as GraphQL JSON. |
| 2. [Serve the API over HTTP](serve-graphql.md) | An Axum endpoint you can query with `curl`. |
| 3. [Compile an operation](compiled-operations.md) | A query checked at build time and called from Rust. |
| 4. [Return domain models](domain-models.md) | People and teams backed by ordinary Rust structs. |
| 5. [Batch backend reads](batch-reads.md) | One backend call for a group of person lookups. |
| 6. [Batch nested reads](nested-loaders.md) | A second loader that shares team lookups across people. |

Follow the lessons in order and keep the same `hello-api` directory. Each
lesson tells you which files to replace and how to check the result.

If you already have an API, the [how-to guides](../how-to/README.md) can help
you make a specific change. To run a complete application, choose an
[example](../../examples/README.md).
