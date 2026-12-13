# Execution from schema to response

Follow a query through generation, operation selection, binding, execution,
completion, and encoding. For the main design choices, see [Engine architecture](architecture.md).

## Step-by-step: from schema to JSON bytes

To see how the pieces fit together, follow a single query through every stage
of the system:

```graphql
query GetPeople($ids: [ID!]!) {
  people(ids: $ids) {
    id
    name
    company {
      name
    }
  }
}
```

```text
Build time                                Request time
──────────                                ────────────
schema.graphql ──┐                        HTTP request / native call
                 ▼                                   │
operations.graphql ──► gqlift-build                  ▼
                       (collect → plan → emit)  1. Resolve operation (registry or plan cache)
                             │                       │
                             ▼                       ▼
                       Generated Rust           2. Coerce variables & bind arguments (Inputs)
                       (Schema, objects::*,          │
                        operations::*,               ▼
                        optional dynamic)       3. Drive resolvers & batch loaders (Storage)
                                                     │
                                                     ▼
                                                4. Complete & propagate nulls (if !clean)
                                                     │
                                                     ▼
                                                5. Encode JSON directly to caller Vec<u8>
```

### Step 1: Build-time compilation (`gqlift-build`)

At build time, `gqlift-build` validates your schema SDL and registered
operations using Apollo Compiler. Code generation runs through a three-stage
pipeline:

1. **Collect:** `gqlift-frontend` expands named and inline fragments, merges
   compatible occurrences by response key, and records `@include`/`@skip`
   conditions and occurrence order. `gqlift-build` lowers each selected field
   into a concrete output representation—scalar cell, scalar column, singular
   object, or object column—distinguishing repetition from list output and
   repetition inherited from parent rows. It assigns stable operation-local
   field indices, links children to parents, and classifies each resolver's
   source, telemetry, and lookahead policies.
2. **Plan:** Planning chooses root scheduling (concurrent roots for queries,
   serial roots for mutations, source setup plus event execution for
   subscriptions), decides whether to emit nested futures or flat field tasks,
   and determines authorization guard placement.
3. **Emit:** Emitters produce Rust token streams with `quote` and
   `proc-macro2`, parse them into a syntax tree, and format them with
   `prettyplease`:
   - A shared `Schema` trait holding associated types (`Request`, `Loaders`,
     and `Model<Object>`).
   - One trait per concrete object under `objects` (with `resolve_<field>`
     methods) and an automatic `Resolvers` marker trait for applications that
     implement all reachable object traits.
   - One snake-case module per registered operation under `operations`,
     exposing `Variables`, `Inputs`, `Storage`, `Data`, `bind`, `decode`,
     `execute`, `run` (owned bytes), and `run_into` (caller-owned buffer).
   - Optional schema-wide `dynamic` dispatch (when `.runtime_dispatch(true)` is
     enabled) and optional fixed-endpoint `CONTRACT` metadata (when
     `.operation_contracts(true)` is enabled).

For the `GetPeople` example, `gqlift-build` emits `objects::Query`,
`objects::Person`, `objects::Company`, and `operations::get_people`. The
operation function bounds `Self` only by `Schema` and the object traits that
`GetPeople` actually reaches. Built-in `__typename` and introspection fields
add no object-trait bounds.

#### Atomic output publishing and crate sharding

Both the default split layout and the compact layout (`.split_files(false)`) use
the same publisher with a per-output lock and a `<output>.parts` ownership
manifest. Before replacing any file, the publisher records the union of
previous and next part names and staging directories. Unchanged files keep
their existing timestamps (preserving Cargo incremental compilation), changed
parts swap in atomically, obsolete owned parts are removed, and the manifest
commits last. Unknown files and symlinks are never silently deleted.

For very large schemas or operation sets, `Compiler::schema_module(path)`
splits code generation across multiple Cargo crates: a shared *schema-core*
crate compiles the schema traits, objects, inputs, enums, scalars, and
directives once, while independent *shard* crates emit subsets of registered
operations, fixed-endpoint contracts, or `dynamic` dispatch referencing that
schema module. Each shard compiles in parallel across separate `rustc`
processes and carries a build-time schema-fingerprint assertion so mismatched
shards fail to compile.

### Step 2: Request reception and operation resolution

When a request arrives over HTTP (`gqlift-axum` and `gqlift-server`):

1. **Decode the envelope:** The HTTP layer parses the JSON POST body (or GET
   query parameters) into a borrowed envelope and negotiates media types
   (`application/graphql-response+json` or `application/json`). Variable
   payloads stay as borrowed raw JSON slices until binding requests each
   declared variable.
2. **Resolve the operation:** `gqlift_server::Resolver<schema::Definition>`
   maps the request to either a compiled `registered::Operation` or a
   `dynamic::Plan`:
   - **Exact registered document text** matches immediately and bypasses
     parsing, preparation limits, and the plan cache—even when the interpreter
     is enabled.
   - **Registered operation names** (when explicitly enabled via
     `allow_registered_names`) resolve directly from the registry without query
     text or an interpreter.
   - **Unregistered query text** follows the `interpreter` Cargo feature through
     dependency build metadata, generated dispatch, and resolver defaults.
     Explicit compiler or resolver overrides can disable it. The resolver looks up
     `(SHA-256(document), operation_name)` in a bounded local cache. On a miss,
     it enforces `interpreter::Limits`, validates the full document, normalizes
     the selected operation and reachable fragments, and checks whether the
     normalized text matches a compiled operation. If it matches, execution
     uses compiled dispatch; otherwise the interpreter builds a `dynamic::Plan`
     and caches the resolution.

The plan cache stores only successful structural resolutions—never variables,
authorization decisions, loader state, or response data. Preparation and
execution run outside the cache mutex.

### Step 3: Variable coercion and argument binding

Before any resolver runs, `decode` (for wire JSON) or `bind` (for typed native
`Variables` structs) validates every declared variable and prepares field
arguments:

- **Variable errors stop the request early.** Missing required variables,
  out-of-range integers, non-finite floats, unknown enum symbols, or custom
  scalar failures return an `InputError` with the variable name, nested input
  field path, and list indices. Unknown wire variable keys are ignored on
  ordinary GraphQL endpoints.
- **Arguments bind into request-owned `Inputs`.** Each selected field gets a
  typed argument slot in `Inputs`. Scalar text borrows directly from the raw
  JSON input when unescaped; coerced lists and integer-to-ID conversions
  materialize owned buffers inside `Inputs`. Keeping `Inputs` separate from
  reusable model `Storage` guarantees that request-lifetime borrows never
  survive across storage resets.
- **Argument errors stay on the field.** Following the GraphQL specification,
  an argument coercion error (such as a bad variable value inside an argument
  expression) does not abort the whole request. It is stored in that field's
  argument slot and turned into a `FieldError` only if parent rows actually
  reach that field.
- **Conditional selection resolves during binding.** For operations with
  `@include` or `@skip`, binding evaluates all condition variables (using
  non-null Boolean coercion), picks the first included occurrence of each
  response key, and computes each parent group's response order. Skipped
  subtrees never construct resolver futures.

For `GetPeople`, binding validates `$ids: [ID!]!`, borrows or materializes the
ID list into `Inputs`, and hands a borrowed slice to `Query::resolve_people`.

### Step 4: Execution and cooperative batching

`execute` borrows `&mut Storage` exclusively, splits it into disjoint mutable
destinations (one per selected object field), and hands a lazy operation
factory to `gqlift_loader::drive_with`:

1. **Lazy construction:** `drive_with` constructs the operation future inside
   the driver's own async state machine so a wide unpolled future is never
   copied on the stack during initialization.
2. **Root execution:** `Query::resolve_people` runs and returns
   `Result<Vec<Person>, ResolverError>`.
3. **Publication and freezing:** The engine clears `Storage.people` (keeping
   its heap capacity), moves the returned `Person` models into that contiguous
   `Vec<Person>`, records the list range in a request-local `Column`, and
   freezes `Storage.people` into a shared slice `&[Person]`.
4. **Concurrent descendant scheduling:** Now that `&[Person]` is frozen, the
   children of `people` (`id`, `name`, and `company`) all become runnable at
   once and are joined concurrently:
   - `id` and `name` iterate over `&[Person]` and return borrowed
     `Cow::Borrowed(&cx.parent.name)` strings into their respective
     `ScalarColumn`s.
   - `company` runs for every `Person` in `&[Person]` concurrently via
     `loading::rows`. Each resolver calls `cx.loaders.companies.load(person.company_id)`.
5. **Batched loading:** When every runnable resolver is waiting on a loader,
   `drive_with` polls the loader set's `Serve` future. All queued company IDs
   across all `Person` rows—and across any other concurrent subtrees sharing
   the same loader—coalesce into one `Source::fetch` batch. When the batch
   publishes results, `Progress::published()` increments a revision counter and
   the driver immediately re-polls the operation.
6. **Next level:** Once all `company` calls finish, `Storage.companies` fills
   with the returned `Company` models, freezes into `&[Company]`, and unblocks
   `company.name`.

Notice what does *not* happen: there is no operation-wide depth barrier. If
`GetPeople` also selected an unrelated root field `stats`, `stats` and its
entire subtree progress independently of `people`, while still sharing loader
batches whenever their demands are ready during the same driver poll.

### Step 5: Completion and null propagation

During publication, every `Column` and `ScalarColumn` records a `clean: bool`
flag. A column is clean if it saw no resolver errors, no scalar normalization
failures (such as `NaN` floats), and no `Null` in a non-nullable position.

- **Fast path (no errors):** Generated code combines column flags with
  non-short-circuit `clean &= ...;` statements. When every column is clean,
  `Data::take_errors` skips `Completion` completely—allocating no path stack
  and touching no fields.
- **Error path:** When any column is dirty, `Completion` walks the response in
  deterministic selection and list order. It pushes field keys and list indices
  onto a single reusable traversal stack, snapshots the path into a
  `FieldError` only when recording an error, and propagates required-field
  failures upward until a `Nullable` or `SemanticNonNull` wrapper catches them
  (turning that node into `Node::Null`) or until propagation nulls the root
  `"data"` field. Sibling fields still complete so all errors are collected
  deterministically. `@semanticNonNull` fields use `SemanticNonNull<S>` so
  application resolvers return non-null Rust values (and OpenAPI schemas can
  treat them as non-null) while GraphQL execution still treats the field as a
  nullable error boundary.

### Step 6: Direct JSON encoding

With completion done, `encode_into` walks the completed columns in selection
order and appends UTF-8 JSON bytes directly to a caller-owned `Vec<u8>`:

- String values and response keys use SIMD escaping (`json-escape-simd`).
- Integers use `itoa`; floats use `zmij`.
- Borrowed `Cow::Borrowed(&str)` values point straight into frozen `Storage`
  models, `Inputs`, or `Request` data—no intermediate `serde_json::Value` tree
  is ever built.
- If errors exist, `"errors"` is written with each error's public `message`,
  nonempty `locations` (interpreted path only), `path`, and nonempty
  `extensions`. Private backend `source()` chains are never serialized.

When the response drops, borrows end. `Storage` keeps its allocated model
vectors (and their capacity) until the next `execute` clears them or the caller
explicitly resets or drops `Storage`.

