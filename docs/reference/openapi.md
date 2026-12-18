# Fixed-operation contracts and OpenAPI

Look up fixed-operation contracts, HTTP bindings, response projection, and
OpenAPI generation for `gqlift-openapi` and `gqlift-axum/openapi`.

For a first endpoint, [build a REST API with OpenAPI](../tutorials/rest-quickstart.md).
To mount existing operations, see [Expose compiled operations as REST endpoints](../how-to/expose-rest-endpoints.md).
For the full map of schema policy, endpoint outcomes, and HTTP wrapping, see
[Response customization](responses.md).

Jump to: [Projection](#root-field-projection) · [Methods and inputs](#http-methods-and-parameter-bindings) · [Schemas](#openapi-31-schema-mapping) · [Streams](#subscription-streaming-openapi-32) · [HTTP defaults and errors](#axum-http-defaults).

## Contract generation

Enable contracts in `build.rs` using `Compiler::builder()`:

- `.operation_contracts(true)` — emit `CONTRACT`, `Op`, `ResponseFields`, and
  `decode_endpoint` for every registered operation.
- `.contract_operations(["People"])` — emit contracts for selected
  named operations only.
- `.endpoints([...])` — validate HTTP methods, path placeholders, bindings,
  and projections at build time, and emit typed constructors in each operation's
  `endpoints` module (automatically enables contracts for referenced operations).

The compiler and endpoint builders accept arrays, vectors, or iterators for
these lists. For example, `.bindings(["first", "after"].map(Binding::query))`
binds both variables to query parameters. Use `.vary(["Accept-Language"])`
when that header selects the representation.

Operation descriptions authored in `operations.graphql` are preserved verbatim
in `CONTRACT.description` and exported as OpenAPI operation descriptions.
Descriptions are excluded from registered-document matching.

Path, query and header parameters use the operation variable's description. An
undocumented variable inherits the SDL argument description when it supplies
one field argument directly. Reusing the variable across arguments or nesting
it inside an input object or list prevents this fallback.

`Endpoint::contract()` returns the full operation contract, including root
fields outside the projection. Each field has a response key (`name`) and a
schema coordinate (`coordinate`). For `label: name` on a `Person` object,
these are `label` and `Person.name`. Abstract selections use the concrete
object type in each variant.

Call [`contract.coordinates()`](schema-metadata.md#compiled-operation-coordinates)
to visit the selected fields. You can [look up directives](schema-metadata.md#directive-metadata-in-rust)
on each field and its matching interface fields.

GraphQL introspection settings don't restrict access to the OpenAPI
document. See [Document endpoint security from schema directives](../how-to/document-endpoint-security.md)
to describe the permissions a route requires.

## Runtime builders

Use `gqlift_openapi::Endpoint::new(path, bindings)?` for the default JSON
200 response. To customize a route, set its options before calling `.build()?`.
The builder checks the complete contract once, regardless of setter order.

```rust,ignore
let endpoint = Endpoint::<get_book::Op>::builder("/books/{id}", &[])
    .method(Method::Get)
    .project("book")
    .on_null(Response::empty(404))
    .vary(["Accept-Language"])
    .build()?;
```

The first explicit response replaces the implicit JSON 200. Repeat
`.response(...)` or `.responses(...)` to append alternatives. An explicitly
empty response set is invalid. The `.branch(...)` and `.branches(...)` setters
accumulate concrete type mappings. Calls to `.vary(...)` merge header names
case-insensitively. Other settings can be supplied once.

Use `OperationSchema::new(operation)?` for standalone input and output schemas.
With `OperationSchema::builder(operation)`, pass a validated field projection
to `.projection(&projection)` or flatten a single input object with
`.input_root(root)`. Set `.on_null(true)` when the caller handles null
separately. This requires a nullable projection. Finish with `.build()?`.

## Root-field projection

`Projection::field(&op::CONTRACT, "key")` validates an unconditional root
response key once and encodes that value directly without a `{"data": ...}`
wrapper. Both runtime builders preserve the underlying `ProjectionError` in
`gqlift_openapi::Error::Projection { source }`.

| Case | Behavior |
| --- | --- |
| Alias | Use the response alias, not the SDL field name. |
| Unknown or conditional root | `EndpointBuilder::build` returns `ProjectionError::InvalidField` inside `Error::Projection`. |
| Projection from another operation | `OperationSchemaBuilder::build` returns `ProjectionError::WrongOperation` inside `Error::Projection`. |
| Unconditional root with conditional children | Supported; skipped children are omitted. |
| Nullable root | Successful `null` encodes as `null`. |
| Errors anywhere in the operation | Fails with `ProjectionError::Execution` without writing bytes. |
| Other mutation roots | Execute normally, including side effects. |

Use `response.encode_success_into(&mut buf)` to write the full successful data
object without projection.

For a nullable projection, `.on_null(Response::empty(404).description("Person not found"))`
on the build-time endpoint declares an empty HTTP `404` response for a missing
value. OpenAPI lists that response separately and excludes null from the
success schema. Resolver errors still follow the endpoint's error policy.

## HTTP methods and parameter bindings

Method policy for finite responses (`gqlift-http-contract`):

- `GET` and `HEAD`: queries only.
- `POST`: queries or mutations.
- `PUT`, `PATCH`, and `DELETE`: mutations only.

`decode_endpoint` enforces strict HTTP input rules compared to GraphQL `decode`:

- **Arrays only at list boundaries:** GraphQL singleton-to-list coercion is
  disabled for client-supplied variables (`input_type` on mismatch). Authored
  GraphQL defaults still apply when omitted.
- **No unknown variables:** Undeclared variable keys fail with
  `input_unknown_variable`. Input schemas emit `additionalProperties: false`.
- **String IDs:** Send `ID` inputs as JSON strings. Numeric IDs produce an
  `input_type` error. Input schemas use `type: string` to match this requirement
  and the string output format. Defaults defined in schemas or operations
  retain GraphQL coercion rules.
- **Bindings:** Variables bind from path parameters (`{id}`), query parameters
  (plain values, repeated query arrays, or JSON query values), request headers, or JSON request
  body properties. One input object variable can also receive the whole body.

### Fixed-operation input providers

Generated endpoint decoders take `gqlift::contract::EndpointInput`. Application
providers that implement `gqlift::input::VariableValues` satisfy this contract
automatically. They provide `validate`, `visit_names` and `get`. The decoder
checks for undeclared names before reading any values.

For a hand-written `OperationType::decode`, call
`variables.validate_for(Self::CONTRACT.variables)?` before reading inputs with
`variables.get_at(index, name)`. The index follows declaration order and the
name determines which value is read. A REST request bound by `Endpoint::bind`
reuses the name check for the same declaration sequence and returns
`schema_mismatch` for a different sequence.

### Path binding inference

For each `{name}` placeholder, the endpoint binds the same-named GraphQL
variable from the path if it has no explicit binding and no explicit path,
query or body binding uses that external name. A header bound to another
variable never claims a placeholder, regardless of casing. For example,
`Binding::header("id").variable("other")` leaves `{id}` available for `$id`.
This rule applies to build-time declarations
and `gqlift_openapi::Endpoint::new`. For example, `/books/{id}` binds `$id`
without a `.bindings(...)` call. The inferred variable must be a non-null scalar
or enum, just like an explicit path binding.

Explicit bindings take precedence. To bind `{id}` to `$bookId`, use
`Binding::path("id").variable("bookId")`. Any other unbound variable remains a
same-named JSON body property. Query parameters always need explicit bindings.

After inference, every placeholder must have a path binding and every path
binding must have a placeholder. A mismatch reports the unbound placeholder
names and the unused path binding names.

### Build-time binding constructors

`gqlift_build::endpoints::Binding` provides constructors that use the same name
for the HTTP input and GraphQL variable. Use `.variable(...)` to change the
GraphQL variable name:

```rust
use gqlift_build::endpoints::Binding;

let path = Binding::path("id");
let query = vec![Binding::query("first"), Binding::query("genre")];
let cursor = Binding::query("cursor").variable("after");
let filter = Binding::query_json("filter");
let locale = Binding::header("X-Locale").variable("locale");
let body = Binding::body("metadata").variable("input");
```

`Binding::builder()` remains available to set `variable`, `name`, and `source`
explicitly. These constructors set the external HTTP name first; for example,
`cursor` in the preceding snippet reads `?cursor=...` into `$after`.

### Request header bindings

`Binding::header("X-Locale").variable("locale")` reads one text value into
`$locale`. Headers support scalars with a text representation and enums.
Omission preserves GraphQL defaults. Names are case-insensitive. Axum ignores
unrelated headers and returns 422 for repeated bound fields, invalid scalar
values or missing required inputs. If a proxy combines repeated fields
into `a, b`, a String binding receives that single value including the comma.
The endpoint cannot detect the original duplicates. Lists and objects are
unsupported.

Values must pass `http::HeaderValue::to_str()`, which accepts printable ASCII
and horizontal tabs. Even if the OpenAPI string schema allows Unicode, a raw
non-ASCII header value such as UTF-8 `café` returns 422. Header values are not URL-decoded. Use a
query parameter or JSON body for arbitrary Unicode.

OpenAPI uses `in: header`, `style: simple` and `explode: false`. Bound names
automatically contribute to `Vary`. Don't also declare them in `request_headers`.
Transport headers such as `Content-Length`, plus `Accept`, `Content-Type`,
`Authorization` and `Cookie`, are reserved. Conditional GET owns `If-None-Match`.

**Custom credentials.** `Vary` selects a representation and still permits
shared storage. A custom header such as `X-Api-Key` does not automatically make
a response private. Authenticate credentials in middleware. To restrict shared
caching for that header while retaining the default cookie check, configure
[Axum cache policy](http.md#cache-control-finalization) on the routes.

```rust
use gqlift_axum::RouteOptions;

let options = RouteOptions::builder()
    .private_cache_when(|parts| {
        parts.headers.contains_key("cookie") || parts.headers.contains_key("x-api-key")
    })
    .build();
```

The predicate replaces the default cookie check. `Authorization` always
restricts shared caching independently of the predicate.

Axum supplies headers automatically. For manual execution, pass an HTTP
`HeaderMap` with `.headers(&headers)` on the execution builder or call
`endpoint.bind_with_headers(path, query, Some(&headers), body)`.
`endpoint.bind(path, query, body)` treats headers as absent.

`Endpoint::run`, `run_into` and `run_with_context` include all bound header
names in the result's `vary`, even when the request omitted them. This keeps
a default response separate from a response selected by a supplied value.
`Endpoint::respond` also merges configured `vary` names and any `Vary`
headers supplied by the application. For a custom response writer, call
`endpoint.representation_vary(&output.vary)` and merge the returned fields
with your existing response headers using `gqlift_server::http::merge_vary`.
For a stream, the helper includes `Accept` for content negotiation.

### Whole request body

For an operation with `$id: ID!` and `$input: UpdateBookInput!`, use
`.path("/books/{id}").bindings([Binding::body_root("input")])`.
The URL supplies `$id`. Send `{"title":"Arrival"}` as the body. The endpoint
passes that object directly to `$input` and documents the input object as
the request schema. Runtime registrations use
`gqlift_openapi::Binding::BodyRoot { variable: "input" }`.

Only an input object can receive the whole body. Bind all other variables
to path, header or query parameters, including variables with defaults. The compiler
rejects additional body bindings and GET endpoints with a body.

An omitted body uses the variable default, if present. A non-null variable
without a default requires a body. A supplied body must be an object, so
`{}` runs normal field validation and JSON `null` is rejected. Error paths
start at `body` and use the submitted field names, such as `["body", "title"]`.

## OpenAPI 3.1 schema mapping

- **Scalars:** `Int` → `format: int32`; `Float` → `format: double`; custom
  scalars reachable in contract inputs or outputs must implement
  `gqlift::contract::ScalarContract` (returning JSON Schema directly with
  ECMAScript-compatible `pattern` values).
- **Nullability:** Nullable primitives and arrays use type arrays
  (`type: ["string", "null"]`); `$ref` and constrained schemas use `anyOf`.
  Fields annotated with `@semanticNonNull(levels: ...)` are treated as non-null
  at those levels across OpenAPI response schemas, root projections,
  `.branch(...)` validation, and `.on_null(...)` validation (since
  endpoints never emit partial error responses).
- **Abstract outputs:** Discriminated `oneOf` when every concrete branch
  selects the same unconditional `__typename` key; otherwise `anyOf`.
  HTTP branch mappings require a union or interface projection, including
  interfaces with a single implementation. For a concrete object, use
  `.responses(...)` to declare the HTTP outcomes.
- **Input vs. response objects:** Input objects disallow unknown properties;
  response objects allow additional properties for forward compatibility.
- **Deprecations:** Emit `deprecated: true` and optional `x-deprecation-reason`.
- **Shared components:** Register application-owned schemas with
  `document.component("Name", schema)?` and reusable responses with
  `document.response_component("Name", response)?`. To check local schema and
  response component references, call `document.into_json()?`.

Endpoint body components use `<EndpointId>.RequestBody` and
`<EndpointId>.ResponseBody`; branch-specific outputs append the HTTP status,
such as `CreatePerson.ResponseBody.201`. These names distinguish body schemas
from SDK operation types: for example, `@hey-api/openapi-ts` generates
`EchoData` for operation inputs and `EchoResponse` for the result. The body
components become `EchoRequestBody` and `EchoResponseBody`, avoiding collisions
and numeric suffixes. Shared input, scalar, and enum components retain their own
names.

### Object response components and named fragments

Ordinary object selections remain inline in each endpoint's response schema.
The generator doesn't create a shared response component from a GraphQL object
type name or deduplicate identical selections across operations. For example,
selecting the same `Book` fields in `GetBook`, `ListBooks`, and `AddBook` repeats
the object schema in their response bodies, including the list's `items` schema.

Inline objects inherit their concrete GraphQL type's description. A description
on the selected field takes precedence at that field.

An eligible named fragment creates a shared component named after the fragment.
The component uses the fragment's own description when present and otherwise
inherits the concrete type's description.
This applies to ordinary object fields as well as concrete branches of interface
and union fields. For example, define `fragment BookFields on Book { id title }`
and use `book { ...BookFields }`, `books { ...BookFields }`, and
`addBook { ...BookFields }` in the three operations. With root projections and
non-null objects, the generated references are:

| Response location | Reference |
| --- | --- |
| `GetBook.ResponseBody` | `#/components/schemas/BookFields` |
| `ListBooks.ResponseBody.items` | `#/components/schemas/BookFields` |
| `AddBook.ResponseBody` | `#/components/schemas/BookFields` |

The endpoint body components still exist; each refers to the shared object
component. Nullable objects wrap the reference in `anyOf` with `null`.

To make a fragment eligible:

- Use a concrete object type as its type condition, such as `on Book`.
- Cover the entire concrete selection with one fragment spread. Put all fields,
  including `__typename`, inside the fragment. Additional fields or spreads for
  the same concrete type prevent reuse, even if they repeat fields already in
  the fragment.
- Omit directives on the spread and fragment definition.
- Select the field once. Merging multiple occurrences of the same response field
  prevents reuse.

Inherited conditions can also prevent reuse when they change which fragment
fields are required. Ineligible selections remain inline so the schema describes
the fields returned by that operation.

## Subscription streaming (OpenAPI 3.2)

Declare a fixed subscription response with
`Response::stream(StreamFormat::ServerSentEvents)` in a build-time endpoint or
`EndpointBuilder::responses` at startup. GET binds variables from the path and query;
POST also supports JSON body properties. Root projection applies to each event.
Documents containing a streaming endpoint use OpenAPI 3.2.0; other documents
retain 3.1.0. SSE responses use `itemSchema` for the event envelope, with
string-valued `data` described by `contentMediaType` and `contentSchema`.

With `gqlift-axum` features `openapi,sse`, register an ordinary handler through
`EndpointRouter::route`. Extract `Extension<Arc<Endpoint<operation::Op>>>` and
`EndpointRequest`, then call
`request.execute_stream(endpoint, Arc::clone(&api), resources).await`.
The asynchronous resource factory returns owned `(Request, Loaders)` for setup
and each event. `EndpointRouter::route_with` remains for finite responses.

Source setup completes before HTTP `200` is sent. Input and setup failures
use the endpoint's HTTP error policy. After setup:

| Event | Payload and effect |
| --- | --- |
| `next` | One successful JSON value, without a GraphQL envelope. |
| `problem` | Terminal Problem Details for a field, budget, context, or source failure. Partial data is discarded. |
| `complete` | `data: null`; sent on exhaustion, shutdown, or application lifetime limits. |

In-stream errors always use Problem Details, even if HTTP errors use status-only
formatting. The problem schema shares policy definitions and code enums with
HTTP errors, narrowed to post-setup statuses: `403`, `500`, and mapped codes or
batch rules.

`EndpointRouter` registers that schema automatically. Direct document callers
use `Document::route_stream` with `EndpointErrorPolicy::stream_problem_schema`
or `stream_problem_schema_for`.

Browser clients must close `EventSource` on `problem` or `complete` to prevent
automatic reconnection. `problem` is distinct from its built-in connection
`error` event.

The response owns execution, applies backpressure, and cancels the source on
disconnect. Event resources and execution budgets are fresh for each event.
`RouteOptions::timeout` bounds setup; use `.with_shutdown(signal)` for shutdown or
a maximum lifetime and `.keep_alive(...)` for comment heartbeats. HEAD validates
path/query/header inputs and returns headers without opening the source. There are no replay IDs or `Last-Event-ID`
semantics; reconnection establishes a new subscription.

`StreamFormat` is extensible, with SSE as the only implemented format. JSON Lines,
JSON text sequences, and independent JSON parts in `multipart/mixed` can represent
complete subscription results in future. A single JSON document, raw binary
stream, positional multipart contract, or incremental patch stream requires
different semantics and is outside this API. Streaming declarations reject
queries/mutations, conditional GET, branch/null HTTP outcomes, multiple response
statuses, and required application response headers. Status and headers are fixed
for the connection; every subscription event is a separate completed result.

## Conditional `GET` and `Vary`

If you declare `304 Not Modified` manually, declare a `200 OK` alternative on
the same GET endpoint. Your handler must select the status explicitly.
With `.conditional_get(true)`, declare only the JSON `200` response. The
endpoint adds `304` and evaluates `If-None-Match` automatically.

Fixed `GET`/`HEAD` endpoints support conditional responses when configured on
the endpoint:

- Generates a weak `ETag` and uses weak comparison for `If-None-Match`, returning
  HTTP `304 Not Modified` on a match. An `on_null` response omits the tag.
  With conditional GET enabled, handlers cannot supply their own `ETag`.
- Merges configured `Vary` header names, schema contributions from
  `cx.response.vary(...)`, and every application-supplied `Vary` field
  case-insensitively (`*` dominates), including on HEAD, `304`, and empty outcomes.
  Configured dependencies document `Vary` per response status, including `304`;
  execution-specific dependencies can also add the header at runtime.
- Validates and normalizes application-supplied `Vary` even when the endpoint has
  no configured or execution-contributed dependencies. Invalid values reject
  response construction.
- Uses the same [cache policy](http.md#cache-control-finalization) as GraphQL,
  including `RouteOptions::private_cache_when`.

OpenAPI marks `Cache-Control`, `ETag`, and `Vary` as required on each response
where the transport guarantees them. Custom header declarations keep their
descriptions and schemas even when the transport overrides `required: false`.

## Axum HTTP defaults

Enable `gqlift-axum` with `features = ["openapi"]`.

### Entry points

| Entry point | When to use |
| --- | --- |
| Build declaration + `EndpointRouter::route_with` + `EndpointHandler` | Primary path: compile-time validated methods/paths/bindings with synchronous context setup. |
| `EndpointRouter::route` with custom Axum handler | Async extractors, post-execution transaction commits, derived response headers, or caller-owned `ExecutionBudget` stats. |
| `endpoint_route` | Fixed routes without an OpenAPI document registry, keeping policy-formatted `405` and explicit `PUT`/`PATCH`/`DELETE` opt-in. |
| `Endpoint::run` / `run_into` | Non-Axum adapters or direct tests. |

Pass `context.with_budget(&budget)` to `Endpoint::run`, `Endpoint::run_into`,
`EndpointRequest::run`, or `EndpointRequest::execute` to track execution and
projected response bytes. An explicit budget overrides `RouteOptions::limits`.
The route timeout still applies. For `Endpoint::run_with_context`, set the
budget through the builder's `.options(ExecutionOptions::builder().budget(&budget).build())`.

Registering routes and OpenAPI together with `EndpointRouter`:

<!-- snippet: openapi-registration -->
```rust,no_run
use axum::{Router, handler::Handler};
use gqlift::contract::OperationType;
use gqlift_axum::{EndpointRegistrationError, EndpointRouter, RouteOptions};
use gqlift_openapi::{Document, Endpoint, Method};

pub fn register<O, H, T>(
    endpoint: Endpoint<O>,
    list_people: H,
    options: RouteOptions,
) -> Result<Router, EndpointRegistrationError>
where
    O: OperationType + 'static,
    H: Handler<T, ()>,
    T: 'static,
{
    let mut routes = EndpointRouter::builder()
        .document(Document::new("People API", "1"))
        .options(options)
        .build()?;
    routes
        .route(endpoint, list_people)
        .method(Method::Get)
        .id("ListPeople")
        .call()?;
    routes.into_router()
}
```

- `into_router()` encodes `/openapi.json` once (override with `.openapi_path`).
- All registrations on the same path share one `405` fallback with a combined
  `Allow` header (`GET` automatically includes `HEAD`).
- A more local `Extension<RouteOptions>` replaces the entire configuration.
  Derive local options from the router’s options to retain its endpoint error policy.

```rust,no_run
# use std::time::Duration;
# use gqlift_axum::RouteOptions;
# let options = RouteOptions::default();
let mut faster = options.clone();
faster.timeout = Some(Duration::from_secs(2));
// Attach `Extension(faster)` to the route with the shorter timeout.
```

### Created resources and Location headers

Declare a Location template on a JSON response to return a created resource
through `EndpointHandler`:

```rust
use gqlift_build::endpoints::Response;

let created = Response::json(201).location("/people/{id}");
```

Use `created` in the endpoint's `.responses([created])` declaration and
project the created object. Register the generated endpoint with
`routes.route_with(endpoint, &handler).call()?`. The same `Response` API is
available from `gqlift_openapi` for startup declarations.

The template reads response aliases from the projected object, not request
variables. Each placeholder must occupy a whole path segment and select an
unconditional, non-null `ID`, `String`, `Int`, `Boolean`, or enum field. For
example, with `personId: id` in the operation, use `/people/{personId}`. Lists,
objects, `Float`, custom scalars, and conditional or nullable fields are rejected
at build time or registration. The projected object must be non-null; a runtime endpoint can
also use a nullable object with an `on_null` response.

Templates must be origin-relative ASCII paths starting with one `/`, without
query strings or fragments. Field values are percent-encoded as path segments:
an ID of `a/b` produces `/people/a%2Fb`. Dot-only values are encoded as well.
If an empty first field makes the path start with `//`, response construction
fails. For example, an empty `name` is valid in `/people/{name}` but would
turn `/{name}/people` into `//people`.
The runtime reads completed response columns directly, without parsing the
encoded JSON or running resolvers again.

The declaration adds a required `Location` header with a string `uri-reference`
schema to that status in OpenAPI. It also works on a JSON branch response;
other branches and `on_null` responses don't inherit the header. Streaming and
empty responses can't use a template. A custom handler can't override a
Location header owned by a template.

See the [People endpoint declarations](../../examples/people/build.rs) for a
complete creation endpoint.

### Default error status codes

| Failure | Default status |
| --- | --- |
| Malformed JSON or URL encoding, or request body read failure | `400` |
| Parsed inputs that violate the contract: unknown fields or parameters, repeated single-value parameters, or schema validation failures | `422` |
| `ExecutionError::Request` | `403` |
| Unsupported method or incompatible operation kind | `405` with an `Allow` header |
| Body exceeds `DefaultBodyLimit` | `413` |
| Nonempty body without `application/json` | `415` |
| Unmapped field/budget, encoding, or projection failure | `500` |
| Configured `RouteOptions::timeout` expired | `504` |

The router handles unsupported methods. OpenAPI operation responses omit
`405` because each operation describes a supported method. At runtime, `405`
responses follow the configured error policy and include an `Allow` header.

`EndpointRouter` selects default OpenAPI error responses for each route:

- `400`, `422`, and `500` are always included. Even an operation with no inputs
  rejects unexpected parameters with `422`.
- `403` is included when the generated operation has request policies, such as
  field authorization, introspection checks, or operation-context construction.
- `413` and `415` are included when the endpoint has JSON body bindings.
- `504` is included when `RouteOptions::timeout` is `Some`. The default timeout
  is 30 seconds; `.timeout(None)` disables it.

For example, a GET endpoint with inputs and no request policies or timeout
documents `400`, `422`, and `500`. These defaults describe the endpoint's
declared inputs; the extractor can still reject an unexpected request body at
runtime.

Mapped resolver errors and explicit response metadata can add other statuses.
By default each route documents every configured resolver problem. To list
resolver errors only where they apply, set `.default_error_codes(&[])` on
`EndpointRouter::builder()` and add `.error_codes(&["missing_record"])` to
the routes that can return that code. Alternatively, supply a shared list of
registered codes as the router default.

A route's list replaces the router list. An explicit `.error_codes(&[])`
clears inherited resolver codes. Applicable transport defaults and independent
middleware responses remain. The router checks default codes at build time
and route codes at registration. These lists affect OpenAPI responses and
streaming problem schemas only. Runtime error mapping uses the full policy.

### Error definitions and matching

Fixed endpoints present input failures using HTTP field names and JSON types.
For example, a missing `genre` body field reports `Body field "genre" is
required.` An invalid enum lists its allowed values; an invalid integer reports
the required 32-bit range.

Input paths begin with `"path"`, `"query"`, or `"body"`, followed by the external
binding name and any nested fields or array indices. For example,
`["body", "metadata", "editions", 0, "genre"]` identifies an invalid field in
the first edition. Unknown parameters and type errors use the same path format.
Malformed JSON uses `["body"]` and includes the parser's line and column.
With the default error policy, these explanations appear in both `detail` and
`errors[0].detail`.

Resolver execution errors use paths in the operation's GraphQL response tree,
including response aliases and list indices, such as `["books", 0, "title"]`.
Those paths remain response paths when an endpoint projects a root field;
they don't identify request inputs. Application and request-setup errors can
omit `path`.

The shared `InputError` retains its original code, variable path, and cause.
OpenAPI derives its public presentation from endpoint bindings;
`Endpoint::input_diagnostic(&error)` provides that presentation to custom HTTP
adapters. GraphQL and MCP can format the original error for their own clients.

The following input codes are part of the REST contract. Use `errors[].code`
for client control flow; `detail` provides a human-readable explanation.

| Code | Status | Meaning |
| --- | --- | --- |
| `body_object` | `422` | The JSON request body isn't an object. |
| `input_required` | `422` | A required field or parameter is missing. |
| `input_non_null` | `422` | A non-null field contains `null`. |
| `input_type` | `422` | A value has the wrong type or a parameter can't be parsed. |
| `input_enum_value` | `422` | A value isn't one of the allowed enum members. |
| `input_int_range` | `422` | An integer is outside the signed 32-bit range. |
| `input_unknown_parameter` | `422` | A path/query parameter or top-level body field isn't declared. |
| `input_duplicate_parameter` | `422` | A parameter that accepts one value is repeated. |
| `input_unknown_field` | `422` | A nested input object contains an undeclared field. |
| `input_one_of` | `422` | An exactly-one input doesn't contain exactly one non-null field. |
| `scalar_type` | `422` | A scalar codec received an incompatible value type. |
| `invalid_json` | `400` | The body or a JSON query parameter contains malformed JSON. |

JSON bodies and `query_json` values are parsed into `serde_json::Value` before
validation. Repeated object keys keep the last value at every nesting level;
these endpoints do not detect or reject duplicate JSON keys. The shared
`input_duplicate_field` code is therefore not part of the standard REST catalog.
Repeated query parameters remain distinct; a repeated single-value parameter
returns `422` with `input_duplicate_parameter`.

The generic OpenAPI `400` and `422` schemas list their respective codes in an
enum alternative and allow additional string codes. Custom scalar validation
failures use `422`. Configured resolver codes are also documented; use a mapped
`422` problem for domain validation, such as an out-of-policy page size or an
empty person name.

Response components are shared by status and retain the policy's full
definitions. Their code enums aren't exact per-route lists. The `errors` array
is optional; URL decoding failures can return a `400` problem without it.
The extractor also parses nonempty bodies on routes with no body bindings,
so an unexpected malformed JSON body can still produce `invalid_json`.

Applications can access the standard list as `gqlift_openapi::INPUT_ERROR_CODES`
and select the same REST status with `gqlift_openapi::input_error_status(code)`.
This classification leaves the shared input error unchanged.

Map resolver codes and multi-error batches to RFC 9457 Problem Details
(`application/problem+json`) with `EndpointErrorPolicy` and `EndpointProblem`:

- Register definitions with `.resolver_error(code, problem)` and batch rules
  with `.match_errors(problem, predicate)`.
- Batch rules run in registration order before per-code mappings. Without a
  matching rule, all field errors must map to the same definition; unmapped or
  conflicting errors fall back to generic `500`.
- `EndpointRouter` calls `policy.responses(&mut document)` with the applicable
  default statuses and error code scope, then `.call()`, to generate OpenAPI
  components from the runtime error policy. It registers `EndpointError{status}`
  in `components/schemas` and `components/responses`. Each operation references
  the response components with `$ref`.
- To document middleware or gateway responses across all routes, use
  `EndpointRouter::builder().default_responses(...)`. For example, you can add
  `401`, `429`, or `default` responses. The builder rejects invalid keys, `2xx`
  status codes, and responses that conflict with the error policy. Defaults
  that match a policy response follow each route's `error_codes` scope. If a
  route defines the same status code through `on_null`, conditional GET, or
  streaming content negotiation, the router uses that route's response instead
  of the default.
- Configure public error detail disclosure per definition with
  `.errors(EndpointErrorDetails::...)`:
  - `ClientErrors` (default): include public `errors` array on `4xx`, omit on `5xx`.
  - `None`: emit only top-level problem fields.
  - `Public`: include public `errors` array on both `4xx` and `5xx`.
- Use `.format(EndpointErrorFormat::StatusOnly)` for empty error bodies.
- Private `source()` chains are never serialized; default `5xx` conversions
  emit a `tracing::error!` event.
