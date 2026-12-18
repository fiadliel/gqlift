# Gqlift documentation

Write your API in GraphQL, generate Rust contracts, and implement the fields on
your API type. Serve your API as REST with OpenAPI, as GraphQL, or both.

## Find what you need

| You want to… | Start here |
| --- | --- |
| Serve JSON without a GraphQL endpoint | [Build a REST API with OpenAPI](tutorials/rest-quickstart.md) |
| Accept GraphQL queries over HTTP | [Start a GraphQL server with Axum](tutorials/http-quickstart.md) |
| Use Gqlift behind a GraphQL gateway | [Run a Composite Schemas source server](how-to/serve-composite-schemas.md) |
| Serve both APIs | [GraphQL and REST from one schema](explanation/graphql-and-rest.md) |
| Follow a query from schema to response | [How Gqlift works](explanation/how-gqlift-works.md) |
| Find the Rust type for a GraphQL field | [GraphQL types in Rust](reference/type-mappings.md) |
| Diagnose a build or request error | [Troubleshooting](how-to/troubleshooting.md) |
| Learn Gqlift by building an API | [Tutorials](tutorials/README.md) |
| Get a specific task done | [How-to guides](how-to/README.md) |
| Check an option, default, or API contract | [Reference](reference/README.md) |
| Understand how the pieces fit together | [Explanation](explanation/README.md) |

You don't need to read these in order. Pick the section that fits what you're
doing.

## Tutorials

After the GraphQL quickstart, try [filtering people](tutorials/extend-http-server.md),
[searching across types](tutorials/search.md), or
[updating a name](tutorials/rename-person.md).

For a longer walkthrough, follow these lessons in order. Each lesson extends
the same `hello-api` application and gives you a working result.

1. [Run your first GraphQL query](tutorials/getting-started.md).
2. [Serve your API over HTTP](tutorials/serve-graphql.md).
3. [Compile an operation](tutorials/compiled-operations.md).
4. [Return domain models](tutorials/domain-models.md).
5. [Batch your backend reads](tutorials/batch-reads.md).
6. [Batch nested reads with a second loader](tutorials/nested-loaders.md).

Prefer to explore existing code? Choose an application from the
[example catalog](../examples/README.md).

## How-to guides

Common tasks include:

- [Add a field](how-to/add-field.md) or [expose model members](how-to/expose-model-fields.md).
- [Batch backend reads](how-to/batch-reads.md).
- [Return useful errors](how-to/handle-errors.md).
- [Authorize fields](how-to/authorize-fields.md) and [set server limits](how-to/protect-server.md).
- [Control schema introspection](how-to/control-schema-introspection.md) or [inspect schema metadata in Rust](how-to/inspect-schema-metadata.md).
- [Serve subscriptions](how-to/serve-subscriptions.md).
- [Expose REST endpoints](how-to/expose-rest-endpoints.md) or [MCP tools](how-to/expose-mcp-tools.md).

See [all how-to guides](how-to/README.md) for scalars, pagination, transactions,
WebSockets, and tracing.

## Reference

Use the [reference index](reference/README.md) for APIs and contracts. The
[HTTP configuration map](reference/http.md#configuration-map) collects server
settings and defaults in one place.

## Explanation

Read about [state and borrowing](explanation/state-and-borrowing.md),
[operation choices](explanation/operations-and-caching.md),
[batching](explanation/batching-and-mutations.md),
[null propagation](explanation/errors-and-nulls.md), or
[sharing GraphQL and REST](explanation/graphql-and-rest.md).

## Contribute

Use the [development guide](development/README.md) for code changes and checks.
The [documentation guide](development/documentation.md) covers page structure,
writing style, and snippet validation.
