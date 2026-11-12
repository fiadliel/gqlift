# Errors and null propagation

GraphQL distinguishes between **request errors** (the request could not be
executed) and **field errors** (a resolver or argument failed during
execution). Gqlift preserves this distinction in both its Rust types and its
HTTP responses, while keeping internal backend causes out of client payloads.

## Request errors vs. field errors

| Stage | Rust type | GraphQL response | HTTP status (`application/graphql-response+json`) |
| --- | --- | --- | --- |
| Envelope, syntax, validation, limits, or variable coercion | `InputError` / `gqlift_server::Error` | No `data` key; `errors` array only. | 400, 403, 422, or 504 |
| Field argument coercion, guard denial, or resolver failure | `ResolverError` → `FieldError` | `data` (partial or `null`) + `errors` array with `path`. | 294 (or 200 for `application/json`) |

Two subtle GraphQL rules are worth remembering:

- **Variable errors abort the request before any resolver runs.** An invalid
  variable value fails binding and returns `InputError`.
- **Field argument errors are field errors.** If a field's argument expression
  fails coercion, Gqlift attaches the error to that field. The error appears in
  the response *only* if parent rows actually reach that field.

## Public messages vs. private backend causes

`ResolverError` owns an immutable `Arc` payload with three parts:

1. **Public `message`:** Safe, user-facing text serialized into GraphQL JSON.
2. **Public `extensions`:** A format-neutral `BTreeMap<String, ExtensionValue>`
   where `extensions.code` is the single source of truth for machine-readable
   error codes.
3. **Private `source()` cause:** An optional boxed `std::error::Error` retained
   in SNAFU's error chain for server-side logging and debugging.

Gqlift **never** serializes the `source()` chain to JSON. Always choose a safe
public message when mapping database or upstream errors, and attach the
underlying error with `.source(...)`.

Because `ResolverError` is `Arc`-backed, cloning it shares the payload without
copying. When a single cached `gqlift-loader` backend failure is read by
multiple aliases or list rows, each occurrence gets its own `FieldError` with
its distinct response `path` (and interpreted query `locations`) while sharing
one error payload and backend cause.

## How null propagation works

After resolvers finish, Gqlift completes the response in deterministic
selection and list order:

- If a **nullable** field fails (or returns `Err`), Gqlift records a
  `FieldError` at that field's path and sets the field's value to `null`.
  Sibling fields and parent objects remain intact.
- If a **non-nullable** field (`String!`, `[Item!]!`, etc.) fails or returns a
  non-finite float, Gqlift records the `FieldError` and bubbles the failure up
  to the nearest nullable ancestor (a nullable list item, nullable field, or
  the operation root, setting `"data": null`).
- Even when an ancestor turns `null`, Gqlift still completes sibling fields in
  deterministic order so all errors are collected.

When every column in a response is clean (no resolver errors, no invalid
scalars, and no null in a non-nullable slot), Gqlift skips the completion walk
altogether.

## Client-selected error behavior (`onError`)

GraphQL requests can select `"onError": "PROPAGATE"` or `"onError": "NULL"`
alongside `query`, `operationName`, and `variables`. Omitting `onError` uses
`PROPAGATE`, the null propagation described above. Explicit `null`, unknown
values, and the unsupported `HALT` mode are rejected before execution.
This implements the `PROPAGATE` and `NULL` modes of the experimental
[GraphQL error behaviors proposal](https://github.com/graphql/graphql-spec/pull/1163).

With `NULL`, only the failed response position becomes null, even when its schema
type is non-null. Successful sibling fields, parent objects, and other list items
remain in the response. Errors still carry their original paths; clients must
inspect those paths before reading values that their schema declares non-null.
Variable coercion and other request errors still prevent execution.

The selection applies to registered and interpreted queries and mutations, HTTP
GET/POST, SSE, and WebSocket requests. Subscription events each use the selected
mode; field errors do not terminate the source. Under `NULL`, an ordinary field
error in a mutation root does not prevent later roots from executing. Execution
budgets and timeouts still stop work independently of the selected mode.

Rust callers select the mode on the borrowed execution context:

```rust,ignore
use gqlift::{execution::ErrorBehavior, wiring::IntoResolverContext};

let context = (&resources).with_on_error(ErrorBehavior::Null);
let response = schema::operations::read::execute(&api, &context, &mut storage).await;
```

GraphQL context-factory runners (`run_with_context`, `run_into_with_context`, and
`Resolved::execute_with_context`) take an explicit `ErrorBehavior` argument.
`GraphqlRequest::execute_with_context` reads that choice from the request envelope.

For subscription runners, use `.with_on_error(ErrorBehavior::Null)` or set
`subscription::Options::builder().on_error(ErrorBehavior::Null)`. Fixed
REST/OpenAPI and MCP endpoints continue to reject responses containing field
errors; their successful response contracts remain unchanged.

## Semantic non-nullability (`@semanticNonNull`)

GraphQL's `!` modifier couples two concerns: promising that a value is never
`null` on success, and bubbling errors up to wipe out sibling fields. When you
want non-null values on success without destructive error bubbling, declare the
standard directive in your schema and apply it to nullable fields:

```graphql
directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION

type Query {
    user(id: ID!): User @semanticNonNull
    posts: [Post] @semanticNonNull(levels: [0, 1])
}
```

- **GraphQL wire & completion:** The field remains nullable in SDL and
  introspection. If the resolver returns `Err(...)`, a non-null child bubbles
  up, or a float is non-finite, Gqlift records the `FieldError` and turns that
  position into `null` without bubbling further up.
- **Rust resolvers & `fields!`:** Gqlift narrows the generated resolver return
  type at every `@semanticNonNull` level (for example `Result<User, ResolverError>`
  and `Result<Vec<Post>, ResolverError>` instead of `Option<...>`), proving at
  compile time that an error-free execution cannot return `null`.
- **OpenAPI / REST endpoints:** Because fixed endpoints reject any response
  containing field errors, `@semanticNonNull` levels are guaranteed non-null in
  every successful HTTP response and are exported as non-null in OpenAPI 3.1
  schemas (and treated as non-null for root projections, `.branch(...)`, and
  `.with_on_null(...)`).
- **Directive name & metadata:** Only the plain `@semanticNonNull` directive
  name is recognized; `@link`-namespaced aliases (such as
  `@nullability__semanticNonNull`) are treated as ordinary custom directives.
  Like other schema directives, `@semanticNonNull` keeps its generated typed
  view in `directives()`.
