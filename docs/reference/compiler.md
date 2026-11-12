# Build compiler and generated API

Reference for `gqlift-build::Compiler`, workspace Cargo feature flags,
generated Rust modules, resolver contracts, and development build profiles.

## `Compiler::builder()` options

Run `gqlift_build::Compiler` from a Cargo `build.rs` script.

| Method | Type | Default | Behavior |
| --- | --- | --- | --- |
| `.schema(path)` | `PathBuf` | Required | Path to the GraphQL SDL file. Tracked with `cargo:rerun-if-changed`. |
| `.operations(path)` | `Option<PathBuf>` | `None` | Path to named operations compiled into `schema::operations::*`. |
| `.output(path)` | `PathBuf` | `"schema.rs"` | Output filename (relative paths resolve inside `OUT_DIR`). |
| `.split_files(bool)` | `bool` | `false` | Emit one file per concrete object and operation under `<output>.parts`. |
| `.schema_module(path)` | `Option<String>` | `None` | Import shared schema contracts from another module/crate (for example `"::api_core::schema"`) and emit only this crate's operations and/or `runtime_dispatch`, guarded by a compile-time schema fingerprint check. |
| `.runtime_dispatch(bool)` | `bool` | `false` | Emit `schema::dynamic` metadata and typed dispatch for `gqlift/interpreter`. |
| `.operation_directives(bool)` | `bool` | `false` | Emit typed operation directives, resolver operation views, and context factory APIs. Enable the `operation-directives` Cargo feature on the runtime or transport crate. Use the same compiler setting in the shared schema crate and its operation shards. |
| `.introspection(bool)` | `bool` | `true` | Emit `__schema` and `__type` metadata and resolvers. `__typename` is always enabled. |
| `.authorize_field(bool)` | `bool` | `false` | Require `Schema::authorize_field` and invoke it on every reached field. |
| `.operation_contracts(bool)` | `bool` | `false` | Emit `CONTRACT` and `ResponseFields` for all registered operations. |
| `.contract_operations(vec)` | `Vec<String>` | Empty | Emit contracts for specific named operations. |
| `.endpoints(vec)` | `Vec<endpoints::Endpoint>` | Empty | Validate and emit typed `gqlift-openapi` endpoint constructors. |
| `.scalar(name, codec)` | `(String, String)` | None | Bind a custom SDL scalar to a Rust `gqlift::scalar::Scalar` path (repeatable). |
| `.lookahead(coord)` | `String` | None | Expose `cx.lookahead` on a concrete `Object.field` returning an object/interface/union (repeatable). |
| `.instrument_resolver(coord)` | `String` | None | Allowlist a concrete `Object.field` for optional `telemetry-resolvers` spans (repeatable). |

## Compile bindings from `build.rs`

Call `compile_or_exit()` to generate bindings and report build failures:

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .build()
        .compile_or_exit();
}
```

On success, `compile_or_exit()` returns normally. On failure, it prints a
readable report to standard error and exits with status 1. Schema and operation
validation reports include source paths and locations. Other failures include
their error-chain causes.

Call `compile()` to receive `Result<(), gqlift_build::Error>` and handle errors
in your application. If a `main` function returns that result directly, Rust
prints the error's `Debug` representation. Applications that depend on SNAFU
can use `#[snafu::report]` on `main` to print the error chain instead.

Include generated bindings in your crate with `gqlift::include_schema!()` (or
`gqlift::include_schema!("custom.rs")` when `.output(...)` is customized):

<!-- snippet: include-schema -->
```rust
pub mod schema {
    gqlift::include_schema!();
}
```

## Cargo feature flags

| Crate | Feature | Purpose |
| --- | --- | --- |
| `gqlift` | `interpreter` | Runtime GraphQL parsing, validation, and `dynamic::Plan` preparation. |
| `gqlift` and transport crates | `operation-directives` | Enable operation directives and context factory APIs at runtime. Also set `.operation_directives(true)` when generating a schema. |
| `gqlift` | `jiff`, `uuid`, `regexp` | Built-in custom scalar codecs (`serde_json` is always available). |
| `gqlift` | `telemetry-operations`, `telemetry-phases`, `telemetry-resolvers` | Compile-time instrumentation coverage switches. |
| `gqlift` | `opentelemetry`, `fastrace` | Tracing backend adapters. |
| `gqlift-server` | `interpreter` | Forwards `gqlift/interpreter` for runtime document resolution and plan caching. |
| `gqlift-axum` | `interpreter` | Forwards `gqlift-server/interpreter`. |
| `gqlift-axum` | `sse` | GraphQL-over-SSE POST streaming (`GraphqlSseRequest`, `GraphqlSseResponse`). |
| `gqlift-axum` | `openapi` | Fixed-endpoint Axum routing (`EndpointRouter`, `EndpointHandler`, `EndpointRequest`, `EndpointErrorPolicy`). |

Runtime plans retain operation names and expose `operation_name()` when
`operation-directives` or `telemetry-operations` is enabled. The
`telemetry-operations` feature controls operation spans.

## Generated modules and types

| Generated API | Purpose |
| --- | --- |
| `schema::Schema` | Associates `Request`, `Loaders`, `Model<Object>` types, optional `authorize_field`, and `allow_introspection`. |
| `schema::objects::<Object>` | One resolver trait per concrete GraphQL object type. |
| `schema::objects::<object>::<Field>` | Copyable field context with `parent`, `args`, `request`, `loaders`, `response`, `directives()`, optional `operation` when operation directives are enabled, and optional `lookahead`. |
| `schema::objects::<object>::args` | Borrowed argument views for fields with arguments. |
| `schema::Resolvers` | Marker trait automatically implemented when all reachable object traits are implemented. |
| `schema::enums` | `Copy` Rust enums with `ALL`, `as_str`, `Display`, `FromStr`, and `TryFrom<&str>`. |
| `schema::inputs` / `schema::inputs::values` | Native input structs (Bon builders) and validated input structs borrowed by resolvers. |
| `schema::directives` | Typed schema directive views (`metadata()?`, `DEFINITIONS`, `Directive`). |
| `schema::OperationContext` | Selected operation name, kind, and coerced typed operation directives. Generated only with `.operation_directives(true)`. |
| `schema::operations::<op>` | Per-operation `Variables`, `Inputs`, `Storage`, `Data`, `bind`, `decode`, `execute`, `run`, `run_into`, and budgeted variants. |
| `schema::Definition` | Schema descriptor passed to `gqlift_server::Resolver<schema::Definition>`. |
| `schema::registered::Operation` | Compiled operation identifier with `by_name`, `document()`, and dispatch. |
| `schema::dynamic` | Schema-wide `SCHEMA`, `Storage`, `Inputs`, `decode`, `execute`, `run`, `run_into`, and subscription dispatch (when `runtime_dispatch(true)`). |

Items marked `#[doc(hidden)]` in generated output are internal compiler wiring (used across crate boundaries by `.schema_module(...)`) and are not part of the stable public API.

## Resolver contracts

- **Method names:** GraphQL `camelCase` field names become `resolve_snake_case`
  methods (for example, `uppercaseName` → `resolve_uppercase_name`).
- **Direct member macro:** Non-root object modules provide `fields!` for
  argument-free resolvers. See the [macro reference](#fields-macro).
- **Introspection hook:** `Schema::allow_introspection(&self, request: &Self::Request) -> bool`
  defaults to `true`. Returning `false` rejects any operation containing
  `__schema` or `__type` before resolvers run (`introspection_disabled`, HTTP 403).

### Input presence

`gqlift::input::Input<T>` distinguishes omitted inputs from explicit nulls.
Use `input.into_option()` when both cases should mean no value:

| Input | Result |
| --- | --- |
| `Input::Value(value)` | `Some(value)` |
| `Input::Missing` | `None` |
| `Input::Null` | `None` |

The conversion moves the provided value. To borrow it, use
`input.as_ref().into_option()`, which returns `Option<&T>`.

Keep `Input<T>` for patch fields where omission means leaving a value unchanged
and null means clearing it. If omission is allowed but null must be rejected,
use `input.reject_null(|| error)` to produce `Result<Option<T>, E>`.

### Output values

These are the successful values inside a resolver's `Result`. A handwritten
resolver returns a future producing that result; a `fields!` expression supplies
only the value.

| Schema output | Rust value type |
| --- | --- |
| `String!`, `ID!` | `Cow<'a, str>`. |
| `Int!`, `Float!`, `Boolean!` | `i32`, `f64`, `bool`, respectively. |
| Enum | The generated `schema::enums` type. |
| Custom scalar | The configured scalar codec's `Value<'a>`. |
| `Team!` | `Self::ModelTeam`, as bound in `schema::Schema`. |
| `Team` | `Option<Self::ModelTeam>`. |
| `[Team!]!` | `Vec<Self::ModelTeam>`. |
| Union or interface | The generated union or interface enum. |

Nullable levels wrap values in `Option`, and list levels wrap elements in `Vec`.
Levels annotated with `@semanticNonNull` omit `Option` while still catching
errors without bubbling in GraphQL. The annotation retains its generated typed
directive view in `directives()` alongside other schema directives.

### `fields!` macro

Invoke `schema::objects::person::fields!(...)` inside
`impl schema::objects::Person for Api`. Entries use snake-case GraphQL field
names. The macro is available within the crate that includes the schema.
Import the generated module as `schema`, or specify its path with
`fields!(in crate::bindings; id, display_name = name)`.

| Entry | Behavior |
| --- | --- |
| `name` | Resolve a scalar or enum from the parent member with the same name. |
| `display_name = name` | Resolve scalar or enum field `displayName` from the parent member `name`. |
| `team = \|parent\| parent.team.clone()` | Resolve any argument-free field from an expression with a reference to the parent model bound to `parent`. |

Entries can be mixed, and a trailing comma is allowed. A field with arguments
requires a handwritten resolver, even if every argument has a default. Root
object modules do not provide `fields!`.

Direct and renamed member entries borrow text through deref coercion, borrow
custom scalars through their codecs, and copy numbers, Booleans, and enums.
They preserve options and nested lists, allocating an output vector for each
list.

Object, union, and interface fields, including nullable values and lists,
require an expression. Bare or renamed entries for these fields produce a
compile error.

Expressions receive a reference to the parent model and must produce the exact
[output value type](#output-values). The macro evaluates the expression
synchronously, then adds `Ok(...)` and a ready future. Do not supply either
wrapper. The output may be a value, reference, or handle as specified by the
model binding.

Expressions apply no automatic borrowing, cloning, conversion, or list mapping.
For text, use `Cow::Borrowed(...)` or an owned string converted with `.into()`;
a bare `&str` does not satisfy `Cow<'a, str>`. Construct `Option`, `Vec`, and
union/interface enum values explicitly where required. Use handwritten resolvers
for arguments, asynchronous work, fallible conversions, or resolver context
access.

The former `=> clone` and `=> copy` modes are unsupported. Replace
`child => clone` with `child = |parent| parent.child.clone()`, and
`badge => copy` with `badge = |parent| parent.badge`. These expressions require
the selected member to implement `Clone` and `Copy`, respectively.

For working examples, see [Expose model fields](../how-to/expose-model-fields.md).

### `FieldInfo` (field guards)

When `.authorize_field(true)` is enabled, `Schema::authorize_field` receives
`&'static schema::FieldInfo`:

| Member | Meaning |
| --- | --- |
| `owner` | Concrete GraphQL object name (for example, `"Person"`). |
| `name` | Schema field name independent of aliases. |
| `coordinate` | Full coordinate (`"Person.email"`). |
| `directives()` | Cached typed annotations applied directly to the field. |
| `owner_directives()` | Cached typed annotations applied directly to the concrete owner. |

### `ResponsePolicy` and `CachePolicy`

For the full map of execution, endpoint, and HTTP controls, see
[Response customization](responses.md).

Guards receive `&gqlift::ResponsePolicy` and resolvers access `cx.response`:

```rust
let response = gqlift::ResponsePolicy::new();
response.constrain_cache(gqlift::CachePolicy::public(std::time::Duration::from_secs(60)));
response.constrain_cache(gqlift::CachePolicy::private(std::time::Duration::from_secs(10)));
assert_eq!(
    response.cache(),
    gqlift::CachePolicy::private(std::time::Duration::from_secs(10)),
);
```

Constraints only become more restrictive within an execution: shortest TTL
wins, `PrivateOnly` restricts scope without granting a TTL, `NoStore` dominates
all other contributions, and `Unspecified` finalizes to `no-store`. Mutations,
subscriptions, and responses with errors always produce `NoStore`.

Guards and resolvers can also add request headers that influence the response:

```rust
fn dependencies(response: &gqlift::ResponsePolicy) -> gqlift::Result<()> {
    response.vary("Accept-Language")?;
    response.vary("X-Tenant")?;
    Ok(())
}
```

Names union case-insensitively; `*` dominates. Each call accepts one valid HTTP
header name or `*`, rather than a comma-separated list. Declare the dependency
even when the request lacks that header. Contributions are synchronized and
reset for each execution, including after cancellation. Completed responses and
encoded execution results retain an owned `Vary` value, including on field errors.
HTTP adapters merge it with endpoint, application, and transport dependencies.
Streaming connection headers are fixed before event execution; configure their
dependencies on the transport instead of contributing from event resolvers.

### Resolver lookahead

Fields configured with `.lookahead("Object.field")` gain `cx.lookahead`:

- `cx.lookahead.has_field("name")` — matches direct child schema field names.
- `cx.lookahead.has_path(&["friends", "name"])` — matches nested paths.
- `cx.lookahead.children()` — iterates selected children with `name()`,
  `response_key()`, `owner()`, and nested `lookahead()`.

Directive conditions (`@include`/`@skip`) are evaluated with request variables,
and merged fragments are included.

## Registered and dynamic entry points

Custom operation directives and context factories are described in
[Read operation directives](../how-to/operation-directives.md).

| Entry point | Behavior |
| --- | --- |
| `run(&api, &context, &vars)` | Bind variables, execute with temporary storage, return owned `EncodedResponse` (`body`, `status`, `cache_policy`). |
| `run_into(&api, &context, &vars, &mut buf)` | Same as `run`, appending JSON into a caller-owned `Vec<u8>`. |
| `decode(&vars)` / `bind(Variables)` | Validate variables and produce request-owned `Inputs`. |
| `execute(&api, &context, &inputs, &mut storage)` | Execute with reusable `Storage`; keep inputs, context, and storage alive until `Response::encode_into` finishes. |
| `run_budgeted`, `run_into_budgeted`, `execute_budgeted` | Same entry points taking an `&ExecutionBudget` after `&context`. |

`schema::dynamic` exposes matching functions taking `&dynamic::Plan` before
variables.

## Development builds

Add these profiles to your workspace-root `Cargo.toml` for faster incremental
builds (Cargo ignores profiles inside dependencies):

```toml
[profile.dev]
debug = "line-tables-only"
split-debuginfo = "unpacked"

[profile.full-debug]
inherits = "dev"
debug = "full"
```

Normal dev builds retain file and line numbers for backtraces. Use
`cargo build --profile full-debug` when you need local variables in a debugger.

### Generated source layout

For large schemas, enable `.split_files(true)`. Single-file output remains the
default. Choose the file layout separately from the crate structure:

| Setting | Output | Compilation behavior |
| --- | --- | --- |
| `.split_files(false)` (default) | One generated Rust file. | Any generated change updates the whole file. |
| `.split_files(true)` | An entry file and separate files for objects and operations. | Unchanged files keep their contents and timestamps, helping rustc reuse its incremental cache. |

Both settings produce the same module tree and public API. All generated files
belong to the crate that includes them. To reuse compiled schema code across
application edits, use [separate library crates](#shared-schema-and-dispatch-libraries).

### CI configuration

Use the same file layout in development and CI unless your measurements show
a benefit from switching. Compare incremental development builds and clean
release builds; they have different compilation costs. Keep the crate
structure the same in both environments.

To compare file layouts, add an environment override to your application's
`build.rs`. This example uses split files unless you set
`APP_GQL_SINGLE_FILE=1` in your shell or CI configuration:

```rust,no_run
fn main() {
    println!("cargo:rerun-if-env-changed=APP_GQL_SINGLE_FILE");
    let single_file = std::env::var("APP_GQL_SINGLE_FILE").is_ok_and(|value| value == "1");

    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .split_files(!single_file)
        .build()
        .compile_or_exit();
}
```

`APP_GQL_SINGLE_FILE` is specific to this example. The `rerun-if-env-changed`
instruction makes Cargo rerun the script when its value changes. Switching
layouts changes the generated files and triggers a rebuild.

If you use `std::env::var_os("CI").is_some()` to choose the layout instead,
emit `cargo:rerun-if-env-changed=CI`. CI detection alone doesn't tell you which
layout is faster. For details, see Cargo's
[build-script change detection](https://doc.rust-lang.org/cargo/reference/build-scripts.html#rerun-if-env-changed).

### Shared schema and dispatch libraries

For large schemas with frequent resolver edits, put generated code in library
crates. Keep models and resolver implementations in your application crate.
Cargo can then reuse the compiled libraries when only application code changes.

To separate schema contracts, dispatch, and application code:

1. In a library crate named `api_core`, generate schema bindings without
   `.operations(...)` or `.runtime_dispatch(true)`.
2. In a library crate named `api_dispatch`, add a dependency on `api_core`.
   In its `build.rs`, import the schema contracts and generate dynamic dispatch:

   ```rust,no_run
   fn main() {
       gqlift_build::Compiler::builder()
           .schema("schema.graphql")
           .schema_module("::api_core::schema")
           .runtime_dispatch(true)
           .split_files(true)
           .build()
           .compile_or_exit();
   }
   ```

3. In each library's `src/lib.rs`, expose the generated bindings:

   ```rust
   pub mod schema {
       gqlift::include_schema!();
   }
   ```

4. In your application crate, add a dependency on `api_dispatch`. Use its
   `schema` module for your model and resolver implementations.

This arrangement supports dynamic queries, registered operations, and operation
contracts. To add registered operations, set `.operations("operations.graphql")`
in the dispatch library's build script. You can also put operation sets and
their contracts in separate libraries that import the same schema contracts.

Use the same SDL and schema-level compiler settings in both generating
libraries. Gqlift emits a compile-time fingerprint check to verify that they
match. Schema contract changes can require recompiling dependent crates.

The compilation boundary is a Cargo crate. Pointing `.schema_module(...)` at
another module in the same crate shares contracts but does not give Cargo a
separate library to cache.

[Rust-analyzer analyzes dependency source](https://rust-analyzer.github.io/book/contributing/architecture.html),
so it still needs memory for the schema when you use separate crates.
