# Run the People HTTP server

Run commands from the repository root. The server keeps an in-memory directory
shared across requests; restart it to reset the data.

## Start the server

Start the Axum example:

```sh
cargo run -p gqlift-example-people --features server --example server
```

It listens on `127.0.0.1:3000`; set `GQLIFT_ADDR` to change the address. `/graphql`
accepts query-only GET/HEAD and JSON POST requests. The in-memory directory is shared across
requests, so writes remain visible until the server restarts. Each request gets
fresh loader caches. This example supplies the fixed `demo` tenant; applications
should construct the tenant identity from their authentication layer.

This controlled demo explicitly enables name-only requests with the
`RouteOptions` builder's `.allow_registered_names(true)`, attached through an
Axum `Extension`. The adapter requires `query` by default. Send a compiled
operation by its exact GraphQL name, without query text:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"operationName":"People","variables":{"ids":["1","2"],"prefix":""}}'
```

Execute an arbitrary dynamic query with the same resolvers:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"query":"query Names($ids: [ID!]!) { people(ids: $ids) { id name(prefix: \"\") } }","variables":{"ids":["1"]}}'
```

Change a name, then repeat either read to see the updated state:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/graphql-response+json' \
  --data '{"operationName":"RenamePerson","variables":{"id":"1","name":"Augusta"}}'
```

When query text is supplied, `operationName` selects within that document.
Supplying `operationName` without `query` is a non-standard registered-operation
extension to GraphQL-over-HTTP; it looks up the registered operation directly.
Unknown registered names fail instead of falling back to a dynamic operation.
Variables may be omitted or null to supply an empty object, and all declared
variables are coerced before resolvers start.

The resolver can match registered query text or prepare a runtime plan. Its
cache stores plans, not variables or results. See
[Registered and runtime operations](../../docs/explanation/operations-and-caching.md).

The endpoint uses [`gqlift-axum`](../../crates/gqlift-axum/README.md)'s
`GraphqlRequest` extractor and constructs the application's context and loaders
in an ordinary Axum handler. Applications can obtain request context from Axum
state, custom extractors, and HTTP extensions; field and record authorization
belongs in resolvers. There is no framework authentication model.
Runtime interpretation is enabled explicitly with the resolver builder's
`.runtime_documents(true)` setter. Omitting it keeps an endpoint
limited to exact registered documents even when interpreter support is compiled in.
The name-only request option is independent of this setter.

The example sets `.error_disclosure(ErrorDisclosure::Detailed)` so validation
errors explain mistyped fields and incorrect argument types. For production,
omit this setting to use the default redacted messages.

The example uses these policies:

| Setting | Example value |
| --- | --- |
| Body limit | 64 KiB. |
| Execution timeout | 10 seconds, including subscription setup and event execution. |
| Resolver and list budgets | 10,000 calls and 100,000 list items per execution. |
| Cache floor | Private-only, without granting a lifetime. |
| Validation messages | Detailed, for local exploration. |

Field errors preserve partial data. The negotiated response format determines
whether they use HTTP `294` or `200`; see the
[HTTP reference](../../docs/reference/http.md#http-status-codes).

Schema introspection is enabled by default and exposes all schema types, including
unreachable types. Set `.introspection(false)` on the `Compiler` builder in
`build.rs` and rebuild to disable it. It is available through ordinary query documents:

```sh
curl http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ __schema { queryType { name } } __type(name: \"Person\") { fields { name } } }"}'
```

Introspection and application fields can share a query and use the same document
cache, variable binding, and response encoding.

## GraphQL and fixed endpoints

The requests below use People's compiled operations. For a smaller standalone
API, follow [Expose REST endpoints](../../docs/how-to/expose-rest-endpoints.md).

The same server serves these routes:

| Route | Method | Operation and result |
| --- | --- | --- |
| `/graphql` | GET, HEAD, POST | Registered or runtime operations in a GraphQL envelope. |
| `/graphql/stream` | POST | GraphQL-over-SSE. |
| `/people` | GET, HEAD | `PeopleDirectory`, projected to its page object. |
| `/people` | POST | `CreatePerson`, projected to a person object, with 201 and a `Location` header. |
| `/people/{id}` | GET, HEAD | `GetPerson`, including its nullable note. |
| `/people/{id}` | PATCH | `PatchPerson`, preserving omitted fields and clearing a null note. |
| `/people/{id}/rename` | POST | `RenamePerson`, retained as a small action endpoint. |
| `/people/{id}/rename-and-set-status` | POST | Two mutation roots in an application-owned transaction. |
| `/openapi.json` | GET, HEAD | OpenAPI 3.1 descriptions of the fixed endpoints. |

[`build.rs`](build.rs) declares each operation's method, response alternatives, path, bindings, and
projection together. The declarations generate constructors such as
`get_person::endpoints::by_id()` and `patch_person::endpoints::patch()`. GET
variables are bound to path/query inputs; unmapped POST/PATCH variables become
same-named JSON body properties. The compiler validates the method, variable
names, path placeholders, and unconditional root projection.

[`src/server/endpoints.rs`](src/server/endpoints.rs) configures one
`EndpointHandler`: its API accessor borrows the shared service, and its context
factory calls `Application::context(parts)` to create request data and fresh
loaders. Ordinary generated endpoints are registered with
`routes.route_with(endpoint, &handler).call()?`. The operation type is inferred;
there is no per-operation execution wrapper or repeated method declaration.
Creation uses the same automatic handler. Its build declaration,
`Response::json(201).location("/people/{id}")`, fills `Location` from the
projected person's returned ID and escapes it as one URI path segment. The
runtime status and required OpenAPI header come from this declaration; the
handler doesn't parse response JSON. The compound mutation uses its own handler
to finalize a transaction after execution and encoding.

The registry attaches the typed endpoint and the same `RouteOptions` used to
produce error metadata. It supplies method filtering and combined `Allow`
headers, and encodes `/openapi.json` once. The two methods on `/people` share
`Allow: GET, HEAD, POST`; `/people/{id}` accepts GET, HEAD, and PATCH.

[`src/server.rs`](src/server.rs) shares the API, execution options, and context
construction with GraphQL and SSE. External authentication middleware can insert
its verified identity into HTTP extensions; request context carries it to the
resolvers and loader source. The local demo uses `Tenant("demo")` as its fallback.
No client header chooses a tenant. Authentication remains in the application's
existing system; the tenant-scoped backend handles record access.

`PatchPerson` supplies nullable variables to `UpdatePersonInput`: missing values
remain missing inside the input object. The resolver leaves omitted values
unchanged, clears an explicit null note, and rejects null name/status before
writing. Creation accepts a caller-supplied tenant-local ID, sets ACTIVE status,
and starts with a null note. Mutations reload affected loader keys before
returning, and subsequent requests see the writes through either transport.

GraphQL preserves partial results and field errors with HTTP 294 for GraphQL
response JSON, or HTTP 200 for legacy JSON. Fixed
endpoints return successful projected JSON or RFC 9457 problems. The example's
shared `EndpointErrorPolicy` maps missing/inaccessible records to 404, duplicate
IDs and transaction conflicts to 409, and invalid page sizes or person inputs
to 422. Generic server errors hide private causes. `EndpointError::kind()`
retains those diagnostics for application logging.

The [router](src/server/endpoints.rs) uses `.default_error_codes(&["missing_record"])`
for lookups and renames. Each `.error_codes(...)` list replaces that default
in OpenAPI. For example, creation documents 409 for a duplicate ID and omits
404. The transactional route documents both. All routes still use the full
error policy at runtime.

Endpoint constructors are generated only with the example's `server` feature,
which enables its optional `gqlift-openapi` dependency. The CLI continues to use
registered GraphQL operations without an HTTP adapter.


Press **Ctrl+C** in the server terminal when you finish. To try streaming,
see [People subscriptions](subscriptions.md).
