# Gqlift

Build a GraphQL API in Rust from a schema. Gqlift generates typed resolver
contracts at build time; you implement them on your API type. Your domain
models stay ordinary Rust structs.

Gqlift is under development and requires Rust 1.100 or later.

## Start here

- **Start an HTTP server:** [Serve GraphQL with Axum](docs/tutorials/http-quickstart.md).
- **Learn step by step:** [Run your first GraphQL query](docs/tutorials/getting-started.md).
- **Try working code:** Run the command below from a repository checkout.
- **Work on an existing API:** Browse the [how-to guides](docs/how-to/README.md).
- **Look something up:** Open the [reference](docs/reference/README.md).

```sh
cargo run -p gqlift-example-getting-started -- '{"name":"Ada"}'
```

The example prints:

```json
{"data":{"greeting":"Hello, Ada!"}}
```

This example follows the first tutorial: runtime query text and an empty
request context. Continue with [Compile an operation](docs/tutorials/compiled-operations.md)
to check a query during the build and call its generated Rust function.

## Write the schema, implement the fields

Resolver traits live on your API. Models don't need GraphQL traits or derives:

```rust,ignore
use std::borrow::Cow;
use schema::objects::person;

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loaders;
    type ModelPerson = Person;
}

impl schema::objects::Person for Api {
    // Generate the id resolver from the model's id member.
    schema::objects::person::fields!(id);

    async fn resolve_name<'a>(
        &'a self,
        cx: person::Name<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        Ok(Cow::Borrowed(&cx.parent.name))
    }
}
```

`fields!(id)` implements the argument-free `id` field by reading `cx.parent.id`.
Write methods such as `resolve_name` for fields that need custom logic. See
[Expose model fields](docs/how-to/expose-model-fields.md) for the macro's usage.

This excerpt assumes generated bindings and your own `Api`, `Person`, request,
and loader types. The [first tutorial](docs/tutorials/getting-started.md) walks
through the setup.

## What you can build

- **GraphQL services:** Compile known operations or accept client query text
  with the optional interpreter. Both paths use the same resolvers.
- **APIs with batched reads:** Use request-local loaders to combine backend
  lookups and reuse results.
- **HTTP and streaming APIs:** Serve JSON, SSE, or WebSockets through Axum.
- **REST endpoints and MCP tools:** Expose compiled operations through other
  transports without rewriting your resolver logic.

For a complete application with models, mutations, and subscriptions, try the
[People example](examples/people/README.md). To organize resolvers by domain
and keep business logic in separate Rust crates, see the
[Project portfolio](examples/portfolio/README.md).

## Choose a crate

| You need to… | Crate |
| --- | --- |
| Execute operations and encode responses | [`gqlift`](crates/gqlift/README.md) |
| Generate Rust bindings from GraphQL files | [`gqlift-build`](crates/gqlift-build/README.md) |
| Batch and cache backend reads, with or without GraphQL | [`gqlift-loader`](crates/gqlift-loader/README.md) |
| Serve an API with Axum | [`gqlift-axum`](crates/gqlift-axum/README.md) |
| Build another transport adapter | [`gqlift-server`](crates/gqlift-server/README.md) |
| Expose fixed endpoints and generate OpenAPI | [`gqlift-openapi`](crates/gqlift-openapi/README.md) |
| Expose stateless MCP tools (2026-07-28 only) | [`gqlift-mcp`](crates/gqlift-mcp/README.md) |

The [frontend](crates/gqlift-frontend/README.md) and
[HTTP contract](crates/gqlift-http-contract/README.md) crates support the
compiler and adapters.

## Find your next step

- [Documentation](docs/README.md): Learn, solve a task, look up an API, or
  understand a design choice.
- [Examples](examples/README.md): Applications you can run and inspect.
- [Development](docs/development/README.md): Contribute code and documentation.
- [Benchmarks](bench/README.md): Measure execution and build costs.

## License

Dual-licensed under MIT OR Apache-2.0.
