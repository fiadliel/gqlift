# Composite Schemas source server

Run the People service on its own to see the request a gateway could send
after it has looked up a person's region. The example uses in-memory data.
It needs no database, gateway, or composition tool.

From the repository root, run

```sh
cargo run -p gqlift-example-composite-schemas
```

This sends [Fetch](fetch.graphql) through the Axum router in memory with
`region` set to `eu` (Europe). The demo prints each directory batch to stderr.
Expect one batch with three keys. Both `ada` and `byId` request ID `1`,
and `lookups.personByEmail` shares the email lookup with `byEmail`.
The third key is ID `9` for the missing person.

The original GraphQL response goes to stdout. Look for `"greeting":"Hello Ada from eu"` under
`data.ada` and `"missing":null` for the unknown ID. The two aliases
`byId` and `byEmail` exercise both ways to identify a person through
the same internal lookup.

## Try a request over HTTP

```sh
cargo run -p gqlift-example-composite-schemas -- --serve
```

In another terminal, ask the source directly for Grace's greeting.

```sh
curl -sS http://127.0.0.1:3000/graphql \
  -H 'Content-Type: application/json' \
  --data '{"query":"{ person(by: { email: \"grace@example.com\" }) { greeting(region: \"us\") } }"}'
```

```json
{"data":{"person":{"greeting":"Hello Grace from us"}}}
```

Stop the server with Ctrl-C. The example accepts runtime documents without
authentication on loopback, including requests to internal fields.

Follow [Use Gqlift as a Composite Schemas source server](../../docs/how-to/serve-composite-schemas.md)
to adapt the [schema](schema.graphql), [scalar bindings](build.rs), and
[resolvers](src/main.rs). The example tests the source in isolation.
It does not run composition or a distributed query planner.
