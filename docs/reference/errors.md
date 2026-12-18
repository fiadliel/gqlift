# Error types and codes

Look up [error types](#core-error-types), [derive attributes](#resolvererror-derive),
and [built-in error codes](#built-in-extensionscode-values).

## Core error types

| Type | Crate | Role |
| --- | --- | --- |
| `ResolverError` | `gqlift` | Immutable `Arc`-backed failure returned by resolvers and guards (`gqlift::Result<T>`). Carries public `message`, `extensions`, and optional private `source()`. |
| `FieldError` | `gqlift` | Execution error recorded during completion, wrapping a `ResolverError` with its response `path` and optional interpreted `locations`. |
| `InputError` | `gqlift` | Variable or field-argument coercion failure with nested input paths and optional structured codec cause. |
| `LoadError<E>` | `gqlift-loader` | Loader outcome error: `Backend(Arc<E>)`, `MissingRecord`, `Cancelled`, or `Misuse`. Converted to `ResolverError` via `IntoResolverError` or `ResolverError::from_load_error`. |
| `ExtensionValue` | `gqlift` | Format-neutral extension payload (`Null`, `String`, `Int`, `Float`, `Boolean`, `List`, `Map`). |

### Input errors

Use `InputError::new(InputErrorKind::NonNull)` for a built-in error or
`InputError::invalid(code)` for an application-specific code. Read the kind
with `kind()`, the code with `code()`, and the input path with `path()`.

The kind determines which details you can inspect through `source()`.

- `TypeMismatch` retains the expected type and the kind of value received.
- `Conversion` retains the original error from the codec or binding.
- `NonNull` and other validation errors have no underlying cause.

At build time and at runtime, validation reports list field and type errors
before errors about unused variables and fragments. The reports include all
diagnostics.

## `ResolverError` derive

`#[derive(gqlift::ResolverError)]` implements `From<YourError> for gqlift::ResolverError`.
You can use `?` to return the error from a resolver or guard. The original
error must implement `std::error::Error + Send + Sync + 'static`. Snafu is optional.

Use string literals for all options in `#[gqlift(...)]`. You can set each
option once per struct, enum, or variant.

| Option | Where it goes | Effect |
| --- | --- | --- |
| `code` | Required on the struct or each enum variant | Sets `extensions.code` in the response. |
| `message` | Optional on the struct or each enum variant | Sets the public message. Defaults to `code`. |
| `crate` | Optional on the struct or enum | Sets the Rust path to Gqlift. Defaults to `::gqlift`. |

If you renamed the dependency to `my_api` in `Cargo.toml`, use
`#[derive(my_api::ResolverError)]` with `#[gqlift(crate = "my_api")]`.

Gqlift keeps the original error in `Error::source()`. It never uses the
error's `Display` text as the public message. For an example, see
[Give an application error a public code](../how-to/handle-errors.md#give-an-application-error-a-public-code).

For loader errors wrapped in `Arc`, see [Translate backend errors once](../how-to/batch-reads.md#2-translate-backend-errors-once).

## Convert options, results, and loader outcomes

Import `gqlift::prelude::*` to enable these methods.

On `Option<T>`, `.resolver_err(message, code)` returns `Ok(value)` for
`Some(value)` and a public error without a private cause for `None`.

On `Result<T, E>`, `ResolverResultExt` provides two methods.

| Method | Public message and code | Source |
| --- | --- | --- |
| `.resolver_err(message, code)` | Supplied by the caller. | Original error, retained privately. |
| `.internal()` | `Internal server error.` and `internal_error`. | Original error, retained privately. |

Both return `gqlift::Result<T>` and leave successful values unchanged. The
source type must implement `Into<Box<dyn std::error::Error + Send + Sync>>`.

For `LoadResult<T, E>` with `E: IntoResolverError`, `.optional_record()`
returns `gqlift::Result<Option<T>>`. Only `LoadError::MissingRecord` becomes
`Ok(None)`. Backend and lifecycle errors use the same conversion as `?`.

For `?` examples and additional extensions, see
[Return structured errors](../how-to/handle-errors.md).

## Built-in `extensions.code` values

### Request and preparation errors

These statuses describe GraphQL HTTP responses. For fixed REST endpoints, see
[Default error status codes](openapi.md#default-error-status-codes).

| Code | HTTP status | Cause |
| --- | --- | --- |
| `document_parse` | `400` | Invalid GraphQL syntax in the submitted document. |
| `invalid_operation` | `422` | Document validation or operation selection failure. |
| `unknown_operation` | `422` | Operation name does not match the selected document. |
| `unknown_document` | `422` | No persisted document with this ID is registered on the resolver. |
| `documents_disabled` | `422` | Unrecognized document sent to a resolver without runtime documents enabled. |
| `runtime_subscriptions_disabled` | `422` / SSE | Unregistered subscription sent to a resolver with `.runtime_subscriptions(false)`. |
| `query_limit` | `422` | Runtime document exceeded `gqlift::interpreter::Limits`. |
| `introspection_disabled` | `403` | Schema introspection was disabled with `.introspection(false)`, or `Schema::allow_introspection` returned `false`. |
| `input_required` | `422` | A required variable was omitted. |
| `input_non_null` | `422` (var) / `294` (arg) | A non-null input received `null`. |
| `input_type` | `422` (var) / `294` (arg) | An input value does not match its declared type. |
| `input_enum_value` | `422` (var) / `294` (arg) | Wire value does not match any variant of the target GraphQL enum. |
| `execution_timeout` | `504` | `RouteOptions::timeout` expired before completion. |

### Execution and loader errors

| Code | Cause |
| --- | --- |
| `execution_limit` | Operation exceeded `max_resolver_calls`, `max_list_items`, or `max_response_bytes`. |
| `required_field_null` | A non-nullable field resolved to `null` (or a non-finite float). |
| `enum_value` | Parsing a generated enum in a resolver failed. The public message names the enum; the rejected value is retained only in the source error. |
| `internal_error` | `.internal()` wrapped an application error, or an internal input-binding invariant failed. The original cause is retained for server-side reporting. |
| `missing_record` | `gqlift-loader` `Source::fetch` omitted a requested key (`LoadError::MissingRecord`). |
| `driver_cancelled` | Pending loader demand was orphaned because its operation driver ended (`LoadError::Cancelled`). |
| `loader_misuse` | Invalid loader ownership, such as sharing one loader across two concurrent drivers (`LoadError::Misuse`). The client receives `Internal server error.` and the driver detail stays in the source chain. |
| `invalid_vary_field` | A `ResponsePolicy::vary` call supplied an invalid request header name; emitted when its `InvalidVaryField` error is converted to `ResolverError`. |

Use `?` to propagate an `InputError` into `operation::Error`,
`subscription::Error`, or `contract::ExecutionError`. Each conversion retains
the input diagnostic and its causes in the `Input` variant. Use
`InputError::resolver_error()` for an argument failure during field execution.

## JSON serialization rules

`InputError::encode_into`, `ResolverError::encode_into`, and
`FieldError::encode_into` each append a single public JSON error object to a
byte buffer. Input paths appear in `extensions.inputPath`. Field paths refer
to the response and appear in `path`. REST Problem Details follows the
endpoint's configured disclosure policy. MCP uses these same GraphQL objects
inside its [tool error text](mcp.md#tool-errors).

- Encoded error entries contain `message`, nonempty `locations` (interpreted
  queries only, counted in Unicode scalar values), `path` (field errors), and
  nonempty `extensions`.
- The Rust `std::error::Error::source()` chain is **never** serialized to JSON.

Syntax and validation failures produce one error entry per diagnostic. Each
entry contains a short `message` and, when available, query `locations` with
one-based line and column numbers. Messages omit terminal formatting, schema
excerpts, and suggestions.

`ErrorDisclosure` controls runtime document validation messages independently
of introspection access:

| Mode | Validation message | Intended use |
| --- | --- | --- |
| `Redacted` (default) | Short explanations for document-only errors; `"The document is not valid for this schema."` for other validation errors. | Public clients and production services. |
| `Detailed` | The compiler's short explanation, including schema names and expected types. | Development and trusted clients. |

Both modes retain query locations and diagnostic codes. Syntax errors retain
their request-specific explanations. Document-only explanations cover undeclared,
unused, or duplicate variables; duplicate arguments; undefined, unused, or cyclic
fragments; duplicate operation or fragment names; and ambiguous anonymous
operations. Unrecognized diagnostic kinds use the generic message in redacted
mode.

Local compiler reports retain full details
for server-side reporting in either mode. See
[Configure validation error disclosure](http.md#validation-error-disclosure).

Operation-selection errors list the available named operations from the submitted
document. For example, selecting `Greeting` in a document defining `Greet` reports
``No operation named 'Greeting'. Did you mean `Greet`? Available operations: Greet.``
in either mode. A suggestion requires one closest name within the spelling
threshold. Lists show at most ten names in alphabetical order, followed by the
number omitted; suggestions consider all names in the document.

Redaction reduces diagnostic detail. Validation outcomes still reveal whether
a query is valid; use authorization to protect application data.

Variable coercion failures identify the variable and its declared GraphQL type.
For example, omitting a required `$n: String!` produces:

```json
{
  "errors": [
    {
      "message": "Variable $n of type String! was not provided.",
      "extensions": {
        "code": "input_required",
        "inputPath": ["n"]
      }
    }
  ]
}
```

Nested variable failures retain field names and list indices in
`extensions.inputPath`. Type mismatches also name the expected type at the
failing position and the received value kind. For example, sending `{"n": 3}`
for `$n: String!` produces code `input_type` and this message:

```text
Variable $n of type String! has an invalid value. Expected value of type String!, found an integer.
```

These details appear with either `ErrorDisclosure` setting. Messages describe
the received kind without including the value itself. Custom scalar failures
retain the codec's public explanation.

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

Rust callers can borrow their `ResolverContext` with an explicit error mode.
The resulting `gqlift::BorrowedResolverContext` applies to one execution.
Pass the original resources directly for the default behavior.

```rust,ignore
use gqlift::execution::ErrorBehavior;

let context = resources.with_on_error(ErrorBehavior::Null);
let response = schema::operations::read::execute(&api, &context, &mut storage).await;
```

GraphQL context-factory runners (`run_with_context`, `run_into_with_context`,
`Resolved::run_with_context`, and `Resolved::run_into_with_context`) take
`gqlift::execution::ExecutionOptions` before the output buffer or factory.
Use `ExecutionOptions::default()` for standard propagation, or
`ExecutionOptions::builder().on_error(ErrorBehavior::Null).build()`.
The same builder accepts `.budget(&budget)` for execution and encoding.
`GraphqlRequest::execute_with_context` reads that choice from the request envelope.

Build subscription options with
`subscription::Options::builder().on_error(ErrorBehavior::Null).build()`
and pass them to `stream_with_options` or `runner.with_options(options)`. Fixed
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
  `.on_null(...)`).
- **Directive name & metadata:** Only the plain `@semanticNonNull` directive
  name is recognized; `@link`-namespaced aliases (such as
  `@nullability__semanticNonNull`) are treated as ordinary custom directives.
  Like other schema directives, `@semanticNonNull` keeps its generated typed
  view in `directives()`.
