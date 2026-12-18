# Use Gqlift as a Composite Schemas source server

A gateway can call a Gqlift service with ordinary GraphQL operations. Give
the composition tool your annotated source SDL and configure the gateway
with the service's GraphQL URL. Gqlift compiles the SDL and executes the
operations the gateway sends.

Start with the [runnable People source](../../examples/composite-schemas/README.md).
The Composite Schemas work is now published as the
[GraphQL Federation draft](https://graphql.github.io/graphql-federation-spec/draft/).
This guide uses that draft's source directives, distinct from Apollo Federation's.

## 1. Describe what the source can fetch

Copy the directive and scalar declarations you use from the
[source schema](../../examples/composite-schemas/schema.graphql).
For example, these fields let the gateway find a person by ID and supply
a region fetched from another source.

```graphql
type Query {
  personById(id: ID!): Person @lookup
}

type Person @key(fields: "id") {
  id: ID!
  greeting(region: String! @require(field: "region")): String!
}
```

In a composed graph, a client could ask for a greeting without knowing the
region.

```graphql
{ personById(id: "1") { greeting } }
```

Suppose another source supplies `Person.region` for ID `1`. Once the
gateway has obtained `"eu"` (Europe), it can send this operation to People with
variables `{"region":"eu"}`.

```graphql
query Fetch($region: String!) {
  personById(id: "1") { greeting(region: $region) }
}
```

Sending the client query directly to People would fail validation because
the source still requires the argument.

## 2. Bind the selection scalars

In [build.rs](../../examples/composite-schemas/build.rs), register both
custom scalars so Gqlift can decode the applied directives into
[typed metadata](inspect-schema-metadata.md).

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .scalar("FieldSelectionSet", "::gqlift::scalars::String")
        .scalar("FieldSelectionMap", "::gqlift::scalars::String")
        .build()
        .compile_or_exit();
}
```

The codec preserves the expressions as text. Use your composition tool to
validate their syntax and check them against the other sources.

## 3. Implement the source fields

Each `@lookup` field resolves a single entity. The draft rejects list
return types with [`LOOKUP_RETURNS_LIST`](https://graphql.github.io/graphql-federation-spec/draft/#sec-Lookup-Returns-List).
The gateway can request several entities in one operation using aliases,
and Gqlift can batch their backend reads.

Use a single `Loader<Directory>` for all lookups in one request. The
[People resolvers](../../examples/composite-schemas/src/main.rs) convert
arguments to `Key::Id` or `Key::Email` and call `lookup(cx.loaders, key)`.
Create a fresh loader in `router_with_context` for each HTTP request.

In the [gateway request](../../examples/composite-schemas/fetch.graphql),
`ada` and `byId` both request ID `1`. The loader batches concurrent keys and
passes ID `1` to `Directory::fetch` just once. The nested lookup
`lookups.personByEmail` shares the email lookup with `byEmail`. Run the demo
and check the batch keys on stderr. See [Batch backend reads](batch-reads.md)
for the loader setup and [cache lifetime](../explanation/batching-and-mutations.md)
for how reads are shared.

The directory omits unknown IDs. Import `gqlift::prelude::*` and return
`loader.load(key).await.optional_record()` for nullable lookups. This maps
`LoadError::MissingRecord` to `Ok(None)`. If one record fails, return
`(key, Err(error))` for that key from `Directory::fetch`. The failed lookup
returns `null` with an error at its alias, while successful siblings keep
their data. Reserve a top-level `Err` for a failure of the entire batch.

`resolve_greeting` reads `cx.args.region` and `cx.parent.name`. It needs
no network call to the region service.

Two other details matter when implementing the schema.

- The internal `person(by:)` lookup accepts either key through an `@oneOf`
  input. `@is` describes how to build that input. Match the generated
  `PersonBy::Id` and `PersonBy::Email` variants in Rust.
- `Person.team` declares `@provides(fields: "name")`. Return a team with
  its name populated on this path, even though `Team.name` is marked
  `@external` and normally comes from the Teams source. Gqlift still
  requires a resolver for `Team.name`, here supplied by `team::fields!(id, name)`.
  The gateway selects it from People only on the provided path.

## 4. Serve gateway requests

Enable `interpreter` on your existing `gqlift` dependency in `Cargo.toml`.

```toml
gqlift = { git = "https://github.com/fiadliel/gqlift.git", branch = "main", features = ["interpreter"] }
```

Allow the gateway to send operations at runtime when building the resolver.

```rust,no_run
# use hello_api::schema;
# fn main() -> Result<(), gqlift_server::Error> {
let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
    .runtime_documents(true)
    .build()?;
# Ok(())
# }
```

The example's `--serve` mode listens at
`http://127.0.0.1:3000/graphql`. Configure the gateway to send one operation
with a single variables object per [HTTP POST](../reference/http.md#post).
Gqlift's Axum endpoint rejects both arrays of requests and arrays of variable
sets. Use aliases to combine lookups in one operation.

For example, we tested Hot Chocolate Fusion 16.8.2 with these
[batching settings](https://chillicream.com/docs/fusion/batching) under
`transports.http.capabilities.batching` in the source's `schema-settings.json`.

```json
{
  "variableBatching": false,
  "requestBatching": false,
  "aliasBatching": true
}
```

Keep the source endpoint private and [authenticate callers](authenticate-requests.md).
The source still resolves fields marked `@internal` for direct callers.
Before deploying, compose with the sources supplying `Person.region` and
`Team.name`, then run the client query through your gateway to verify
the resulting plan.

## 5. Size limits for gateway requests

Measure the operation **the gateway sends to your source** at the largest
page size you support. A client can select one list field and still produce
dozens of root fields at the source. Loader deduplication happens after
Gqlift checks the document.

In a Fusion test with one aliased `personById` per person, Gqlift accepted
64 lookups. At 65, the source returned HTTP 422 with `query_limit` and
`root_fields exceeds 64`. The entire JSON body was only 13,901 bytes.
Increasing the HTTP body limit would have had no effect.

Prefer bounding page sizes or splitting batches at the gateway where possible.
If the source must accept larger operations, adjust the resolver on the
authenticated gateway route. For example, to allow up to 128 root fields
and 128 aliases in total, replace the resolver from step 4 with this one.

```rust,no_run
# use hello_api::schema;
# fn main() -> Result<(), gqlift_server::Error> {
let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
    .runtime_documents(true)
    .limits(
        gqlift::interpreter::Limits::builder()
            .max_root_fields(128)
            .max_aliases(128)
            .build(),
    )
    .build()?;
# Ok(())
# }
```

These are illustrative ceilings. Other root fields use the same budget,
and nested aliases count toward the alias limit. Check each layer before
raising a limit.

| Layer | What to measure |
| --- | --- |
| HTTP | The full JSON body, including variables. Axum's `DefaultBodyLimit` defaults to 2 MiB. Check the proxy limit too. |
| [Preparation](../reference/http.md#query-preparation-limits) | Count root fields (default 64) and aliases (100). Repeated selections can also exhaust the token, expanded selection, plan selection, or 256 KiB query text budget. |
| [Execution](protect-server.md) | Check resolver calls, list items, response bytes, and latency under concurrent load. Set the source timeout within the gateway's deadline. |
| [Plan cache](../reference/server.md#document-matching-and-plan-caching) | Watch `Resolver::cache_stats()` and process memory. Changing the number of aliases changes the query text and cache key. Changing only variable values does not. |

The resolver's `.capacity(...)` defaults to 1,024 successful entries.
Memory use can grow at the same capacity as plans retain larger documents. Check
for rejected requests before increasing capacity, since failed preparations
count as misses and never enter the cache.
