# Build compiler and generated API

Look up compiler options, Cargo features, generated types, and resolver
contracts. For a first build script, follow the
[first-query tutorial](../tutorials/getting-started.md).

Jump to: [Compiler options](#compilerbuilder-options) · [Cargo features](#cargo-feature-flags) · [Generated API](#generated-modules-and-types) · [Resolver contracts](#resolver-contracts).

## `Compiler::builder()` options

Run `gqlift_build::Compiler` from a Cargo `build.rs` script.

| Method | Type | Default | Behavior |
| --- | --- | --- | --- |
| `.schema(path)` or `.schemas(paths)` | Path or iterable of paths | Required | One or more SDL files forming the schema. |
| `.schema_group(name, path)` | Rust trait name and SDL path | Repeatable | Append a schema file and [group its root resolvers](#group-root-resolvers-by-domain). |
| `.operations(path)` or `.operation_files(paths)` | Path or iterable of paths | None | Named operations and shared fragments compiled into `schema::operations::*`. |
| `.operation_snapshot(path)` | `PathBuf` | None | [Check registered operation shapes](#check-registered-operation-shapes) against a version-controlled snapshot. |
| `.output(path)` | `PathBuf` | `"schema.rs"` | Output filename (relative paths resolve inside `OUT_DIR`). |
| `.split_files(bool)` | `bool` | `true` | Emit separate object context and operation files under `<output>.parts`. With split files, each object file contains its resolver trait. With compact output, traits live in `<output>.parts/objects.rs`. |
| `.fields_path(path)` | Crate-relative Rust module path | `schema` in scope | Bind the short form of [`fields!`](#fields-macro) to the local module containing the generated output. |
| `.schema_module(path)` | `Option<String>` | `None` | Import shared schema contracts from another module/crate (for example `"::api_core::schema"`) and emit local `fields!` helpers plus any requested operations or runtime dispatch. A compile-time fingerprint check verifies the shared schema. |
| `.runtime_dispatch(bool)` | `bool` | Inferred from `gqlift/interpreter` in Cargo; otherwise `false` | Override generation of execution support for [runtime queries](server.md#enable-runtime-queries). |
| `.operation_directives(bool)` | `bool` | `false` | Emit typed custom directives on operations, variable definitions, and field selections, plus context factory APIs. Enable the `operation-directives` Cargo feature on the runtime or transport crate. Use the same compiler setting in the shared schema crate and its operation shards. |
| `.introspection(bool)` | `bool` | `true` | Emit [`__schema` and `__type` metadata and resolvers](schema-metadata.md#introspection-settings). This setting leaves `__typename` available. |
| `.introspection_visibility(bool)` | `bool` | `false` | Require `Schema::visible_in_introspection` to [filter objects by request](schema-metadata.md#object-visibility). Requires introspection. |
| `.authorize_operation(bool)` | `bool` | `false` | Require [`Schema::authorize_operation`](#operation-guard) before field execution. Requires the `operation-directives` Cargo feature. |
| `.authorize_field(bool)` | `bool` | `false` | Require `Schema::authorize_field` and invoke it on every reached field. |
| `.async_guard_directive(name)` | `impl Into<String>` | None | Require [`Schema::authorize_field_async`](#async-field-guards) for fields with this directive. Repeat for more names. |
| `.operation_contracts(bool)` | `bool` | `false` | Emit `CONTRACT` and `ResponseFields` for all registered operations. |
| `.contract_operations(names)` | Iterable of `impl Into<String>` | Empty | Emit contracts for specific named operations. |
| `.endpoints(routes)` | Iterable of `endpoints::Endpoint` | Empty | Validate and emit typed `gqlift-openapi` endpoint constructors. |
| `.enum_mapping(name, mapping)` | Rust path or `EnumMapping` | None | Generate [exhaustive domain enum conversions](#domain-enum-mappings) for a GraphQL enum (repeatable). |
| `.scalar(name, codec)` | `(String, String)` | None | Bind a custom SDL scalar to a Rust `gqlift::scalar::Scalar` path (repeatable). |
| `.lookahead(coord)` | `String` | None | Expose `cx.lookahead` on a concrete `Object.field` returning an object/interface/union (repeatable). |
| `.instrument_resolver(coord)` | `String` | None | Allowlist a concrete `Object.field` for optional `telemetry-resolvers` spans (repeatable). |

## Check registered operation shapes

Add `.operation_snapshot("operations.snapshot")` to the compiler builder in
`build.rs`. The path is relative to the package directory when Cargo runs the
build script. Use a distinct snapshot for each compiler invocation.

Create the baseline with `GQLIFT_UPDATE_SNAPSHOTS=1 cargo build`. Review the
file and commit it alongside the operations. Ordinary builds fail if the
snapshot is missing or differs. For example, changing a selected field from
one person to a list can leave the operation valid while changing its result.

```diff
- query Portfolio data.projects.lead: Person!
+ query Portfolio data.projects.lead: [Person!]!
```

For intentional changes, rerun the update command and review the diff.
Keep the variable unset in CI. The
[portfolio example](../../examples/portfolio/operations.snapshot) includes
a snapshot covering multiple operation files.

Each operation records its kind, variables, reachable input types, defaults,
enum values and selected response paths. Paths use response aliases.
`<Person>` identifies a concrete branch of an abstract type. A conditional
field can be absent even when its value is non-null. Changes to field order,
fragment names, descriptions and unselected fields leave the snapshot alone.

Snapshots run at build time without enabling `.operation_contracts(true)`.
They flag shape changes for review without judging compatibility. Keep
behavioral tests for argument values, resolver logic, authorization and
custom scalar encoding.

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

### Split inputs by domain

Use an ordered list of paths for either input or both. Choose one setter per
input. For example, a project can keep root fields and operations alongside
the code that implements each domain.

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schemas(["schema.graphql", "people/schema.graphql", "projects/schema.graphql"])
        .operation_files([
            "people/operations.graphql",
            "projects/operations.graphql",
            "shared/fragments.graphql",
        ])
        .build()
        .compile_or_exit();
}
```

Define `type Query` once. Other files can add root fields with
`extend type Query` and reference types defined in any schema file. Supply
at least one schema file. When using `.schema_module(...)`, keep the same
schema files in the same order across crates so their fingerprints agree.

All operation files form one executable document. A query may use a fragment
declared in a later file. Operation names and fragment names must each be
unique across files. An empty list, empty files, and comment-only files are
valid for operation registration.

Cargo tracks every listed file, including empty ones. Diagnostics refer to
the original paths and line numbers. Input layout is independent of
[`.split_files(true)`](../how-to/speed-up-builds.md#choose-a-generated-source-layout),
which controls generated Rust files.

## Cargo feature flags

The `interpreter` feature supplies parsing and planning for
[runtime queries](server.md#enable-runtime-queries) and tells Cargo build scripts
to generate dispatch. Server resolvers separately opt in with
`.runtime_documents(true)` and, for subscriptions, `.runtime_subscriptions(true)`;
both default to `false`.
Enable it on `gqlift` or the outermost transport crate you use: `gqlift-axum`
and `gqlift-server` forward it to `gqlift`. Their parser support also follows
the feature when another dependency enables it on `gqlift`.

| Crate | Feature | Purpose |
| --- | --- | --- |
| `gqlift` | `interpreter` | Runtime GraphQL parsing, validation, and `dynamic::Plan` preparation. |
| `gqlift` and transport crates | `operation-directives` | Support operation contexts, context factories, and the operation guard. Only `.operation_directives(true)` enables custom executable directives. |
| `gqlift` | `jiff`, `uuid`, `regexp` | Built-in custom scalar codecs (`serde_json` is always available). |
| `gqlift` | `telemetry-operations`, `telemetry-phases`, `telemetry-resolvers` | Compile-time instrumentation coverage switches. |
| `gqlift` | `opentelemetry`, `fastrace` | Tracing backend adapters. |
| `gqlift-server` | `interpreter` | Forwards `gqlift/interpreter` for runtime document resolution and plan caching. |
| `gqlift-axum` | `interpreter` | Forwards `gqlift-server/interpreter`. |
| `gqlift-axum` | `sse` | GraphQL-over-SSE POST streaming (`GraphqlSseRequest`, `GraphqlSseResponse`). |
| `gqlift-axum` | `ws` | [Multiplexed GraphQL over WebSockets](../how-to/serve-websockets.md) using `graphql-transport-ws` (`GraphqlWebSocket`, `WebSocketOptions`). |
| `gqlift-axum` | `openapi` | Fixed-endpoint Axum routing (`EndpointRouter`, `EndpointHandler`, `EndpointRequest`, `EndpointErrorPolicy`). |
| `gqlift-axum` | `mcp` | [Stateless MCP tools over HTTP](../how-to/expose-mcp-tools.md) (`McpRequest`, `McpResponse`, `McpOriginPolicy`, `McpHostPolicy`). |

Runtime plans retain operation names and expose `operation_name()` when
`operation-directives` or `telemetry-operations` is enabled. The
`telemetry-operations` feature controls operation spans.

## Bounded string codecs

These built-in codecs need no Cargo feature. Resolver values use `Cow<'a, str>`
and preserve borrowed input.

| Codec | Accepted length, inclusive |
| --- | --- |
| `gqlift::scalars::String` | Any length, including zero. |
| `gqlift::scalars::BoundedString<MIN, MAX>` | `MIN` through `MAX`. |
| `gqlift::scalars::MinLengthString<MIN>` | At least `MIN`. |
| `gqlift::scalars::MaxLengthString<MAX>` | At most `MAX`. |

Lengths count Unicode scalar values. Bounds apply to each string, including
strings inside lists; they don't limit list size. `MIN > MAX` causes a
compile-time failure when parsing, serialization, or OpenAPI generation uses
the codec.

OpenAPI exports `minLength` and `maxLength` for JSON, path, and query values.
It omits a zero minimum and a `usize::MAX` maximum. Path parameters still
require at least one character.

For registration, see [Register custom scalars](../how-to/custom-scalars.md).

## Generated modules and types

| Generated API | Purpose |
| --- | --- |
| `schema::Schema` | Application binding trait for `Request`, `Loaders`, field guards, and introspection hooks. |
| `schema::Models` | Maps each concrete object outside the operation roots to its Rust model. Gqlift implements this trait automatically when there are no mappings. |
| `schema::TypeInfo` | Object metadata for `visible_in_introspection`, generated with `.introspection_visibility(true)`. |
| `schema::objects::<object>::Resolvers` | Resolver trait for the object’s ungrouped fields. |
| `schema::objects::<object>::context::<Field>` | Copyable field context with `parent`, `args`, `request`, `loaders`, `response`, `directives()`, `operation` and `selections()` when the compiler generates `OperationContext`, and optional `lookahead`. |
| `schema::objects::<object>::args` | Borrowed argument views for fields with arguments. |
| `schema::AllResolvers` | Marker trait automatically implemented when all reachable object traits are implemented. |
| `schema::unions` and `schema::interfaces` | [Generated enums](type-mappings.md#unions-and-interfaces) that hold the concrete model for each result. |
| `schema::enums` | `Copy` Rust enums with `ALL`, `as_str`, `Display`, `FromStr`, and `TryFrom<&str>`. |
| `schema::inputs` / `schema::inputs::values` | Native input structs (Bon builders) and validated input structs borrowed by resolvers. |
| `schema::directives` | [Typed schema directive views](schema-metadata.md#directive-metadata-in-rust) (`metadata()?`, `DEFINITIONS`, `Directive`). |
| `schema::OperationContext` | Selected operation name, kind, and typed `directives()`. Use `variables()` or `variable(name)` to read variable definitions. Generated with `.operation_directives(true)` or `.authorize_operation(true)`. |
| `schema::directives::VariableDefinition` | `name()` omits the leading `$`. `directives()` returns annotations on the variable definition. |
| `schema::directives::FieldSelection` | One active occurrence from `cx.selections()`. `directives()` returns custom field applications in authored order. See [Read variable and field annotations](../how-to/operation-directives.md#read-variable-and-field-annotations). |
| `schema::operations::<op>` | Per-operation `Storage`, `Data`, and [input APIs when needed](#when-registered-operations-have-inputs). Queries and mutations expose `execute`, `run`, and `run_into`. Subscriptions have [separate entry points](#subscription-entry-points). |
| `schema::Definition` | Server adapter implemented by the compiler; pass it to `gqlift_server::Resolver<schema::Definition>` to connect operation selection and execution. |
| `schema::operations::<op>::OPERATION` | Typed registry identifier for [per-resolver selection](../how-to/registered-operations.md#choose-operations-for-each-route), including subscriptions. |
| `schema::registered::Operation` | Compiled operation identifier with `by_name`, `document()`, `run`, `run_into`, and context options. |
| `schema::dynamic` | Generated `METADATA`, `Storage`, `Inputs`, `decode`, `execute`, `run`, `run_into`, and subscription dispatch (when runtime dispatch is enabled). |

For runtime queries, pass `&schema::dynamic::METADATA` (a
`gqlift::dynamic::Metadata` value) to `gqlift::interpreter::Interpreter::new`.
`Interpreter` parses and validates query text and prepares execution plans.
The metadata is generated data; the interpreter does the preparation work.

Items marked `#[doc(hidden)]` in generated output are internal compiler
wiring (used across crate boundaries by `.schema_module(...)`) and are not part
of the stable public API.

For native variable builders and response inspection, follow
[Supply typed variables](../tutorials/compiled-operations.md#5-supply-typed-variables).

### Group root resolvers by domain

To implement each domain in its own Rust module, supply its SDL file once
with `.schema_group`. Grouped files follow the base files in call order.

```rust,no_run
gqlift_build::Compiler::builder()
    .schema("schema.graphql")
    .schema_group("People", "people/schema.graphql")
    .schema_group("Projects", "projects/schema.graphql")
    .build()
    .compile_or_exit();
```

With `type Query` in the base file and
`extend type Query { projectCount: Int! }` in `projects/schema.graphql`,
the projects module can implement its own trait on the application's API type.

```rust
# mod schema { gqlift::include_schema!("projects.rs"); }
# struct Projects;
# impl Projects { async fn count(&self) -> gqlift::Result<i32> { Ok(3) } }
# struct Api { projects: Projects }
# impl schema::Schema for Api { type Request = (); type Loaders = (); }
# mod projects {
use crate::{Api, schema::objects::query};

impl query::groups::Projects for Api {
    async fn resolve_project_count(&self, _: query::context::ProjectCount<'_, Self>) -> gqlift::Result<i32> {
        self.projects.count().await
    }
}
# }
# fn main() {}
```

Each root gets a separate trait for each group that contributes fields.
For example, mutations from the same file use `mutation::groups::Projects`.
Repeat a name across files to combine their fields. Use an uppercase ASCII
letter followed by ASCII letters or digits. `Self` is reserved.

Base fields stay on the usual root trait, such as `objects::query::Resolvers`. When
every field is grouped, that root needs no central implementation. Non-root
objects keep their existing traits. Registered operations require only the
traits they use. Dynamic execution requires all resolvers. Use the same
group assignments in the shared schema and its operation shards.

## Resolver contracts

Import the object module once with `use schema::objects::person;`. Implement
`person::Resolvers` on your API. The method for `Person.name` takes
`person::context::Name`, and its argument view is `person::args::Name` if
the field has arguments. The `person::fields!` macro still implements
argument-free fields from model members.

Gqlift implements `schema::AllResolvers` automatically when your API implements
all required object and group traits. A compiled operation only requires the
traits for the fields it uses.

For the types on each side of a resolver, see [GraphQL types in Rust](type-mappings.md).

- **Method names:** GraphQL `camelCase` field names become `resolve_snake_case`
  methods (for example, `uppercaseName` → `resolve_uppercase_name`).
- **Lifetimes:** For owned results, use `&self` and a context such as
  `person::context::Team<'_, Self>`. When the result borrows from `cx`, give the context
  and result the same named lifetime. Generated examples keep this lifetime for
  text, IDs, custom scalars, and subscription sources.
- **Direct member macro:** Non-root object modules provide `fields!` for
  argument-free resolvers. See the [macro reference](#fields-macro).
- **Introspection hook:** `Schema::allow_introspection(&self, request: &Self::Request) -> bool`
  defaults to `true`. Returning `false` rejects any operation containing
  `__schema` or `__type` before resolvers run (`introspection_disabled`, HTTP 403).

### Model bindings

`schema::Schema` requires `schema::Models` as a supertrait. Implement both
on the API type. Keep request data, loaders, guards, and introspection hooks
on `Schema`. In `Models`, provide one associated type for each reachable
concrete object other than the query, mutation, and subscription roots.
For a union or interface, bind its concrete members. If there are no model
bindings, Gqlift implements `Models` automatically. Omit the empty impl.

In `type Person = Person;`, the left side names the generated associated
type for the GraphQL object. The right side names your Rust type. It can
also be a handle such as `Loaded<Person>`. The chosen type must implement
`Send + Sync`. A resolver for a field returning `Person!` can use
`Self::Person` as its result value type. A resolver on `Person` receives
`cx.parent` as a reference to that same type.

Gqlift converts model names to UpperCamelCase and escapes names that Rust
reserves or that begin with digits after conversion. For example, `_1Object`
stays `_1Object` and `Self` becomes `Self_`. If two object names map to the
same associated type, generation fails.

If an object is named `Request` or `Loaders`, qualify its model as
`<Self as schema::Models>::Request` or `<Self as schema::Models>::Loaders`.
Use `<Self as schema::Schema>::Request` and `<Self as schema::Schema>::Loaders`
for request resources.

See [Return domain models](../tutorials/domain-models.md#3-bind-the-models-and-resolve-fields)
for a complete implementation.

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

For `T: Deref`, `input.as_deref()` returns `Input<&T::Target>` and preserves
`Missing` and `Null`. For example, use it to borrow `Input<Cow<'_, str>>` as
`Input<&str>` without copying the text.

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
| `Team!` | `Self::Team`, as bound in `schema::Models`. |
| `Team` | `Option<Self::Team>`. |
| `[Team!]!` | `Vec<Self::Team>`. |
| Union or interface | The generated union or interface enum. |

Nullable levels wrap values in `Option`, and list levels wrap elements in `Vec`.
Levels annotated with `@semanticNonNull` omit `Option` while still catching
errors without bubbling in GraphQL. The annotation retains its generated typed
directive view in `directives()` alongside other schema directives.

### Domain enum mappings

If a model already has a Rust enum for a GraphQL field, register the pair in
`build.rs`. For example, given `enum Status { ACTIVE IN_PROGRESS ARCHIVED }`
and a Rust `Status` with variants `Active`, `InProgress`, and `Retired`, only
`ARCHIVED` needs an override. A second enum, `Role`, uses matching names.

```rust,no_run
use gqlift_build::{Compiler, EnumMapping};

Compiler::builder()
    .schema("schema.graphql")
    .enum_mapping("Role", "crate::domain::Role")
    .enum_mapping(
        "Status",
        EnumMapping::new("crate::domain::Status")
            .variant("ARCHIVED", "Retired"),
    )
    .build()
    .compile_or_exit();
```

Defaults use the generated Rust variant names. Overrides take the exact
GraphQL spelling and a Rust variant identifier. Paths resolve in the generated
`enums` module. Use `crate::domain::Status` for a local enum or
`::domain::Status` for a dependency. With `.schema_module(...)`, register
mappings once in the crate that generates the shared schema.

Arguments and resolver results still use `schema::enums::Status`. Convert an
argument with `let status: crate::domain::Status = cx.args.status.into();`.
For output, `person::fields!(status, history);` accepts domain members directly,
including optional fields and lists. A handwritten resolver can use
`Ok((&cx.parent.status).into())`. The conversion borrows the model value and
requires neither `Copy` nor `Clone`. The GraphQL response still uses `ARCHIVED`.

For a list of mapped enums, add `use gqlift::prelude::*;` and return
`Ok(cx.parent.history.to_output())`. The result type selects the mapping.
See [Convert resolver results](type-mappings.md#convert-resolver-results)
for supported conversions and [Expose model fields](../how-to/expose-model-fields.md#expose-members-and-expressions)
for a resolver that limits the number of entries.

Both enums must have a one-to-one mapping of unit variants. The build script
checks the GraphQL names, duplicate targets, and Rust path syntax. Rust checks
both exhaustive matches, so a missing or extra variant fails compilation.
For payload variants, external `#[non_exhaustive]` enums, or a partial mapping,
write an explicit conversion in the resolver.

### `fields!` macro

Invoke `schema::objects::person::fields!(...)` inside
`impl schema::objects::person::Resolvers for Api`. Entries use snake-case GraphQL field
names. The macro is available within the crate that includes the schema.
By default, the short form looks up `schema` in the caller's scope.

For resolvers spread across modules, set `.fields_path("crate::schema")`
on the compiler once. A module can then import just
`use crate::schema::objects::person;` and write
`person::fields!(id, display_name = name)`. For nested bindings, use the
full path such as `crate::app::schema`. When using `.schema_module(...)`,
point `.fields_path(...)` at the local module that includes the shard.

A single call can override the configured path with
`fields!(in crate::bindings; id, display_name = name)`. If you include the
same generated output in several modules, leave `.fields_path(...)` unset
and use the local `schema` name or an explicit path at each call site.

| Entry | Behavior |
| --- | --- |
| `name` | Resolve a scalar or enum from the parent member with the same name. |
| `display_name = name` | Resolve scalar or enum field `displayName` from the parent member `name`. |
| `team = \|parent\| parent.team.clone()` | Resolve any argument-free field from an expression with a reference to the parent model bound to `parent`. |

Entries can be mixed, and a trailing comma is allowed. A field with arguments
requires a handwritten resolver, even if every argument has a default. Root
object modules do not provide `fields!`.

For a mapping such as `display_name = name`, an unknown GraphQL field
highlights `display_name`. A type mismatch highlights the Rust member
`name` and identifies the GraphQL field and its expected type.

The macros are crate-local. When contracts live in a separate schema crate,
generate a local copy with `.schema_module(...)` in the resolver crate; no
operations or runtime dispatch are needed. See
[Use `fields!` in the application crate](../how-to/speed-up-builds.md#use-fields-in-the-application-crate).

Direct and renamed member entries borrow text through deref coercion, borrow
custom scalars through their codecs, and copy numbers, Booleans, and generated
enums. GraphQL `Int` also accepts `i8`, `i16`, `u8`, and `u16` members through
lossless conversion to `i32`, including inside options and lists. They also convert [mapped domain enums](#domain-enum-mappings) by reference.
They preserve options and nested lists, allocating an output vector for each
list. At each nullable boundary, a member may be either `T` or `Option<T>`;
non-optional values become `Some(...)`. For example, a `String` member can
back a nullable `String` field, and `Vec<String>` can back `[String]`.
Non-null fields still require non-optional members. `ID` fields require text;
format numeric IDs explicitly in an expression, such as
`id = |parent| parent.id.to_string().into()` for `ID!`.

An incompatible member reports its GraphQL coordinate and field type, such as
`Person.id` (`ID!`), with a conversion hint.

Using a GraphQL spelling such as `firstName` suggests its Rust spelling,
`first_name`. An unambiguous missing-character or adjacent-transposition typo
also receives a hint, such as ``Did you mean `name`?`` for `nmae`. The macro
avoids reporting the intended resolver method as missing in these cases.
Added or substituted characters, such as `namee` or `nane`, receive the generic
unknown-field message; suggestions don't cover every typo.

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

### Executable directives

`.operation_directives(true)` enables custom directives in registered and
runtime documents. Enable the `operation-directives` Cargo feature on the
runtime or transport crate. See [Read operation directives](../how-to/operation-directives.md)
for a registered query and resolver example.

| GraphQL location | Generated access | Behavior |
| --- | --- | --- |
| `QUERY`, `MUTATION`, `SUBSCRIPTION` | `cx.operation.directives()` | Applies to the selected operation. |
| `VARIABLE_DEFINITION` | `cx.operation.variable("name")` or `cx.operation.variables()` | Arguments must be constants. Iteration includes unannotated definitions in declaration order. Names omit `$`. |
| `FIELD` | `cx.selections()` followed by `selection.directives()` | Each active occurrence has its own view, including an empty view for an unannotated occurrence. |
| `FRAGMENT_DEFINITION`, `FRAGMENT_SPREAD`, `INLINE_FRAGMENT` | None | Custom directives at these locations are unsupported. |

A nonrepeatable directive has a typed `Option<&details::DirectiveName>`
accessor. Iterate a repeatable directive's accessor to read its applications
in source order. The view's `iter()` preserves order across directive names.
Executable directives don't inherit [schema annotations](schema-metadata.md#directive-metadata-in-rust).

Gqlift applies `@skip` and `@include` before binding custom field directives.
Neither built-in appears in the view. When fields merge under one response
name, `cx.selections()` retains the active occurrences in collection order.
A named fragment contributes its fields once per collection even if several
spreads reach it.

Arguments follow input coercion rules for defaults, enums, lists, input objects,
and registered scalar codecs. Omission and explicit null remain distinct for
optional arguments without defaults. Coercion failures reject the request
before context factories or resolvers run.

### Authorization order

1. Gqlift binds inputs and runs the context factory if you supplied one.
2. For operations that select `__schema` or `__type`, Gqlift checks
   [introspection access](schema-metadata.md#introspection-settings).
3. If enabled, `authorize_operation` runs once before field execution,
   including before the first mutation root. Subscriptions run it before
   opening the source and again with each event's request.
4. For each reached field, Gqlift runs the enabled `authorize_field` and
   `authorize_field_async` checks in that order before calling the resolver.
   A denial stops the remaining checks for that field.

The context factory can supply the identity that `authorize_operation` checks.
Even if the guard denies the request, the factory has already run. Keep it
cheap and free of side effects. For example, pass a database pool handle in
the context and wait until an authorized resolver needs a connection to
check one out or start a transaction.

### Operation guard

`.authorize_operation(true)` requires the synchronous method
`Schema::authorize_operation(&self, cx: schema::OperationAuthorizationContext<'_, Self>) -> gqlift::Result<()>`.
The guard defaults to off. Enable the `operation-directives` Cargo feature
on the runtime or transport crate. Use the same compiler setting in the
shared schema crate and every operation shard.

The context exposes `cx.request`, `cx.response`, and `cx.operation`. You can
read the operation name, kind, and variable definitions. Registered and
runtime operations reject custom executable directives unless you also set
`.operation_directives(true)`.

A denial rejects the request before field execution. Single-response
executions use the `no-store` cache policy. See [Authorization order](#authorization-order)
for subscription timing.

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

### Async field guards

`.async_guard_directive("permission")` selects concrete fields annotated
with `@permission` at build time. The name must identify a directive
declared for `FIELD_DEFINITION`. Use the same names in the schema crate
and every `.schema_module(...)` shard.

Implement `async fn authorize_field_async(&self, cx: schema::AuthorizationContext<'_, Self>) -> gqlift::Result<()>`.
The context borrows `request`, `loaders`, `field` (the concrete `FieldInfo`),
and `response` (the execution's `ResponsePolicy`). The future must be `Send`.
When the compiler generates `OperationContext`, the async guard can also read
`cx.operation` and `cx.selections()`.

- Gqlift skips checks for skipped selections and absent parents. After
  argument coercion and budget admission, Gqlift runs `authorize_field`
  before `authorize_field_async` when both are enabled.
  The first denial stops the chain and prevents resolver construction.
- Multiple matching annotations select one async hook. Fields without a
  matching directive have no async guard future.
- If an interface field has a configured guard directive, every implementing
  object or interface field must declare it too. Otherwise the build fails
  with `missing_async_guard_directive`. Arguments can differ. The guard
  reads the directive arguments from the concrete field.
- The guard returns one `Result<()>` for the request and concrete field.
  A denial produces a field error for each affected row and counts toward
  the same execution budget as a resolver. Keep [record checks](../how-to/authorize-records.md)
  in the resolver.
- Nested compiled operations can call the guard once per parent row.
  Flat compiled operations and dynamic execution can share a check across
  rows in a selection. Keep the decision stable and avoid counting guard
  calls to measure requests or rows.
- A subscription checks its source with the setup loaders. A denial stops
  setup with a request error. Each event checks again with fresh resources.

See [Check field permissions with a loader](../how-to/authorize-with-loaders.md)
for an example.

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

## When registered operations have inputs

The compiler generates `Variables`, `Inputs`, `bind`, and `decode` together in
`schema::operations::<op>` when any of these conditions holds:

- The operation declares variables or has directives on the operation itself.
- A selected field declares arguments, even if the operation supplies only
  literals or omits every optional argument.
- A selection needs conditional execution or a selected resolver uses lookahead.

For example, given `type Query { version: String! greeting(name: String): String! }`,
neither query below declares variables. Only `Greeting` needs inputs.

| Registered query | Call with reusable storage |
| --- | --- |
| `query Version { version }` | `version::execute(&api, &context, &mut storage).await` |
| `query Greeting { greeting }` | `greeting::execute(&api, &context, &inputs, &mut storage).await` |

For `Greeting`, use `greeting::bind(greeting::Variables::default())?` or
`greeting::decode(&vars)?` with an empty JSON object. For `Version`, skip
binding entirely. Each operation has its own `Storage` type.

## Subscription entry points

Registered subscriptions in `schema::operations::<op>` and runtime subscriptions
in `schema::dynamic` share three callback-based entry points. For runtime
subscriptions, insert `&plan` immediately after `&api`.

| Entry point | Behavior |
| --- | --- |
| `stream(&api, &vars, resources, send)` | Uses default subscription options. |
| `stream_with_options(&api, &vars, options, resources, send)` | Applies `gqlift::subscription::Options` during setup and event execution. |
| `stream_with_context(&api, &vars, options, resources, send)` | Passes the operation context to the resource factory when the compiler generates `OperationContext`. |

Build options with `gqlift::subscription::Options::builder()`. On a runner
returned by `run`, `.with_options(options)` replaces all settings for subsequent
events and retries. Use `stream_with_options` to cover setup with the timeout too.
Idle waits for source events do not count toward the timeout.

The resource factory runs for setup and each event. The stream awaits each
`send` callback before polling for the next event. Return `ControlFlow::Break(())`
to stop. For manual control, a registered subscription's `run` returns a runner
with `next()`, and `subscribe` opens the source for use with `execute_event`.
When the registered subscription has `Inputs`, pass `&inputs` after the request
in `run` and `subscribe`, and before the event in `execute_event`. Otherwise
omit that argument. The callback-based entry points always take `&vars`.

## Registered and dynamic entry points

For registered queries and mutations, `run` and `run_into` always take a
variables object. Pass an empty object such as `serde_json::json!({})` when
there are no variables to supply. The same applies to `operation.run` and
`operation.run_into` after looking up a compiled operation by name.

| Entry point | Behavior |
| --- | --- |
| `run(&api, &context, &vars)` | Bind variables, execute with temporary storage, return owned `EncodedResponse` (`body`, `status`, `cache_policy`). |
| `run_into(&api, &context, &vars, &mut buf)` | Same as `run`, appending JSON into a caller-owned `Vec<u8>`. |
| `decode(&vars)` / `bind(variables)` | When generated, coerce JSON or native `Variables` into request-owned `Inputs`. |
| `execute(&api, &context, &inputs, &mut storage)` | Execute with reusable storage when the module defines `Inputs`. |
| `execute(&api, &context, &mut storage)` | Execute directly when the module omits `Inputs`. |

With runtime dispatch enabled, `schema::dynamic::run` and `run_into` take
`&plan` immediately before `&vars`. For reusable storage, always call
`dynamic::decode(&plan, &vars)?` followed by
`dynamic::execute(&api, &context, &inputs, &mut storage).await`, even for a
plan without variables. Native `Variables` and `bind` are specific to registered
operations.

Keep the API, context, storage, and any borrowed plan, variables, and inputs
alive through response encoding. For context factories, see
[Read operation directives](../how-to/operation-directives.md).

Pass `context.with_budget(&budget)` in place of `&context` to apply a budget
to `run`, `run_into`, or `execute`. To combine limits and error behavior, use
`gqlift::execution::ExecutionOptions`.

```rust
# use hello_api::{Api, schema::operations::greet};
# futures::executor::block_on(async {
# let api = Api;
# let context = gqlift::ResolverContext::empty();
# let vars = serde_json::json!({});
use gqlift::execution::{ErrorBehavior, ExecutionBudget, ExecutionLimits, ExecutionOptions};

let budget = ExecutionBudget::new(ExecutionLimits::default());
let options = ExecutionOptions::builder()
    .budget(&budget)
    .on_error(ErrorBehavior::Null)
    .build();
let response = greet::run(&api, context.with_options(options), &vars).await?;
# assert_eq!(response.status, gqlift::operation::ExecutionStatus::Success);
# Ok::<_, gqlift::operation::Error>(())
# }).unwrap();
```

Create a fresh budget for each operation. The original context stays unchanged.
A response from `execute` or `execute_event` borrows the attached budget. Call `response.encode_into(&mut buf)` as usual. The encoder
applies the same byte limit and records the result on that budget. On overflow
it discards the partial response, preserves any earlier bytes in the buffer
and writes an execution-limit error. That error can exceed the configured
limit. A rejected request keeps its request-error status. If serialization
fails, the encoder returns `Err` and leaves the buffer contents unchanged.

For a working example, see [Reuse execution buffers](../how-to/reuse-execution-buffers.md).

