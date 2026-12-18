# Gqlift

Gqlift is a schema-first GraphQL server and API compiler for Rust.

Define your schema in GraphQL and implement typed resolvers with Rust structs.
You can serve a REST API with generated OpenAPI documentation without exposing
a GraphQL endpoint. The same resolvers can also serve GraphQL and MCP clients.

| I want to… | Start here |
| --- | --- |
| Build a REST API | [Serve JSON and publish OpenAPI with Axum](docs/tutorials/rest-quickstart.md) |
| Build a GraphQL API | [Run a GraphQL server with Axum](docs/tutorials/http-quickstart.md) |
| Serve both from one schema | [Share resolvers across GraphQL and REST](docs/explanation/graphql-and-rest.md) |

Gqlift is under development and requires Rust 1.100 or later.

## Why Gqlift?

- **Accept GraphQL queries at runtime.** Serve
  [`application/graphql-response+json`](docs/reference/http.md#graphql-json-requests)
  and [trace operations and resolvers](docs/how-to/add-telemetry.md) with
  OpenTelemetry or Fastrace. By default, Gqlift keeps query responses out of
  [shared caches](docs/reference/http.md#cache-control-finalization) when
  requests carry an `Authorization` or `Cookie` header.
- **Use the same field guards for GraphQL, REST and MCP.** You can
  [require sign-in by default](docs/how-to/authenticate-requests.md#allow-anonymous-access-to-selected-fields)
  and mark public fields in your schema. [Check permissions on the request](docs/how-to/authorize-fields.md)
  or [batch permission lookups with a loader](docs/how-to/authorize-with-loaders.md).
  Gqlift generates async checks only for fields you mark.
- **Describe inputs and errors in your schema.** Use `@oneOf` to require
  exactly one input field and [`@semanticNonNull`](docs/reference/errors.md#semantic-non-nullability-semanticnonnull)
  for fields that only return null on error. Clients can control error
  propagation with the experimental [`onError` option](docs/reference/errors.md#client-selected-error-behavior-onerror).
- **[Compile queries ahead of time](docs/tutorials/compiled-operations.md).**
  Gqlift checks operations during the build and generates Rust functions you
  can call directly. If you only serve compiled operations, you can leave out
  the runtime interpreter.
- **[Borrow data from your models](docs/development/execution.md).** Compiled
  and runtime queries share a columnar engine that can borrow field values
  and write JSON directly to a buffer, using SIMD to escape strings.
- **[Batch reads without timers](docs/explanation/batching-and-mutations.md).**
  Request-local loaders combine lookups and cache results as the operation
  runs, without spawning background tasks.
- **[Set limits on each request](docs/how-to/protect-server.md).** Limit query
  depth and selections, cap resolver calls, list items and response bytes,
  and set timeouts on individual routes.
- **Reuse your resolvers.** Map a compiled operation to a
  [REST endpoint](docs/how-to/expose-rest-endpoints.md) with validated inputs
  and HTTP status mappings. Gqlift generates OpenAPI 3.1 for JSON endpoints
  and 3.2 when you add SSE streams. You can also expose queries and mutations
  as [MCP tools](docs/how-to/expose-mcp-tools.md) with generated JSON Schemas.

Gqlift validates schemas and operations with `apollo-compiler`. We also
[run generated queries against Gqlift and Apollo](tests/codegen/README.md#property-checks-against-apollo)
and compare the results, including error paths and null propagation.

## One operation, three interfaces

In the [People example](examples/people/README.md), the `GetPerson` query
selects a person's ID, name, status and note. The REST endpoint and MCP tool
return those same fields.

| Interface | Lookup by ID |
| --- | --- |
| GraphQL | [`GetPerson` query](examples/people/operations.graphql) |
| REST | [`GET /people/{id}`](examples/people/build.rs) |
| MCP | [`get_person` tool](examples/people/tests/mcp.rs) |

All three call the same resolver. The [loader](examples/people/src/lib.rs)
limits each lookup to the current tenant's directory.

## Start here

- **Understand the pieces:** [Follow a query through Gqlift](docs/explanation/how-gqlift-works.md).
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

Implement `schema::Schema` on your API to choose request data and loaders.
Use [`schema::Models`](docs/reference/compiler.md#model-bindings) to map
GraphQL objects to Rust types. Your models need no GraphQL traits or derives.

```rust,ignore
use std::borrow::Cow;
use schema::objects::person;

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loaders;
}

impl schema::Models for Api {
    type Person = Person;
}

impl person::Resolvers for Api {
    // Generate the id resolver from the model's id member.
    person::fields!(id);

    async fn resolve_name<'a>(
        &'a self,
        cx: person::context::Name<'a, Self>,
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

## Explore the examples

- [People](examples/people/README.md) runs an in-memory directory. Try GraphQL
  and REST through Axum, then follow updates over SSE or WebSockets.
- [Composite Schemas](examples/composite-schemas/README.md) demonstrates batched
  entity lookups and gateway-supplied arguments in a GraphQL source server.
- [Project portfolio](examples/portfolio/README.md) splits business logic
  across Rust crates. Follow a query across domains and see how permissions
  determine who can rename a project.
- [Diesel async](examples/diesel-async/README.md) shows how to batch PostgreSQL
  reads and run writes in a transaction.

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
