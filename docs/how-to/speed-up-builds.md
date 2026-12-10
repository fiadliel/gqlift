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

For large schemas, enable `.split_files(true)`. Single-file output remains the
default. Choose the file layout separately from the crate structure:

| Setting | Output | Compilation behavior |
| --- | --- | --- |
| `.split_files(false)` (default) | One generated Rust file. | Any generated change updates the whole file. |
| `.split_files(true)` | An entry file and separate files for objects and operations. | Unchanged files keep their contents and timestamps, helping rustc reuse its incremental cache. |

Both settings produce the same module tree and public API. All generated files
belong to the crate that includes them. To reuse compiled schema code across
application edits, use [separate library crates](#share-schema-and-dispatch-libraries).

## Keep CI configuration consistent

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

## Share schema and dispatch libraries

For large schemas with frequent resolver edits, put generated code in library
crates. Keep models and resolver implementations in your application crate.
Cargo can then reuse the compiled libraries when only application code changes.

The generated `fields!` macro is crate-local. To use it from the application
crate in this layout, [generate a local copy](#use-fields-in-the-application-crate)
that imports the shared schema contracts.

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

## Use `fields!` in the application crate

Keep the compiled schema and dispatch libraries above. Add `api_core` as a
dependency of your application and `gqlift-build` as a build dependency, using
the same versions as those libraries. In the application's `build.rs`, import
the shared schema and generate local helpers:

```rust,no_run
fn main() {
    gqlift_build::Compiler::builder()
        .schema("schema.graphql")
        .schema_module("::api_core::schema")
        .output("local-fields.rs")
        .build()
        .compile_or_exit();
}
```

Use the same SDL and schema-level compiler settings as `api_core`. Without
`.operations(...)` or `.runtime_dispatch(true)`, this imports the schema's
types and emits local `fields!` helpers without generating operation
implementations or runtime dispatch.
The fingerprint check still verifies that the schema settings match.

Include the output in an application-local module:
`mod local_fields { gqlift::include_schema!("local-fields.rs"); }`.
Inside your existing resolver implementation, call
`local_fields::objects::person::fields!(in crate::local_fields; id, name);`
for the fields you want to expose. This uses the shared schema's resolver
traits and field contexts. Continue using `api_dispatch::schema` for operation
execution; the local module supplies the macros.

## Check the improvement

Repeat the same edit and build with the same toolchain, profile, flags, and
cache directory. Compare warmed incremental builds separately from clean
builds. If Cargo rebuilds unexpectedly, use fingerprint diagnostics before
changing another setting or cleaning artifacts.

The [compile harness](../../bench/compile/README.md) provides repeatable
measurements for generated-code changes.
