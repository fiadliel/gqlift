# Project portfolio

Follow a project through its lead to the lead's team, then try renaming it
as two different people. This command-line application uses registered
operations and in-memory services. Run it from the workspace root.

```sh
cargo run -p gqlift-example-portfolio
cargo test -p gqlift-example-portfolio
```

The first query lists three projects. Grace tries to rename **Compiler** and
gets a GraphQL error with code `FORBIDDEN`. Ada leads that project, so her
edit succeeds. Grace's next query shows **Incremental compiler**. Restarting
the process restores the sample data.

## Follow the query

1. [build.rs](build.rs) starts with [two empty roots](schema.graphql).
   Each domain adds fields with `extend type` in its own schema file.
   The compiler combines all the operation files, so the
   [Portfolio query](src/projects/operations.graphql) can use the
   [StaffCard fragment](src/people/operations.graphql).
2. [main.rs](src/main.rs) binds the models and creates a fresh request and
   loader set for each operation. The service state survives across requests.
3. [Projects](src/projects/mod.rs) implements `query::groups::Projects` on
   `Api`. It reads the catalog and resolves each lead through the people loader.
4. [People](src/people/mod.rs) fetches both distinct leads together. Ada
   leads two projects, so three lead selections need only two keys.
   [Teams](src/teams/mod.rs) fetches Research and Systems together.
   [The tests](src/tests.rs) check both batches on two successive requests.

Each adapter imports individual generated modules. In that layout, use
`project::fields!(in crate::schema; id, title)` to give the macro an explicit
path. The short form assumes `schema` is in scope.

## Where the rules live

The [directory](directory/src/lib.rs) and [project catalog](projects/src/lib.rs)
are ordinary Rust crates with no GraphQL dependencies. The directory provides
bulk reads. The catalog checks ownership and validates the title under the
same lock as the write. It returns an updated snapshot, so the mutation can
resolve its nested lead and team after releasing the lock.

The application supplies the viewer through request state. The demo uses
fixed identities. A server would derive the viewer from its authenticated
session. The [mutation adapter](src/projects/mod.rs) maps service errors
to public GraphQL messages and codes.

To explore the boundary, add a field to `extend type Query` in
[src/projects/schema.graphql](src/projects/schema.graphql). Implement the
new method in `query::groups::Projects` and select it in a registered query.
The people and team implementations can stay as they are.
