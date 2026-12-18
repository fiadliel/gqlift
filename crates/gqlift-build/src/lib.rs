//! Generate Rust resolver traits and typed operations from a GraphQL schema.
//!
//! Add `gqlift-build` as a build dependency and `gqlift` as an application
//! dependency. In `build.rs`, use [`Compiler`] to validate your schema and
//! operations. Omit `.operations(...)` if you only need schema bindings.
//!
//! ```no_run
//! fn main() {
//!     gqlift_build::Compiler::builder()
//!         .schema("schema.graphql")
//!         .operations("operations.graphql")
//!         .build()
//!         .compile_or_exit();
//! }
//! ```
//!
//! Include the generated file with `mod schema { gqlift::include_schema!(); }`.
//! Implement `schema::Schema` and the generated object traits on your API type.
//! Each registered operation has its own module under `schema::operations`.
//!
//! # Configure generation
//!
//! - Use [`EnumMapping`] to convert between GraphQL and domain enums.
//! - Declare REST routes with [`endpoints::Endpoint`]. Each route enables the
//!   contract for its operation and generates a `gqlift-openapi` constructor.
//! - For MCP tools, enable `.operation_contracts(true)` or select operations
//!   by name with `.contract_operations(["People", "Teams"])`.
//! - For runtime queries, enable the `interpreter` feature on `gqlift`. The
//!   compiler reads this feature from Cargo's build metadata.
#![expect(
    clippy::needless_doctest_main,
    reason = "The crate-level example is a complete build.rs file that readers can copy."
)]

mod codegen;
mod diagnostics;
pub mod endpoints;
mod enum_mapping;
mod error;
mod files;
mod generation;
mod manifest;
mod sources;

use std::{
    fs,
    path::{Path, PathBuf},
};

use bon::Builder;
pub use diagnostics::Diagnostics;
pub use enum_mapping::{EnumMapping, EnumMappingReason};
pub use error::{
    CodegenError, ConfigError, CoordinateReason, EndpointError, EndpointErrorKind, Error,
    FileError, ScalarBindingReason, SemanticNonNullReason,
};
use error::{GeneratedSyntaxSnafu, InvalidRustNameSnafu, IoSnafu, NameCollisionSnafu, unsupported};
use generation::Options;
use snafu::ResultExt;

/// Configures schema and registered-query compilation.
#[derive(Debug, Builder)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Generation switches are independent opt-ins, not states of one mode."
)]
pub struct Compiler {
    #[builder(field)]
    async_guard_directives: Vec<String>,
    #[builder(field)]
    instrumented_resolvers: Vec<String>,
    #[builder(field)]
    lookahead_fields: Vec<String>,
    #[builder(field)]
    scalars: Vec<(String, String)>,
    #[builder(field)]
    enum_mappings: Vec<(String, EnumMapping)>,
    #[builder(field)]
    schema_groups: Vec<(String, PathBuf)>,
    /// SDL files forming one schema, in declaration order. Provide at least one.
    ///
    /// Definitions and extensions can reference other files. Use the same order
    /// in a shared schema crate and every operation shard.
    #[builder(setters(name = schemas), with = |paths: impl IntoIterator<Item = impl Into<PathBuf>>| paths.into_iter().map(Into::into).collect())]
    schema: Vec<PathBuf>,
    /// Files forming one executable document. Operations can share fragments
    /// across files. Operation names and fragment names must each be unique.
    ///
    /// Omit this for runtime-only services. Empty and comment-only files are
    /// tracked but contribute no definitions.
    #[builder(setters(name = operation_files), with = |paths: impl IntoIterator<Item = impl Into<PathBuf>>| paths.into_iter().map(Into::into).collect())]
    operations: Option<Vec<PathBuf>>,
    /// Import a JSON map of persisted IDs to single named GraphQL operations.
    /// Each entry is validated independently. IDs with a `sha256:` prefix must
    /// hash the exact UTF-8 source. Custom IDs are unprefixed or use
    /// `x-application:payload` with a nonempty application name and payload.
    #[builder(into)]
    document_manifest: Option<PathBuf>,
    /// Export the complete ID-to-source map. Relative paths use Cargo's `OUT_DIR`.
    /// Operations from GraphQL files get `sha256:` IDs over their exported text.
    #[builder(into)]
    export_document_manifest: Option<PathBuf>,
    /// Check registered operation shapes against a version-controlled text file.
    ///
    /// Relative paths resolve from the working directory, like schema inputs.
    /// Run with `GQLIFT_UPDATE_SNAPSHOTS=1` to create or update the file.
    /// Covers variables, reachable inputs and selected outputs independently
    /// of transport contracts. Argument values and resolver behavior are excluded.
    #[builder(into)]
    operation_snapshot: Option<PathBuf>,
    /// The generated Rust output file (default: `schema.rs`).
    ///
    /// Relative paths are resolved inside Cargo's `OUT_DIR`. Use a distinct
    /// filename for each schema, paired with `gqlift::include_schema!("file.rs")`.
    /// Absolute paths are used as supplied. The parent directory must exist.
    /// A sibling `<output>.parts` directory holds the resolver module and
    /// ownership metadata in both modes. Changing the filename does not retire an old output.
    #[builder(into, default = PathBuf::from("schema.rs"))]
    output: PathBuf,
    /// Split object contexts and registered operations into separate files (default: true).
    ///
    /// The output remains the entry file used by `include_schema!`. Its sibling
    /// `<output>.parts` directory holds generated parts and ownership metadata.
    /// Updates preserve unchanged files and replace changed files atomically.
    /// Disabling this prunes obsolete parts and retains the resolver module.
    /// A valid retry reclaims tracked partial output after an interrupted update.
    /// Concurrent readers may briefly observe files from different generations.
    #[builder(default = true)]
    split_files: bool,
    /// Emit schema-level metadata and dispatch for the optional interpreter.
    ///
    /// In Cargo build scripts, defaults to whether the application's `gqlift`
    /// dependency has the `interpreter` feature. Without Cargo's dependency
    /// metadata, defaults to false. An explicit value overrides inference.
    #[builder(default = runtime_dispatch_default())]
    runtime_dispatch: bool,
    /// Emit typed directives on operations, variable definitions, and fields, plus context factories (default: false).
    /// Enable `operation-directives` on the runtime or outermost transport crate;
    /// transport features forward to their dependencies.
    /// Register scalar codecs for all supported executable directive arguments in the schema
    /// crate, including directives used only by downstream shards.
    /// When disabled, registered and runtime operations reject custom executable directives,
    /// even if you enable the operation guard.
    #[builder(default)]
    operation_directives: bool,
    /// Emit transport-neutral operation contracts and direct root-field encoding.
    /// Disabled by default; ordinary GraphQL execution and encoding are unchanged.
    #[builder(default)]
    operation_contracts: bool,
    /// Also generate contracts for these named operations.
    /// When `operation_contracts` is true, all operations receive contracts;
    /// names in this list are still validated.
    #[builder(default, with = |names: impl IntoIterator<Item = impl Into<String>>| names.into_iter().map(Into::into).collect())]
    contract_operations: Vec<String>,
    /// Declare HTTP endpoints with build-checked method, projection, and bindings.
    /// Enables contracts for their operations and requires `gqlift-openapi` in the application.
    #[builder(default, with = |endpoints: impl IntoIterator<Item = endpoints::Endpoint>| endpoints.into_iter().collect())]
    endpoints: Vec<endpoints::Endpoint>,
    /// Require `Schema::authorize_operation` before executing a query or mutation,
    /// establishing a subscription, and delivering each event with fresh resources.
    /// Requires the `operation-directives` Cargo feature. To accept custom executable
    /// directives, also set `.operation_directives(true)`. This guard defaults to off.
    #[builder(default)]
    authorize_operation: bool,
    /// Generate a synchronous field guard (default: false).
    ///
    /// Requires implementing the generated `Schema::authorize_field` method.
    /// Authorizes reached fields using typed request data and static field metadata.
    /// Checks may be repeated or reused within an execution. Errors use ordinary
    /// field completion and null bubbling.
    /// Disabled schemas emit no guard calls or future wrappers.
    #[builder(default)]
    authorize_field: bool,
    /// Enable `__schema` and `__type` (default: true).
    ///
    /// Disabling this omits introspection metadata and resolvers, rejects
    /// registered introspection operations, and makes runtime preparation reject
    /// schema introspection. `__typename` remains available.
    /// For request-dependent access, keep this enabled and override the generated
    /// `Schema::allow_introspection` method.
    #[builder(default = true)]
    introspection: bool,
    /// Filter application object types in GraphQL introspection for each request.
    /// Omit unions with no visible members and types unreachable from the
    /// remaining roots, directive definitions, and introspection types.
    ///
    /// Requires introspection support and a `Schema::visible_in_introspection` implementation.
    /// This does not change validation, field authorization, or execution of application fields.
    #[builder(default)]
    introspection_visibility: bool,
    /// Crate-relative path of the module containing this output. Used by the
    /// short form of `fields!` in every resolver module. For example, set
    /// `.fields_path("crate::schema")` to avoid importing `schema` at each call site.
    /// Without this setting, the macro looks up `schema` in the caller's scope.
    /// For an operation shard, point to the local shard containing the macros.
    #[builder(into)]
    fields_path: Option<String>,
    /// Import generated schema contracts (`Schema`, `objects`, `inputs`, `enums`,
    /// `scalars`, `unions`, `interfaces`, `directives`) from another Rust module
    /// instead of re-emitting them.
    ///
    /// Use this to shard registered operations or `runtime_dispatch(true)` across
    /// multiple workspace crates while sharing a single schema crate (for example
    /// `"::api_core::schema"`). Emits crate-local `fields!` helpers, including
    /// when neither operations nor runtime dispatch are requested. Include the
    /// output in the crate that implements resolvers to use those macros there.
    /// Emits a compile-time fingerprint check ensuring the SDL and schema-level
    /// compiler options match the referenced module.
    #[builder(into)]
    schema_module: Option<String>,
}

impl<S: compiler_builder::State> CompilerBuilder<S> {
    /// Read one SDL file. For multiple files use [`Self::schemas`].
    pub fn schema(self, path: impl Into<PathBuf>) -> CompilerBuilder<compiler_builder::SetSchema<S>>
    where
        S::Schema: compiler_builder::IsUnset,
    {
        self.schemas([path])
    }

    /// Run `Schema::authorize_field_async` for concrete fields with this directive.
    ///
    /// Pass the directive name without `@`. Repeat for more directives. Matching
    /// several directives still selects one check. The synchronous guard, if
    /// enabled, runs first. If an interface field uses the directive, each
    /// implementing field must declare it too. Arguments can differ.
    pub fn async_guard_directive(mut self, name: impl Into<String>) -> Self {
        self.async_guard_directives.push(name.into());
        self
    }

    /// Append an SDL file and group its query, mutation and subscription fields.
    ///
    /// For example, `.schema_group("People", "people.graphql")` puts that file's
    /// query fields on `objects::query::groups::People`. Repeat the name to
    /// combine files. Non-root objects keep their usual resolver traits.
    /// Grouped files follow the base files supplied to [`Self::schemas`].
    pub fn schema_group(mut self, name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        self.schema_groups.push((name.into(), path.into()));
        self
    }

    /// Read one registered operation file. For multiple files use [`Self::operation_files`].
    pub fn operations(
        self,
        path: impl Into<PathBuf>,
    ) -> CompilerBuilder<compiler_builder::SetOperations<S>>
    where
        S::Operations: compiler_builder::IsUnset,
    {
        self.operation_files([path])
    }

    /// Read a registered operation file if supplied.
    pub fn maybe_operations(
        self,
        path: Option<impl Into<PathBuf>>,
    ) -> CompilerBuilder<compiler_builder::SetOperations<S>>
    where
        S::Operations: compiler_builder::IsUnset,
    {
        self.maybe_operation_files(path.map(|path| [path]))
    }

    /// Expose borrowed lookahead on one concrete application resolver context.
    ///
    /// The field must return an object, interface, or union, including lists of
    /// these types. Scalar and enum fields have no children and are rejected.
    /// Subscription source setup and introspection are unsupported.
    /// Call repeatedly for more fields. Disabled by default; contexts and helpers
    /// for fields without lookahead configured receive no changes.
    pub fn lookahead(mut self, coordinate: impl Into<String>) -> Self {
        self.lookahead_fields.push(coordinate.into());
        self
    }

    /// Select an application resolver for optional span instrumentation.
    ///
    /// Accepts a concrete schema coordinate such as `Query.people` or
    /// `Person.orders`. Call repeatedly to select more resolvers. No resolvers
    /// are selected by default, including direct field mappings. This applies
    /// to registered and dynamic execution, independently of aliases.
    /// Instrumentation compiles out unless gqlift's `telemetry-resolvers` feature
    /// and an `opentelemetry` or `fastrace` backend are enabled. Subscription
    /// source setup and introspection are not supported.
    pub fn instrument_resolver(mut self, coordinate: impl Into<String>) -> Self {
        self.instrumented_resolvers.push(coordinate.into());
        self
    }

    /// Generate exhaustive conversions between a GraphQL enum and a Rust domain enum.
    ///
    /// Pass a Rust path for matching variant names, or an [`EnumMapping`] for
    /// overrides. Register mappings where the schema is defined. The generated
    /// enum remains the input and output type. Direct `fields!` projections
    /// also accept borrowed domain members, including optional and list members.
    ///
    /// ```
    /// use gqlift_build::{Compiler, EnumMapping};
    /// let compiler = Compiler::builder()
    ///     .enum_mapping("Role", "crate::domain::Role")
    ///     .enum_mapping(
    ///         "Status",
    ///         EnumMapping::new("::domain::Status").variant("ARCHIVED", "Retired"),
    ///     );
    /// ```
    pub fn enum_mapping(
        mut self,
        name: impl Into<String>,
        mapping: impl Into<EnumMapping>,
    ) -> Self {
        self.enum_mappings.push((name.into(), mapping.into()));
        self
    }

    /// Bind an SDL scalar to a Rust type implementing `gqlift::scalar::Scalar`.
    ///
    /// Paths are resolved inside the generated `scalars`
    /// module; prefer `crate::...`, `::dependency::...`, or standard-library paths.
    /// Generic type arguments, including const bounds, are supported. Duplicate,
    /// unknown, built-in, and syntactically invalid bindings fail compilation.
    pub fn scalar(mut self, name: impl Into<String>, codec: impl Into<String>) -> Self {
        self.scalars.push((name.into(), codec.into()));
        self
    }
}

impl Compiler {
    /// Compile bindings, printing a readable report and exiting on failure.
    ///
    /// Use this in Cargo `build.rs` scripts. Validation failures print the
    /// compiler's report with source paths and locations to standard error.
    /// Other failures print their messages and error-chain causes. Any failure
    /// terminates the process with exit status 1; success returns normally.
    ///
    /// Use [`Self::compile`] to handle errors without terminating the process.
    pub fn compile_or_exit(&self) {
        if let Err(error) = self.compile() {
            match error {
                Error::Validation { source } => eprintln!("{source}"),
                error => eprintln!("{}", snafu::Report::from_error(error)),
            }
            std::process::exit(1);
        }
    }

    /// Validates the schema and any registered operations, then writes Rust bindings.
    ///
    /// Prints Cargo change-tracking directives for the configured input files.
    /// Relative input paths are resolved from the process's current directory.
    /// The output file is written only after validation and generation succeed, and
    /// only when its contents change. Diagnostics use the supplied input paths.
    ///
    /// # Errors
    /// Returns an error for invalid documents, unsupported features, I/O failure,
    /// or a relative output path when `OUT_DIR` is not set.
    pub fn compile(&self) -> Result<(), Error> {
        let output = output_path(&self.output, std::env::var_os("OUT_DIR"))?;
        if self.schema.is_empty() {
            return Err(ConfigError::MissingSchema.into());
        }
        let operations = self.operations.as_deref().unwrap_or_default();
        let paths = self
            .schema
            .iter()
            .chain(self.schema_groups.iter().map(|(_, path)| path));
        let inputs = paths
            .clone()
            .chain(operations)
            .chain(&self.document_manifest);
        for path in inputs.clone() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
        let mut snapshot = self.operation_snapshot.as_ref().map(|_| String::new());
        let export = self
            .export_document_manifest
            .as_ref()
            .map(|path| output_path(path, std::env::var_os("OUT_DIR")))
            .transpose()?;
        if let Some(path) = &export {
            let mut other_paths = inputs.chain(&self.operation_snapshot).chain([&output]);
            let canonical = path.canonicalize().ok();
            if other_paths.any(|other| {
                other == path || (canonical.is_some() && other.canonicalize().ok() == canonical)
            }) {
                return Err(manifest::invalid("export must have a distinct output path"));
            }
        }
        let mut manifest = manifest::Manifest::default();
        let file = self.options().generate_with_manifest(
            sources::read(paths)?,
            sources::read(operations)?,
            snapshot.as_mut(),
            self.document_manifest.as_deref(),
            &mut manifest,
        )?;
        if let (Some(path), Some(text)) = (&self.operation_snapshot, snapshot) {
            println!("cargo:rerun-if-changed={}", path.display());
            println!("cargo:rerun-if-env-changed=GQLIFT_UPDATE_SNAPSHOTS");
            let update = std::env::var_os("GQLIFT_UPDATE_SNAPSHOTS").is_some_and(|v| v == "1");
            files::snapshot::check(path, &text, update)?;
        }
        files::write(&output, file, self.split_files)?;
        if let Some(path) = export {
            files::write_manifest(&path, &manifest.json()?)?;
        }
        Ok(())
    }
}

fn runtime_dispatch_default() -> bool {
    // Cargo tracks dependency build metadata itself. Tracking this with
    // rerun-if-env-changed would compare a Cargo-provided value to the shell's
    // environment and can cause unnecessary build-script reruns.
    std::env::var_os("DEP_GQLIFT_0_1_INTERPRETER").is_some_and(|value| value == "1")
}

fn output_path(output: &Path, out_dir: Option<std::ffi::OsString>) -> Result<PathBuf, Error> {
    if output.is_absolute() {
        return Ok(output.to_owned());
    }
    let out_dir = out_dir.ok_or(ConfigError::MissingOutDir)?;
    Ok(PathBuf::from(out_dir).join(output))
}

/// Writes generated content only when the destination's bytes differ.
///
/// Creates a missing file and preserves the modification time of an unchanged
/// file. The parent directory must already exist.
///
/// # Errors
/// Returns an error if the destination cannot be read or written.
pub fn write_if_changed(path: impl AsRef<Path>, content: impl AsRef<[u8]>) -> Result<(), Error> {
    let path = path.as_ref();
    let content = content.as_ref();
    if files::optional_io(path, fs::read(path))?.as_deref() == Some(content) {
        return Ok(());
    }
    fs::write(path, content).context(IoSnafu { path })?;
    Ok(())
}

/// Validates source text and generates bindings in memory.
///
/// Generated object traits live in `objects` and extend the shared `Schema`
/// contract. Methods use `resolve_` followed by the snake-case GraphQL field name.
/// Object names use `UpperCamelCase`; ambiguous Rust names are rejected.
/// Each registered query has a module under `operations::<snake_case_name>`
/// with `Storage`, `Data`, `execute` and input binding APIs when needed.
/// Rust keywords use raw module identifiers where supported. Generation
/// rejects names that Rust can't represent.
/// Empty or comment-only operation text registers no operations.
/// Diagnostics use virtual paths `<schema>` and `<operations>`. Use
/// [`generate_with_paths`] when the source text has known file paths.
///
/// # Errors
/// Returns compiler diagnostics or an unsupported-feature error.
pub fn generate(schema: &str, operations: &str) -> Result<String, Error> {
    generate_with_paths(schema, "<schema>", operations, "<operations>")
}

/// Validates named sources and generates formatted Rust bindings in memory.
///
/// Paths label the source text in diagnostics; this function does not read files.
/// Relative paths remain relative to the caller's working directory.
///
/// # Errors
/// Returns compiler diagnostics, an unsupported-feature error, or a generated
/// Rust syntax error.
pub fn generate_with_paths(
    schema: &str,
    schema_path: impl AsRef<Path>,
    operations: &str,
    operations_path: impl AsRef<Path>,
) -> Result<String, Error> {
    Options::builder().build().generate_with_paths(
        schema,
        schema_path.as_ref(),
        operations,
        operations_path.as_ref(),
    )
}

#[cfg(test)]
mod tests;
