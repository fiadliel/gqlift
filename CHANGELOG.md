# Changelog

## Unreleased

- Adapter authors can use `gqlift_http_contract::binding::resolve` in place of
  `infer_path_bindings`. It validates explicit and inferred bindings and returns
  every variable in declaration order. `OperationSchema::for_tool` generates
  flat or wrapped argument schemas alongside the projected result.

- MCP tools with one input-object variable can use `.input_root("input")?`
  to accept flat arguments. REST `body_root` reports unexpected wrapper fields
  before missing required fields.
- `Loader::without_context(source)` adapts a source with `Context = ()` to a
  request-driven loader set.
- `fields!` widens `i8`, `u8`, `i16`, and `u16` members to GraphQL `Int`.
- Build diagnostics show syntax error details once at the source location.

- `gqlift_build::Compiler` accepts `.enum_mapping(...)` for exhaustive conversions
  between generated and domain enums, including direct `fields!` projections.

- `EndpointRouter::builder().default_error_codes(...)` sets the resolver errors
  documented on routes without their own `.error_codes(...)` list.

- REST endpoints can bind the entire JSON request object to an input variable
  with `Binding::body_root("input")` at build time or `Binding::BodyRoot` at runtime.

- `router_with_context` now passes request parts to the context factory. Use
  `|api, _| api.context()` if the factory needs only the API.
- String loaders accept `&Cow<str>` directly in `load_ref`, `reload_ref`, and
  `invalidate`, including IDs from generated argument lists.

- Build-time REST endpoints accept `.on_null(Response::empty(404))` for nullable
  root projections. Generated endpoints use the same policy as `.with_on_null(...)`.

- MCP input errors name tool arguments and list allowed enum values. Use
  `Tool::on_null("Author not found.")` on a nullable projection to return a
  `not_found` tool error when the result is null.

- `gqlift_build::Compiler` now splits generated Rust files by default. Keep the
  `.parts` directory alongside the entry file. Use `.split_files(false)` for the
  previous two-file layout.
- OpenAPI schemas now include object and fragment descriptions. Variables
  without descriptions inherit text from a single directly bound field argument.
  Handwritten `Documentation` literals can set the new `fragments` field to `&[]`.
