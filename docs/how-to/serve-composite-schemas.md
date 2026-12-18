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

The directory omits unknown IDs. Map `LoadError::MissingRecord` to
`Ok(None)` for nullable lookups. If one record fails, return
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
Gqlift's Axum endpoint does not accept an array of variable sets. If your
gateway uses variable batching for `@require`, disable it for this source.
Aliased lookups in one operation can still share a loader batch.

Keep the source endpoint private and [authenticate callers](authenticate-requests.md).
The source still resolves fields marked `@internal` for direct callers.
Before deploying, compose with the sources supplying `Person.region` and
`Team.name`, then run the client query through your gateway to verify
the resulting plan.
