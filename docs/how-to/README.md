# How-to guides

Pick the task you need to do. These guides assume you already have a Gqlift
application; each guide lists any extra setup it needs.

If you're starting from scratch, follow the
[first-query tutorial](../tutorials/getting-started.md).

## Work on your application

- [Organize your application](organize-an-application.md).
- [Find and implement a generated resolver](work-with-generated-code.md).
- [Inspect schema metadata](inspect-schema-metadata.md).
- [Troubleshoot build errors and unexpected responses](troubleshooting.md).

## Define your API

- [Add a field](add-field.md).
- [Add an enum](add-enum.md) or [accept an input object](accept-input-object.md).
- [Add a union](add-union.md) or [add an interface](add-interface.md).
- [Make a field nullable](make-field-nullable.md).
- [Expose model fields](expose-model-fields.md), including [domain enum mappings](../reference/compiler.md#domain-enum-mappings) and [list conversions](../reference/type-mappings.md#convert-resolver-results).
- [Return structured errors](handle-errors.md).
- [Borrow strings in resolvers](borrow-strings.md).
- [Register custom scalars](custom-scalars.md).
- [Add cursor pagination](cursor-pagination.md).

## Read and write data

- [Add a mutation](add-mutation.md).
- [Batch backend reads](batch-reads.md).
- [Use Diesel with async resolvers](diesel-async.md).
- [Transact compound mutations](transact-mutations.md).

## Control access and execution

- [Allow a web app to call your API with CORS](configure-cors.md).
- [Use an authenticated identity in GraphQL resolvers](authenticate-requests.md).
- [Authorize fields](authorize-fields.md).
- [Check field permissions with a loader](authorize-with-loaders.md).
- [Check access to a record](authorize-records.md).
- [Control schema introspection](control-schema-introspection.md).
- [Read operation directives](operation-directives.md).
- [Accept only registered operations](registered-operations.md).
- [Reuse execution buffers and model storage](reuse-execution-buffers.md).
- [Set query limits, execution budgets, and timeouts](protect-server.md).
- [Add OpenTelemetry or Fastrace tracing](add-telemetry.md).

## Build and generate clients

- [Speed up development builds](speed-up-builds.md).
- [Generate a TypeScript client with exactly-one inputs](generate-typescript-client.md).

## Expose your API

- [Serve subscriptions over SSE](serve-subscriptions.md).
- [Serve GraphQL over WebSockets](serve-websockets.md).
- [Use Gqlift as a Composite Schemas source server](serve-composite-schemas.md).
- [Expose compiled operations as REST endpoints](expose-rest-endpoints.md).
- [Document endpoint security from schema directives](document-endpoint-security.md).
- [Expose compiled operations as MCP tools](expose-mcp-tools.md).

For defaults and exact behavior, use the [reference](../reference/README.md).
