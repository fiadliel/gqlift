# PostgreSQL with diesel-async

Run a PostgreSQL-backed API with cursor pagination, batched team reads, and
transactional writes. The optional Axum server adds JWT authentication.

## Before you begin

You need Rust 1.100 or later, a running PostgreSQL server, and permission to
create a database. This example uses Diesel 2.3, diesel-async 0.9, Tokio, and
bb8; the integration was tested with PostgreSQL 19.0.

Run commands from the repository root. Create a dedicated example database:

```sh
createdb gqlift_example
export DATABASE_URL='postgres://localhost/gqlift_example'
```

If your server needs different connection details, set `DATABASE_URL` to that
database's URL instead. The setup command creates tables and inserts missing
seed rows; it leaves existing rows unchanged.

## Run the CLI

```sh
cargo run -p gqlift-example-diesel-async -- setup
cargo run -p gqlift-example-diesel-async
cargo run -p gqlift-example-diesel-async -- '{"after":"person:v1:1:2","withCount":true}'
cargo run -p gqlift-example-diesel-async -- --dynamic '{"first":4}'
cargo run -p gqlift-example-diesel-async -- --allow-email '{"withEmail":true}'
cargo run -p gqlift-example-diesel-async -- --allow-write --rename '{"id":"1","name":"Ada Lovelace","teamName":"Computing"}'
```

Flags precede the single JSON variables argument. Omit `--allow-email` from the
email command to see a normal `forbidden` field error and a null email; the rest
of the response remains available. `TENANT_ID` defaults to `1`; set it to `2` to
read the other seeded tenant. These CLI inputs stand in for authenticated request
setup, rather than implementing a login system.

## Run the HTTP server

The optional HTTP server uses [huskarl-axum](https://docs.rs/huskarl-axum/latest/huskarl_axum/)
to validate RFC 9068 access tokens against a configured issuer, audience, and
JWKS URL. Verified `tenant_id` and `scope` claims populate the application's
typed request context. Field guards continue to enforce SDL annotations.

For a local demonstration, generate a public keyset and one-hour signed tokens:

```sh
cargo run -p gqlift-example-diesel-async --features server -- auth-fixtures
python3 -m http.server 8011 --bind 127.0.0.1 --directory target/diesel-auth/public
```

In another terminal, keep `DATABASE_URL` set and start the API:

```sh
export GQLIFT_AUTH_ISSUER='https://issuer.example'
export GQLIFT_AUTH_AUDIENCE='gqlift-diesel'
export GQLIFT_AUTH_JWKS_URL='http://127.0.0.1:8011/jwks.json'
cargo run -p gqlift-example-diesel-async --features server -- serve
```

POST to `http://127.0.0.1:3000/graphql` with a token from
`target/diesel-auth/tokens/`. The reader token has tenant 1 read access; the editor
also has email and write scopes; the other token reads tenant 2 with email
access. Only `public/` is served; token files are outside the JWKS server's web
root. With a real provider, supply its issuer, API audience, JWKS URL, and access
tokens instead. The example expects a positive integer `tenant_id` claim.
See [Use Diesel with async resolvers](../../docs/how-to/diesel-async.md) for the
connection-pool, batching, and transaction patterns used here.

## Find the source

| File | Purpose |
| --- | --- |
| [schema.graphql](schema.graphql) | Connection types, team relationship, and scope annotation |
| [operations.graphql](operations.graphql) | Registered query, rename mutation, and a serial-roots cache example |
| [build.rs](build.rs) | Runtime dispatch, authorization, and lookahead on `Query.people` |
| [setup.sql](setup.sql) | Explicit idempotent bootstrap and two-tenant demo data |
| [src/db.rs](src/db.rs) | Diesel tables, row models, pool, queries, and team loader source |
| [src/app.rs](src/app.rs) | Application models, resolvers, request context, and execution |
| [src/main.rs](src/main.rs) | Tokio CLI, setup, and optional server command |
| [src/server.rs](src/server.rs) | Huskarl-validated Axum route, claim-to-context mapping, loaders, and deadline |
| [src/auth.rs](src/auth.rs) | RFC 9068 validator configuration, tenant claims, and local signing fixtures |
| [src/tests.rs](src/tests.rs) | PostgreSQL tests isolated in fresh schemas with one-connection pools |

The schema uses ordinary model bindings. Edge and person models use `Arc`, so
member resolvers copy handles rather than row strings. The edge vector itself is
cloned when resolved. Each operation creates a fresh team loader; it batches
unique team IDs into one tenant-filtered query and caches the returned rows for
that operation. Repository methods check out connections only for their queries.

`--rename` selects `RenamePersonAndTeam`; `--allow-write` supplies its
`people:write` scope. The mutation renames the person and their existing team in
one transaction, affecting other people who share that team. It returns the
changed person and relationship. After commit it invalidates the team's cache
entry, so selected children load fresh data. Serial roots can rename the same
team again while earlier returned handles retain their original values. A failed
transaction rolls back that root's writes; earlier roots remain committed.

The sample bootstrap uses `CREATE TABLE IF NOT EXISTS` and inserts missing seed
rows; it leaves existing rows unchanged. It is an explicit development setup
command, not a versioned migration system.

## Run PostgreSQL checks

From the repository root, run the opt-in tests with a dedicated
[mise PostgreSQL daemon](https://mise.jdx.dev/daemons/presets.html#postgresql).
The test task starts PostgreSQL on an automatically selected port and
leaves it running for repeat runs.

```sh
mise run test:diesel
mise -C tests/postgres daemons stop postgres
```

### Using an existing database

Set `GQLIFT_DIESEL_TEST_DATABASE_URL` to a dedicated test database.
To use the example database configured above, run

```sh
GQLIFT_DIESEL_TEST_DATABASE_URL="$DATABASE_URL" \
  cargo test -p gqlift-example-diesel-async --features server -- --ignored
```

The tests create isolated schemas and use one-connection pools to exercise
transaction, cancellation, and connection-release behavior. Your database role
needs permission to create schemas and functions.
