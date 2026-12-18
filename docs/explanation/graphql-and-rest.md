# Serving GraphQL and REST from one schema

A GraphQL operation can be part of your server's source code. For a
[REST-only service](../tutorials/rest-quickstart.md), you choose the fields
when you write the operation. Clients supply values such as a person ID
over HTTP. They never need to send a query.

If you also expose a GraphQL route, clients can choose fields themselves.
Both routes can share validation, authorization, and data-loading logic.

## How fixed endpoints work

A fixed endpoint connects an HTTP method and path to a compiled GraphQL
operation. Path parameters, query parameters, and a JSON body supply its
variables.

The operation still runs your resolvers, guards, and loaders. The HTTP adapter
changes how clients send inputs and receive results:

- It can return one selected root value directly, without a GraphQL envelope.
- It maps failures to HTTP statuses and Problem Details.
- It generates OpenAPI from the operation's contract and endpoint declaration.

JSON endpoints produce OpenAPI 3.1. Adding a streaming subscription endpoint
upgrades the document to OpenAPI 3.2 and describes SSE events.

For a working setup, see [Expose REST endpoints](../how-to/expose-rest-endpoints.md).

## Shared response shapes

A GraphQL type doesn't define an endpoint's whole response. The operation's
selection does: one endpoint might return a person's ID and name, while
another also returns their team.

Ordinary selections stay inline in OpenAPI. An eligible named fragment gives
a shared shape a name, allowing generated clients to reuse a response type.
Changing that fragment changes every operation that selects it. Separate
selections let endpoints evolve independently.

See [named fragment rules](../reference/openapi.md#object-response-components-and-named-fragments).

## How HTTP binding differs from GraphQL binding

GraphQL accepts a single value where a list is expected and ignores undeclared
variable keys. Fixed HTTP endpoints use stricter input rules so requests match
their OpenAPI schemas:

| Input | GraphQL | Fixed endpoint |
| --- | --- | --- |
| A single value for a list | Coerces it into a list. | Requires an array, or repeated parameters for plain query lists. |
| An undeclared variable or parameter | Ignores unknown envelope variable keys. | Rejects unknown inputs. |
| An omitted optional value | Applies the operation or schema default. | Applies the same default. |

## Shared HTTP method and error semantics

The endpoint declaration checks that its method fits its operation. Queries
use GET, HEAD, or POST; mutations use POST, PUT, PATCH, or DELETE. Subscriptions
use an explicit SSE response on GET or POST.

Successful JSON endpoints return their declared shape. Any field error rejects
the success response, even outside a projected root. The shared error policy
controls both runtime Problem Details and documented error responses.

Streams have a timing boundary: setup failures can return an HTTP error, but
once streaming starts, later failures become terminal `problem` events.

GET and HEAD endpoints can also use conditional retrieval. They share GraphQL's
response cache constraints and can produce ETags and bodyless `304` responses.
Execution still runs to determine the result.

See the [fixed-endpoint reference](../reference/openapi.md) for method rules,
projection, schemas, caching, and errors.
