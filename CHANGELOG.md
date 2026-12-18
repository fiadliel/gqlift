# Changelog

## Unreleased

### Configuration builders (breaking)

- Replace `RouteOptions` setters such as `.with_timeout(duration)` with
  `RouteOptions::builder().timeout(duration).build()`. For a route-specific
  override, clone the existing options and set `local.timeout = Some(duration)`.
- Replace `Plan::new` with `Plan::builder(schema, kind)`. Set `selections`, `roots`
  and `introspection` explicitly and supply variables as needed before `.build()?`.
  The `operation_name` setter requires `telemetry-operations` or `operation-directives`.
  The `operation_directives` setter requires `operation-directives`.
- Replace subscription runner setters `with_limits`, `with_timeout` and
  `with_on_error` with `.with_options(options)`. Configure all three together
  with `gqlift::subscription::Options::builder()`.
- Configure runtime OpenAPI endpoints with `Endpoint::builder(path, bindings)`.
  Move projection and HTTP settings before `.build()?`, which now validates the
  whole contract. This replaces the `with_*` setters and `validate_http()`.
  Generated constructors return fully validated endpoints.
- Match `gqlift_openapi::Error::Projection { source }` to inspect the typed
  `ProjectionError` from endpoint and schema builders.
- Use `OperationSchema::builder(operation)` with `.projection(...)`,
  `.input_root(...)` and `.on_null(true)` in place of `with_projection`,
  `for_tool` and `non_null_projection`. Both builders retain `new` on the
  corresponding types for default configurations.
- Configure MCP servers with `McpServer::builder(name, version)` and the setters
  `instructions`, `cache_scope`, `cache_ttl` and `tool_visibility`. Register tools
  with repeatable `.tool(...)?` or `.tool_with_context(...)?` before `.build()`.
  Mutable registration remains available after construction.
- Move MCP tool overrides from `Tool::new()` to `Tool::builder()`. Use `.build()?`
  to validate input roots, projections and null handling together. Both
  `Tool::new()` and `McpServer::new(name, version)` still use defaults.
- Use `Interpreter::builder(metadata).limits(limits).error_disclosure(disclosure).build()?`
  in place of `Interpreter::with_limits` and `.with_error_disclosure(...)`.
  `Interpreter::new(metadata)` still uses the defaults.
- Construct `EndpointMetadata`, `telemetry::Options`, and MCP `RequestMetadata`
  with `::builder()` or `::default()`. These structs are now non-exhaustive.
  Repeat `.tag(...)`, `.response(...)`, and `.request_example(...)` to add
  entries to `EndpointMetadata`.

### Trusted Documents (breaking)

- HTTP, SSE, and WebSocket requests now accept `documentId` by default under
  `DocumentPolicy::Standard`. IDs select only operations registered on the
  resolver. Use `DocumentPolicy::TrustedOnly` to reject query text.
- Replace requests that supply only `operationName` with `documentId` or
  `query`. The optional `operationName` selects within the document.
  Remove calls to `allow_registered_names` and `with_registered_names`.
- Construct `OperationRequest { document, operation_name }` with
  `Document::Id(id)` or `Document::Text(text)`. Custom implementations of
  `Registered` must provide `document_id()`.
- [Import or export a document manifest](docs/how-to/registered-operations.md#import-or-export-a-manifest)
  at build time with `.document_manifest(...)` or `.export_document_manifest(...)`.

### Borrowed JSON inputs and WebSocket frames (breaking)

- GraphQL HTTP, WebSocket, and MCP requests preserve JSON objects whose
  first key is `$serde_json::private::RawValue`, including inside arrays.
- Replace Serde deserialization of `JsonVariables` and `http::Request` with
  [`JsonVariables::parse(text)` and `http::Request::decode(body, media)`](docs/reference/server.md#http-envelopes-and-negotiation).
  `JsonVariables::raw` returns `Option<&str>` and `ws::Operation::payload` returns `&str`.
- Use `ws::Payload::parse(bytes)` for encoded results and `ws::errors(bytes)`
  for error arrays. Call `ws::ServerMessage::encode()` to serialize a frame.

### Resolver and loader helpers

- Use `Loader::load_many` or `Loader::load_many_ref` to [load several keys](docs/reference/loader.md#concurrent-and-borrowed-reads)
  in input order.
- Import `gqlift::prelude::*` to call `.resolver_err(message, code)` on an
  `Option` or `.optional_record()` on a loader result.
- Use `Input::as_deref()` to borrow a value while preserving omission and null.

### Resolver output conversions (breaking)

- Import `gqlift::prelude::*` and replace `gqlift::project(&value)` with
  `value.to_output()`. For generic bounds, replace `gqlift::ProjectTo` with
  `gqlift::ToOutput`. The prelude also provides `ResolverContext` and the
  methods of `ResolverResultExt`.

### Server

- The [runtime plan cache](docs/reference/server.md#document-matching-and-plan-caching)
  now uses CLOCK eviction to give reused plans a second chance.

### Custom scalars

- Bind text without length restrictions to [`gqlift::scalars::String`](docs/how-to/custom-scalars.md#accept-plain-strings).

### Compiler and endpoint lists

- Pass arrays or iterators directly to `.contract_operations(...)`,
  `.endpoints(...)`, `.bindings(...)`, `.responses(...)`, and `.vary(...)`.
  Existing typed vectors still work. If Rust cannot infer a conversion,
  remove the final `.into()` or `.collect()`. For example, use
  `.contract_operations(["UpdatePerson"])`.

### GraphQL operation registration

- Select compiled operations per resolver with
  [`.registered_operations([schema::operations::greet::OPERATION])`](docs/how-to/registered-operations.md#choose-operations-for-each-route).
  Omitting the setting keeps all operations registered. Leave runtime documents
  disabled to restrict requests to the selected operations.

### Generated resolver API (breaking)

Move model bindings from `impl schema::Schema for Api` into
`impl schema::Models for Api` and drop the `Model` prefix. For example,
`type ModelPerson = Loaded<Person>;` becomes `type Person = Loaded<Person>;`.
Change `Self::ModelPerson` to `Self::Person` in resolvers. Keep `Request`,
`Loaders`, guards, and introspection hooks on `Schema`. If you had no model
bindings, Gqlift supplies the empty implementation. See
[Model bindings](docs/reference/compiler.md#model-bindings) for naming rules.

Regenerate bindings and update your Rust implementations. Import the object
module with `use schema::objects::person;` and change these paths.

| Previous path | New path |
| --- | --- |
| `schema::objects::Person` | `person::Resolvers` |
| `schema::objects::person::Name` | `person::context::Name` |
| `schema::Resolvers` | `schema::AllResolvers` |

Apply the same changes to query, mutation, and subscription roots. Argument
views (`person::args::Name`), helper macros (`person::fields!`), and named
groups (`query::groups::People`) keep their paths. GraphQL documents stay
the same.

### Operation contracts (breaking)

- Regenerate contracts. If you construct `gqlift::contract::Field` by hand,
  set `coordinate` to the concrete type and original field name, such as
  `Person.name`. Keep the response key in `name`. Use
  `Field::new("label", "Person.name", ty)` to fill in the defaults.
- Walk all selected fields with `Operation::coordinates()`. Each item pairs
  a schema coordinate with a flag for conditional selections.
- Use `Endpoint::contract()` to look up selected fields and their schema
  directives when you document a route. Call `metadata.interface_fields()`
  to find matching interface fields without changing directive inheritance.

### Resolver errors

- Derive `gqlift::ResolverError` on an application error to use `?` in
  resolvers. Set a public code and optional message on each variant or
  struct. The original error stays in the private source chain.

### REST and Axum

- Bind scalar or enum inputs with `Binding::header("X-Locale").variable("locale")`.
  Axum extracts the value and OpenAPI describes the header. Bound names
  contribute to `Vary` even when omitted. Custom adapters can use
  [`Endpoint::representation_vary`](docs/reference/openapi.md#request-header-bindings).
  Exhaustive matches on `Source` or `gqlift_openapi::Binding` need a `Header` arm.
- GraphQL and fixed REST endpoints now restrict responses to private caches
  when a request includes any `Cookie` header, even for preference cookies.
  Use `RouteOptions::builder().private_cache_when(...)` to check verified
  claims instead. Requests with `Authorization` always stay private.

- Endpoint errors now display each layer of context separately. Follow
  `std::error::Error::source` to inspect the underlying cause. HTTP response
  bodies are unchanged.
- `router_with_context` now passes request parts to the context factory. Use
  `|api, _| api.context()` if the factory needs only the API.
- REST endpoints can bind the entire JSON request object to an input variable
  with `Binding::body_root("input")` at build time or `Binding::BodyRoot` at runtime.
  Unexpected wrapper fields are reported before missing required fields.
- Build-time REST endpoints accept `.on_null(Response::empty(404))` for nullable
  root projections. Generated endpoints use the same policy as `.on_null(...)`.
- Manually declaring a `304` response now requires a GET endpoint with a
  `200` alternative. Automatic conditional GET generates a weak `ETag` and
  rejects handler-supplied tags. Its `on_null` responses omit the tag and
  cannot require one.
- Axum omits `Content-Length` on bodyless `204` and `304` responses to GET and HEAD.
- Branch mappings require a union or interface projection. A concrete object
  projection no longer qualifies as a single-member abstract type.

### OpenAPI and adapter APIs

- Adapter authors can use `gqlift_http_contract::binding::resolve` in place of
  `infer_path_bindings`. It validates explicit and inferred bindings and returns
  every variable in declaration order. `OperationSchema::builder` generates
  flat or wrapped argument schemas alongside the projected result.
- `EndpointRouter::builder().default_error_codes(...)` sets the resolver errors
  documented on routes without their own `.error_codes(...)` list.
- OpenAPI marks guaranteed response headers as required while preserving
  custom descriptions and schemas.
- OpenAPI schemas now include object and fragment descriptions. Variables
  without descriptions inherit text from a single directly bound field argument.
  Handwritten `Documentation` literals can set the new `fragments` field to `&[]`.

### MCP

- [Limit MCP tools by caller](docs/how-to/expose-mcp-tools.md#limit-tools-by-caller)
  with `McpServerBuilder::tool_visibility`. Hidden tools behave like unknown
  names, and discovery and listing automatically use private caching.

- Set `.cache_scope(gqlift_mcp::CacheScope::Private)` for caller-specific
  discovery and tool listings. The default remains public for one hour.
- `tools/call` now rejects explicit `"arguments": null` with `-32602`. Omit
  `arguments` or send `{}` when calling a tool without arguments.

- MCP tools with one input-object variable can use `.input_root("input")`
  to accept flat arguments.
- MCP input errors name tool arguments and list allowed enum values. Use
  `.on_null("Author not found.")` on a nullable projection to return a
  `not_found` tool error when the result is null.

### Loaders

- `Loader::without_context(source)` adapts a source with `Context = ()` to a
  request-driven loader set.
- String loaders accept `&Cow<str>` directly in `load_ref`, `reload_ref`, and
  `invalidate`, including IDs from generated argument lists.

### Code generation

- Use `.async_guard_directive("permission")` to check annotated fields
  with request loaders before their resolvers run. You can combine this
  with the existing synchronous field guard. If an interface field has an
  async guard directive, the compiler requires it on each implementation.

- Enable `.introspection_visibility(true)` to choose which objects each
  caller can discover through `__schema` and `__type`. Gqlift also hides
  unreachable types and types that lose all their fields or members. The new
  `Schema::visible_in_introspection` hook leaves field access unchanged.

- `gqlift_build::Compiler` now splits generated Rust files by default. Keep the
  `.parts` directory alongside the entry file. Use `.split_files(false)` for the
  previous two-file layout.
- `gqlift_build::Compiler` accepts `.enum_mapping(...)` for exhaustive conversions
  between generated and domain enums, including direct `fields!` projections.
- `fields!` widens `i8`, `u8`, `i16`, and `u16` members to GraphQL `Int`.
- Build diagnostics show syntax error details once at the source location.
