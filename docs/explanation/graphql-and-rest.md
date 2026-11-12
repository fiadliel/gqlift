# Serving GraphQL and REST from one schema

Many teams want GraphQL for flexible product queries and standard JSON REST or
SSE endpoints (documented with OpenAPI 3.1/3.2) for public APIs, webhooks, or
external integrators. Maintaining two separate API layers duplicates validation,
authorization, data loading, and response mapping.

Gqlift solves this by letting you expose **precompiled GraphQL operations** as
typed HTTP endpoints via `gqlift-openapi` and `gqlift-axum/openapi`.

## How fixed endpoints work

A fixed endpoint binds an HTTP method, path template, and parameter sources
(path, query, or JSON body) to a named operation in `operations.graphql`:

1. **Shared business logic:** The endpoint runs the exact same compiled
   operation, resolvers, `Schema::Request`, `Schema::Loaders`, field guards,
   and `ResponsePolicy` as `/graphql`.
2. **Root projection:** Instead of wrapping responses in
   `{"data":{"person":{...}}}`, an endpoint can project an unconditional root
   response key (`"person"`) and write that object directly as the JSON body.
   Projection rejects request errors, null roots, and any field errors before
   writing bytes.
3. **OpenAPI 3.1/3.2 from the same source of truth:** `gqlift_openapi::Document`
   generates OpenAPI 3.1 paths, parameter schemas, request bodies, response
   schemas, and Problem Details error schemas directly from the compiled
   operation's `CONTRACT` and the route's `EndpointErrorPolicy`. Registering a
   streaming subscription endpoint upgrades the document to OpenAPI 3.2.0 and
   describes SSE frames with `itemSchema`. Operation descriptions come straight
   from GraphQL descriptions in `operations.graphql`.

## Shared response shapes

Each endpoint's response schema describes the fields selected by its operation.
Two operations can select different fields from the same GraphQL type, so the
type name alone doesn't define a shared response contract. Ordinary object
selections remain inline in each endpoint's schema.

A named fragment makes sharing deliberate and gives the shared shape a known,
unique, readable name. When endpoints select the same eligible fragment,
OpenAPI uses that name for a reusable component, so generated clients can reuse
one response type. Changing the fragment changes the shape for every operation
that selects it. Separate selections let endpoints evolve independently. For
eligibility rules, see
[Object response components and named fragments](../reference/openapi.md#object-response-components-and-named-fragments).

## How HTTP binding differs from GraphQL binding

GraphQL allows singleton-to-list coercion (passing `"1"` where `[ID!]` is
expected) and ignores unknown variable keys in a request envelope. Those rules
are surprising on REST endpoints and conflict with strict OpenAPI schemas.

Fixed endpoints use generated `decode_endpoint`, which shares descriptors and
custom scalar caches with GraphQL `decode` but enforces two stricter rules for
client-supplied inputs:

- **Arrays only at list boundaries:** List variables require JSON arrays (or
  repeated query parameters for plain query lists).
- **No unknown keys:** Undeclared variable names fail validation rather than
  being silently ignored.

Authored GraphQL defaults inside `operations.graphql` and `schema.graphql`
still apply normally when a parameter is omitted.

## Shared HTTP method and error semantics

- **Methods (`gqlift-http-contract`):** `GET` and `HEAD` execute queries;
  `POST` executes queries or mutations; `PUT`, `PATCH`, and `DELETE` execute
  mutations. Streaming subscriptions use `GET` (without body bindings) or `POST`
  with an explicit `Response::stream(StreamFormat::ServerSentEvents)`
  declaration. Validation checks method compatibility at build time when
  endpoints are declared in `build.rs`.
- **Errors:** Instead of GraphQL's `{"data": ..., "errors": [...]}` envelope,
  fixed endpoints map execution and application errors to HTTP status codes and
  RFC 9457 Problem Details (`application/problem+json`) through one
  `EndpointErrorPolicy` shared between runtime handlers and OpenAPI generation.
  For streaming subscriptions, preflight failures (inputs, negotiation, setup)
  return ordinary HTTP error responses, while post-setup failures emit a
  terminal `problem` event containing Problem Details and discard partial data.
- **Caching and ETags:** Fixed `GET`/`HEAD` endpoints reuse the same
  `ResponsePolicy` / `Cache-Control` constraints as GraphQL `GET` and support
  conditional `GET` with `ETag` and `If-None-Match`.
