# Engine architecture

Understand how generated Rust, column storage, and cooperative batching fit
together. This guide is for contributors changing the engine.

For library usage and tutorials, see the [documentation index](../README.md).
For build commands, tests, and a file-by-file code-generator walkthrough, see
the [development guide](README.md).

## Find the relevant design

| Topic | Page |
| --- | --- |
| Build-time compilation through JSON output | [Execution flow](execution.md). |
| Column storage, future layout, and allocation | [Storage and execution costs](storage.md). |
| Mutations, subscriptions, errors, guards, telemetry, and fixed endpoints | [Execution modes and subsystems](subsystems.md). |
| Behavior to preserve when changing the engine | [Regression contracts](regressions.md). |
| Cooperative loader driving and cache generations | [Loader architecture](loader.md). |

## Design goals and mental model

Gqlift generates schema-specific storage and execution code, then delegates
shared algorithms to runtime libraries. This keeps model ownership and
response layout explicit through execution.

Four choices shape the engine:

1. **Generate wiring at build time; keep algorithms in libraries.**
   `gqlift-build` validates your GraphQL SDL and optional registered operations
   at build time, then generates concrete Rust traits, storage types, and
   execution joins. Coercion, scheduling, null propagation, and JSON encoding
   stay in the `gqlift` runtime crate.
2. **Keep application models independent of GraphQL.** Your domain structs
   implement no GraphQL traits. Instead, your API type implements generated
   object resolver traits and maps each GraphQL object to an ordinary Rust
   model type.
3. **Store field results in columns.** Models and field results live in flat
   per-field vectors rather than nested object maps. Descendant resolvers borrow
   slices of parent models directly, and responses borrow strings from those
   models until JSON encoding finishes.
4. **Share one engine across compiled and dynamic queries.** Precompiled
   (*registered*) operations run with zero runtime parser or compiler
   dependencies. Ad-hoc (*interpreted*) queries use the optional `interpreter`
   feature to build a runtime plan. Both paths call the same application
   resolvers and share the same coercion, loader driver, completion, and
   encoding code.

The workspace forbids unsafe code by default. The `gqlift` crate denies it
with one scoped exception in `execution::rows::PinnedRows::iter_mut`. This projects
a pinned boxed slice onto disjoint pinned elements. The allocation stays
fixed until the batch completes or is cancelled. Performance is treated
as a measurement task that tracks allocation calls, retained memory, future
layout, execution time, generated source size, binary size, and compilation
time independently.

### Execution vocabulary

The engine uses four terms for processing a field's output:

| Phase | Responsibility |
| --- | --- |
| Resolve | Obtain an application value or resolver error. |
| Publish | Normalize scalar values, store models, and record response topology for descendant execution and response traversal. |
| Complete | Collect field errors and apply GraphQL null propagation through the recorded response topology. |
| Encode | Write the completed response directly to JSON bytes. |

An output **shape** describes scalar or object leaves, list nesting, and
nullability. Its runtime policy governs publication, completion, and encoding.
**Parent cardinality** describes whether a field receives a single parent or
multiple parent rows; repetition can come from those rows as well as from a
list in the field's own output.

### Workspace crates

Gqlift splits build-time code generation, core execution, data loading, and
HTTP transport into focused crates:

| Crate | Responsibility |
| --- | --- |
| `gqlift-frontend` | Shared GraphQL analysis over Apollo Compiler documents: field collection, fragment expansion, directive conditions, concrete type discovery, and operation normalization. |
| `gqlift-build` | Build-time SDL and operation validation plus Rust code generation. Depends on `gqlift-frontend` and Apollo Compiler, not on `gqlift`. |
| `gqlift` | Core runtime: input coercion, output shapes, completion, errors, execution budgets, telemetry macros, direct JSON encoding, and the optional `interpreter` feature. Default features have no dependency on Apollo Compiler or `gqlift-frontend`. |
| `gqlift-loader` | Standalone request-local batching, caching, and cooperative operation driver (`Serve`, `Loader`, `drive_with`, `rows`). Has no dependency on GraphQL types. |
| `gqlift-loader-derive` | Generates `Serve` implementations for `loaders!` after conditional fields are resolved. |
| `gqlift-server` | Operation resolution, normalized document matching, bounded SHA-256 plan cache, and framework-independent HTTP/SSE policy. |
| `gqlift-axum` | Axum extractors, JSON POST/GET handlers, optional GraphQL-over-SSE (`sse`), and fixed-endpoint routing. |
| `gqlift-openapi` | Fixed-operation REST endpoint execution, root projection, strict HTTP parameter binding, and OpenAPI 3.1/3.2 document generation. |
| `gqlift-http-contract` | Shared HTTP method, header, status, and path-template validation used by both `gqlift-build` and `gqlift-openapi`. |

### Three places for application state

Every resolver receives an explicit, copyable field context
(`objects::<object>::<Field><'a, Self>`) that separates state by lifetime:

- **`&self` (the API value):** Long-lived shared services such as database
  pools, HTTP clients, and configuration.
- **`cx.request` (`Schema::Request`):** Per-request identity, tenant,
  transaction, deadline, or optional request allocator.
- **`cx.loaders` (`Schema::Loaders`):** Per-request batched read caches.

`ResolverContext<C, L>` owns request state and loaders. Execution accepts
`&context` or a view from `ResolverContext::borrowed(&request, &loaders)` and
passes a small `Copy` view into each field context without cloning request
state or caches. `ResolverContext` implements `Default` only when both `C` and
`L` implement `Default`, without imposing `Default` on schema contracts.

