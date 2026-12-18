# Run and explore the People CLI

Use Rust 1.100 or later. Run commands from the repository root. Each CLI
invocation starts with a fresh in-memory directory.

## Run a query

The CLI accepts a JSON variables object and writes a GraphQL response:

```sh
cargo run -p gqlift-example-people -- '{"ids":["1","2"],"prefix":"Dr. "}'
```

```json
{"data":{"people":[{"id":"1","name":"Dr. Ada","status":"ACTIVE"},{"id":"2","name":"Dr. Grace","status":"ACTIVE"}]}}
```

The registered query uses `note @include(if: $withNote)`. Add `"withNote": true`
to include `note` after `status`; the default is false. Excluded fields do not run
their resolvers or appear in the response. The CLI executes registered operations.
The build script enables runtime dispatch independently of Cargo features, so the
same bindings support the optional HTTP server. Each CLI invocation creates a
fresh directory; use the [HTTP server](http.md#start-the-server) to keep changes between requests.

## Follow a read from schema to backend

| File | What to learn |
| --- | --- |
| [Cargo.toml](Cargo.toml) | Runtime dependencies, build dependency, and optional HTTP features |
| [schema.graphql](schema.graphql) | Query fields, PeoplePage, Person, enum, and mutation input types |
| [operations.graphql](operations.graphql) | Registered queries and mutations with variables and defaults |
| [build.rs](build.rs) | Compile the schema and operations, with dynamic dispatch available for HTTP |
| [src/lib.rs](src/lib.rs) | Application models, loader source, resolver implementations, and CLI execution |
| [src/directory.rs](src/directory.rs) | Tenant-scoped browsing, filters, ID cursors, and page resolvers |
| [src/server.rs](src/server.rs) | Axum state, per-request context/loaders, operation lookup, and response handling |

For the first read, follow `run_cli` → `render` → `people::run` →
`people::execute` → `Api::resolve_people` → `Directory::fetch` in `src/lib.rs`.
`Models` maps `Person` to `Loaded<Person>`, a handle that keeps a fetched
record alive so child resolvers can borrow its fields. The ordinary `Person`
record implements no GraphQL traits.

The root resolver queues the requested IDs with `Loader::load_ref` and uses
`gqlift_loader::try_rows` to await them together. The execution driver calls
`Directory::fetch` with the queued keys as a batch. Awaiting each load in a
sequential loop would prevent that coalescing. The driver passes `cx.request` to
the source, which filters records using `request.tenant`; missing or inaccessible
IDs become field errors.

Try an overlapping list of IDs:

```sh
cargo run -p gqlift-example-people -- '{"ids":["1","2","1"],"prefix":""}'
```

The result keeps all three positions in order; the request-local loader fetches
each unique ID once. Then try `'{"ids":["3"]}'`: this record belongs to another
tenant and returns a `missing_record` error. Inspect `Directory::fetch` to replace
the in-memory lookup with your backend's batch read while retaining tenant
filtering.

### Browse without knowing IDs

The registered `PeopleDirectory` query lists the current tenant's people in
lexicographic ID order. Fetch one record and then pass its `endCursor` to the
next request:

```sh
cargo run -p gqlift-example-people -- directory '{"first":1}'
```

```json
{"data":{"directory":{"nodes":[{"id":"1","name":"Ada","status":"ACTIVE"}],"endCursor":"1","hasNextPage":true}}}
```

```sh
cargo run -p gqlift-example-people -- directory '{"first":1,"after":"1"}'
```

```json
{"data":{"directory":{"nodes":[{"id":"2","name":"Grace","status":"ACTIVE"}],"endCursor":"2","hasNextPage":false}}}
```

Filter by a name substring, status, or both:

```sh
cargo run -p gqlift-example-people -- directory '{"search":"gra","status":"ACTIVE"}'
```

`search` compares Unicode-lowercased strings; it does not remove accents. Filters
apply before pagination. The default page size is 20; values outside 1–100
return a `directory_page_size` field error. Omitted or null `after`, `search`,
and `status` mean no cursor or filter. Their explicit `null` defaults in the SDL
give resolvers `Option` arguments, while patch inputs retain three-state `Input`.

The [directory implementation](src/directory.rs) selects IDs under the tenant
scope, then loads selected records together through the request-local loader.
`PeoplePage` is another ordinary model associated through `Models::PeoplePage`.
ID cursors keep ordering stable when names change. An empty page has a null
`endCursor`. Pages and node reads reflect current state; pagination does not
retain a snapshot across requests. A real backend should perform the filtering,
ordering, and page limit in its database query.

The HTTP server accepts the registered `PeopleDirectory` operation or an arbitrary
selection such as `{ directory(search: "gra") { nodes { id name } hasNextPage } }`.
Each request gets fresh loaders, so subsequent reads see mutations.

## Run writes and patch inputs

Run the registered rename mutation with:

```sh
cargo run -p gqlift-example-people -- rename-person '{"id":"1","name":"Augusta"}'
```

```json
{"data":{"renamePerson":{"id":"1","name":"Augusta","status":"ACTIVE"}}}
```

Set the person's status with a generated enum input:

```sh
cargo run -p gqlift-example-people -- set-person-status '{"id":"1","status":"ARCHIVED"}'
```

```json
{"data":{"setPersonStatus":{"id":"1","name":"Ada","status":"ARCHIVED"}}}
```

Update several fields with one input object:

```sh
cargo run -p gqlift-example-people -- update-person '{"input":{"id":"1","status":"ARCHIVED","note":null}}'
```

```json
{"data":{"updatePerson":{"id":"1","name":"Ada","status":"ARCHIVED","note":null}}}
```

`UpdatePersonInput::builder().id("1").build()` requires its ID at compile time.
Optional patch fields retain `Input::Missing`, `Input::Null`, or `Input::Value`;
omit their setters to leave them missing. Pass the patch to
`update_person::Variables::builder().input(patch).build()`. Bon is supplied through
`gqlift`, so this application has no direct Bon dependency.
The resolver borrows `schema::inputs::values::UpdatePersonInput` through
`cx.args.input`. An omitted patch field leaves its record value unchanged;
explicit null clears `note`. Name and status are required in the stored record,
so explicitly clearing either produces a field error before the write. The resolver
uses `Input::reject_null(|| error)` to convert those fields to `Result<Option<T>, E>`:
omission becomes `None`, a value becomes `Some(value)`, and null constructs the error.

The native binder accepts `schema::enums::PersonStatus::Archived`. The application
stores backend status text, parses it with `str::parse`, and writes typed values
using `as_str()`. Enum parse errors convert directly through `?` to field errors
with code `enum_value`; the rejected value stays in the source for diagnostics.
No Serde implementation is needed on the model or enum.
Wire names retain the SDL spelling, while Rust variants use UpperCamelCase.
`PersonStatus::ALL` lists every variant; `Display` and `TryFrom<&str>` use the same
exact names.

If your model stores a Rust enum, [register a domain enum mapping](../../docs/reference/compiler.md#domain-enum-mappings)
and use `person::fields!(status)` to convert the member directly.

`renamePerson` updates the tenant's directory record, invalidates its loader key,
and reloads it.
`updatePerson` applies its patch under one directory lock and follows the same
cache invalidation contract. Reads and writes use `cx.loaders.source`, the backend
selected when constructing request context. Ordinary requests clone the shared
`api.directory`; the compound endpoint supplies an isolated transaction directory.
Previously returned records retain their original values and can be encoded
after a write.

## Adapt the resolver contracts

Start with [Cargo.toml](Cargo.toml), [build.rs](build.rs), the
[schema](schema.graphql), and the [registered query](operations.graphql).
The build script writes bindings to Cargo's output directory. Include those
bindings in a `schema` module, as [lib.rs](src/lib.rs) does.

Choose request data and loaders in `schema::Schema` and bind model types in
`schema::Models`. Implement
`schema::objects::query::Resolvers`, `schema::objects::mutation::Resolvers`,
`schema::objects::person::Resolvers`, and `schema::objects::people_page::Resolvers` on the API type. The native
`Person` record has no GraphQL traits. Here `Models::Person` is `Loaded<Person>`:
storage retains the loaded handles so child resolvers can borrow record fields
after the backend batch completes. The separate `gqlift-loader` crate supplies
`Loader`, `Loaded`, `Source`, and `try_rows`, which awaits selected loads together
and propagates a failed load.
`Directory` chooses `ResolverError` as its backend error; `LoadError<ResolverError>`
converts into the resolver error at field boundaries. The operation's driver
serves the directory loader.

Application state has three default roles:

| Location | Role in this example | Typical production data |
| --- | --- | --- |
| `Api` / `&self` | Shared `Directory` service | Database pools, HTTP clients, configuration |
| `Schema::Request` / `cx.request` | Authenticated tenant | Identity, tenant, deadlines, transaction or snapshot |
| `cx.loaders` | Request-local `Loader<Directory>` | Batched reads and cached outcomes for the request |

The caller chooses the lifetimes; these roles are conventions. Each fresh loader
source holds a clone of `api.directory`, sharing the backend through its `Arc`
while keeping the read cache local to the request. HTTP application state retains
the API across requests. The CLI constructs it for its single operation. The
[compound mutation guide](../../docs/how-to/transact-mutations.md) shows how the
application supplies a transaction source and commits after successful encoding.

Import the field modules with `use schema::objects::{mutation, person, query};`.
Resolvers receive plain per-field inputs such as
`person::context::Name<'a, Self>` or `mutation::context::UpdatePerson<'a, Self>`, with `cx.parent`, `cx.args`,
`cx.request`, and `cx.loaders`. Root fields have `()` parents. Adding arguments
changes `cx.args` without changing the resolver's signature. The `id` resolver
uses `person::fields!(id, note)` to borrow the matching model members;
`name` remains a custom method because it handles arguments. For direct resolver
tests, construct arguments with `person::args::Name::new(...)`.

Generated argument fields show their borrowing types in rustdoc. A scalar text
argument such as the defaulted `prefix` uses `Option<&str>`: omission receives
the default and explicit null becomes `None`. The list argument `ids` is a slice
of `Cow<str>` items. `load_ref(id)` looks up each borrowed ID and only
creates an owned string key when needed by the loader.

The CLI uses the one-call request path:

```rust,ignore
let response = people::run(&api, &context, &variables).await?;
```

This validates variables, owns temporary storage, executes, and returns an owned
response with `body`, `status`, and `cache_policy`. Use `run_into` to append JSON
to a reusable output buffer. Input and encoding failures return `gqlift::operation::Error`;
resolver errors appear in the GraphQL response. For reusable storage or direct
response inspection, use the explicit steps:

```rust,ignore
use schema::operations::people;

let inputs = people::decode(&variables)?;
let mut storage = people::Storage::default();
let response = people::execute(
    &api,
    ResolverContext::borrowed(&request, &loaders),
    &inputs,
    &mut storage,
).await;
response.encode_into(&mut output)?;
```

Keep variables, inputs, context, loaders, and storage alive until encoding ends.
After dropping the response, reuse storage for another execution. Reset retained
models with `storage.reset()` when returning storage to a pool. The loader's cache
belongs to this request and its tenant. Selecting ID `3`, which belongs to another
tenant, returns a `missing_record` field error.

Use `people::bind(people::Variables::builder().ids(ids).build())` for typed native
inputs. Required fields use plain values; nullable and defaulted fields preserve
`Input::Missing`, `Input::Null`, or `Input::Value` until binding applies defaults.
Both binding paths support reusing operation storage.

Generate the API documentation from the workspace root:

```sh
cargo doc -p gqlift-example-people --no-deps
```

Start at `target/doc/gqlift_example_people/schema/operations/people/index.html`.
It documents `run`, `decode`, `bind`, `execute`, `Variables`, `Inputs`, `Storage`, and
`Data`. Resolver signatures are under `schema/objects/`.

## Try a change

Add `displayName: String!` to `Person` in the SDL and select it in `People`.
Implement the generated `resolve_display_name` method on `Api`, reading
`cx.parent.name`. Rebuild and observe the added response field. Then add an
argument to that field and read it through `cx.args` to see how generated
contexts keep resolver signatures stable.

When moving to a real backend, replace the directory's batch read and write
methods, keep loader caches scoped to each request, and invalidate affected keys
after writes. Construct `Request.tenant` from your application's authentication
layer in the HTTP handler.
