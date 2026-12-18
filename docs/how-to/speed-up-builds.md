# Speed up development builds

Reduce repeated build work when editing a Gqlift application. Start with an
application that generates bindings in `build.rs`. Measure your current edit
and rebuild cycle before changing its configuration.

Choose one change at a time:

- Use line-table debug information for routine development.
- Try split generated files when your schema is large.
- Put generated contracts and dispatch in separate crates when resolver edits
  keep recompiling unchanged generated code.

## Set a development profile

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

## Choose a generated source layout

By default, the compiler splits generated Rust into files for individual
operations and object contexts. Use `.split_files(false)` when you need a
compact two-file layout. Each object module contains its resolver trait and
field contexts. Both layouts let rust-analyzer generate implementations
with qualified field contexts.

| Setting | Output | Compilation behavior |
| --- | --- | --- |
| `.split_files(false)` | An entry file and the resolver module. | Each file changes only when its contents change. |
| `.split_files(true)` (default) | Additional files for object contexts and operations. | Unchanged files keep their contents and timestamps, helping rustc reuse its incremental cache. |

Both settings produce the same module tree and public API. All generated files
belong to the crate that includes them. Split generation names shared response
helpers by their signatures, so adding a new selection shape does not renumber
helpers imported by unrelated operations. To reuse compiled schema code across
application edits, use [separate library crates](#share-schema-and-dispatch-libraries).

## Keep CI configuration consistent

Use the same file layout in development and CI unless your measurements show
a benefit from switching. Compare incremental development builds and clean
release builds; they have different compilation costs. Keep the crate
structure the same in both environments.

To compare file layouts, add an environment override to your application's
`build.rs`. This example uses split files unless you set
`APP_GQL_COMPACT=1` in your shell or CI configuration:

```rust,no_run
fn main() {
    println!("cargo:rerun-if-env-changed=APP_GQL_COMPACT");
    let compact = std::env::var("APP_GQL_COMPACT").is_ok_and(|value| value == "1");

    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .operations("operations.graphql")
        .split_files(!compact)
        .build()
        .compile_or_exit();
}
```

`APP_GQL_COMPACT` is specific to this example. The `rerun-if-env-changed`
instruction makes Cargo rerun the script when its value changes. Switching
layouts changes the generated files and triggers a rebuild.

If you use `std::env::var_os("CI").is_some()` to choose the layout instead,
emit `cargo:rerun-if-env-changed=CI`. CI detection alone doesn't tell you which
layout is faster. For details, see Cargo's
[build-script change detection](https://doc.rust-lang.org/cargo/reference/build-scripts.html#rerun-if-env-changed).

## Share schema and dispatch libraries

For large schemas with frequent resolver edits, put generated code in library
crates. Keep models and resolver implementations in your application crate.
Cargo can then reuse the compiled libraries when only application code changes.

The generated `fields!` macro is crate-local. To use it from the application
crate in this layout, [generate a local copy](#use-fields-in-the-application-crate)
that imports the shared schema contracts.

To separate schema contracts, dispatch, and application code:

1. In a library crate named `api_core`, generate schema bindings without
   `.operations(...)` and set `.runtime_dispatch(false)`.
2. In a library crate named `api_dispatch`, add a dependency on `api_core`.
   In its `build.rs`, import the schema contracts and generate dynamic dispatch:

   ```rust,no_run
   fn main() {
       gqlift_build::Compiler::builder()
           .schema("schema.graphql")
           .schema_module("::api_core::schema")
           .runtime_dispatch(true)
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

## Use `fields!` in the application crate

Start with the `api_core`, `api_dispatch`, and application crates above. The
example uses this shared schema and an existing `Api` whose `Models::Person`
has `id: String` and `name: String` members:

<!-- snippet: local-fields-schema -->
```graphql
type Query { person: Person! }
type Person { id: ID! name: String! }
```

1. In the application's `Cargo.toml`, keep your `gqlift` and `api_dispatch`
   dependencies. Add `api_core` under `[dependencies]` and `gqlift-build` under
   `[build-dependencies]`. Use the same Gqlift version as the shared libraries.

2. In the application's `build.rs`, generate local helpers from the shared SDL:

   <!-- snippet: local-fields-build -->
   ```rust,no_run
   fn main() {
       gqlift_build::Compiler::builder()
           .schema("../api_core/schema.graphql")
           .schema_module("::api_core::schema")
           .runtime_dispatch(false)
           .output("local-fields.rs")
           .build()
           .compile_or_exit();
   }
   ```

   This path assumes the application and `api_core` directories are siblings;
   adjust it to point to your shared SDL file. Match `api_core`'s schema-level
   compiler settings, such as guards, introspection, and lookahead. The
   fingerprint check verifies that they agree.

   With no `.operations(...)` and `.runtime_dispatch(false)`, this imports the
   shared types and emits local helpers without generating operation
   implementations or runtime dispatch.

3. In the application module containing your `Person` resolvers, include the
   generated file and replace the `id` and `name` methods with `fields!`:

   <!-- snippet: local-fields-application -->
   ```rust
   use api_dispatch::schema::objects::person;

   mod local_fields {
       gqlift::include_schema!("local-fields.rs");
   }

   impl person::Resolvers for Api {
       local_fields::objects::person::fields!(in crate::local_fields; id, name);
   }
   ```

   This example places `local_fields` at the application crate root. Adjust
   `in crate::local_fields` if you put it in a nested module. Keep your existing
   `Api`, model bindings, and other resolver implementations. Continue using
   `api_dispatch::schema` for operation execution; `local_fields` supplies the
   macros and reuses the shared resolver traits and field contexts.

4. From the application crate directory, run:

   ```sh
   cargo check
   ```

   The check should succeed with the `Person` resolver implemented by the local
   macro. Your existing queries still execute through `api_dispatch`.

## Check the improvement

Repeat the same edit and build with the same toolchain, profile, flags, and
cache directory. Compare warmed incremental builds separately from clean
builds. If Cargo rebuilds unexpectedly, use fingerprint diagnostics before
changing another setting or cleaning artifacts.

The [compile harness](../../bench/compile/README.md) provides repeatable
measurements for generated-code changes.
