# Registered and runtime operations

Gqlift supports two ways to execute GraphQL operations: **registered
operations** compiled at build time, and **runtime documents** prepared on
demand by an optional interpreter. Both paths call the same application
resolvers and share the same input coercion, loader driving, null propagation,
and JSON encoding.

## Comparing the two paths

| Characteristic | Registered operations | Runtime documents |
| --- | --- | --- |
| Where preparation happens | Build time (`operations.graphql` + `build.rs`) | Request time (`gqlift/interpreter`) |
| Runtime GraphQL parser required | No | Yes |
| Arbitrary client queries allowed | No (only compiled operations) | Yes |
| Future and work representation | Inline generated Rust joins | Boxed field futures over a `dynamic::Plan` |
| Error `locations` in JSON | Omitted (no client source document) | Included (Unicode scalar columns) |
| Adding a new query | Requires rebuilding the application | Immediate |

### When to use registered operations only

If you control your clients (first-party web/mobile apps, internal services, or
fixed REST/OpenAPI endpoints), registered-only mode gives you the smallest
binary, fastest compilation, lowest per-request overhead, and strongest defense
against untrusted query documents. Leave `.runtime_dispatch(false)` (the
default) in `build.rs` and omit the `interpreter` Cargo feature.

### When to enable runtime documents

If you need GraphiQL, third-party clients, or ad-hoc queries alongside compiled
operations, opt in at three independent boundaries:

1. Generate runtime dispatch in `build.rs` with `.runtime_dispatch(true)`.
2. Enable the `interpreter` Cargo feature on `gqlift`, `gqlift-server`, or
   `gqlift-axum`.
3. Enable `.runtime_documents(true)` (and optionally
   `.runtime_subscriptions(true)`) on `gqlift_server::Resolver`.

Separating the Cargo feature from the resolver setting lets one binary enable
interpretation for an internal route while keeping a public route locked to
registered operations.

## Document matching and plan caching

`gqlift_server::Resolver<schema::Definition>` resolves incoming requests in
this order:

1. **Exact registered text:** If the incoming `query` string exactly matches a
   registered operation's `document()`, the resolver dispatches straight to the
   compiled operation—bypassing parsing, preparation limits, and the plan
   cache, even when the interpreter is enabled.
2. **Registered name (opt-in):** If `RouteOptions::allow_registered_names` is
   enabled and the client sends `operationName` without `query`, the resolver
   looks up the compiled operation by exact case-sensitive name.
3. **Plan cache lookup:** Otherwise, when runtime documents are enabled, the
   resolver looks up `(SHA-256(document), operation_name)` in a bounded local
   cache (default: 1,024 entries; insertion-order eviction; `capacity(0)`
   disables caching).
4. **Preparation and normalization (cache miss):** The interpreter enforces
   `interpreter::Limits`, validates the entire document, and normalizes the
   selected operation and its reachable fragments (stripping formatting and
   comments while preserving names, aliases, field order, and literals). If the
   normalized text matches a registered operation, the resolver records and
   uses compiled dispatch; otherwise it constructs a `dynamic::Plan`.

Cache entries store only structural resolution results—never variable values,
identities, authorization decisions, loader caches, or response data.
Preparation budgets are immutable per resolver instance, so every cached plan
has already passed those limits. Failed preparations are never cached.
