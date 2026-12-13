//! Build-time GraphQL validation and Rust wiring generation for `gqlift`.
//!
//! Run [`Compiler`] from a Cargo `build.rs` script to validate SDL and optional
//! registered operations (queries, mutations, and subscriptions) with Apollo
//! Compiler, then emit typed resolver traits, argument views, reusable model
//! storage, and operation entry points formatted with `prettyplease`.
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
//! # Capabilities
//!
//! - **Schema & operation contracts**: Generates `Schema`, per-object traits
//!   under `objects`, an automatic `Resolvers` bound, and one module per
//!   registered operation under `operations`.
//! - **Runtime dispatch**: Follows the runtime's `interpreter` Cargo feature
//!   through build metadata. Override with `runtime_dispatch(true/false)` when
//!   generating outside Cargo or deliberately choosing a different capability.
//! - **Fixed HTTP endpoints**: Declare build-time REST/OpenAPI routes via
//!   [`endpoints::Endpoint`], generating validated `gqlift-openapi` constructors.
//! - **Custom scalars, guards, lookahead, and telemetry**: Register custom
//!   scalar codecs, field authorization hooks, lookahead coordinates, and
//!   resolver instrumentation coordinates on [`Compiler`].
//! - **Incremental publication**: Writes generated output files
//!   atomically and preserves timestamps when generated source is unchanged.

#![expect(
    clippy::needless_doctest_main,
    reason = "The crate-level example is a complete build.rs file that readers can copy."
)]

mod codegen;
mod diagnostics;
pub mod endpoints;
mod enum_mapping;
mod files;
mod sources;

use std::{
    fs,
    path::{Path, PathBuf},
};

use bon::Builder;
pub use diagnostics::Diagnostics;
pub use enum_mapping::{EnumMapping, EnumMappingReason};
use snafu::{ResultExt, Snafu};
use sources::Sources;

/// The structured cause of an invalid custom scalar registration.
#[derive(Debug, Snafu)]
pub enum ScalarBindingReason {
    /// A used scalar has no Rust codec.
    #[snafu(display("Missing Rust codec; register it with the compiler builder's scalar method."))]
    Missing,
    /// A scalar was registered more than once.
    #[snafu(display("duplicate binding"))]
    Duplicate,
    /// The registration names an unknown type, built-in scalar, or non-scalar.
    #[snafu(display("binding must name a declared custom scalar"))]
    InvalidTarget,
    /// The codec is not a syntactically valid Rust type path.
    #[snafu(display("Invalid Rust scalar codec path {codec:?}."))]
    InvalidCodec {
        /// Rejected Rust type path.
        codec: String,
        /// Rust parser diagnostic.
        source: syn::Error,
    },
}

/// The structured reason a configured schema coordinate was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Snafu)]
#[non_exhaustive]
pub enum CoordinateReason {
    /// Coordinate is not in `Type.field` form.
    #[snafu(display("expected Type.field coordinate"))]
    Malformed,
    /// Built-in introspection types and meta-fields cannot be selected.
    #[snafu(display("introspection types and meta-fields are unsupported"))]
    Introspection,
    /// Subscription root source fields cannot be selected.
    #[snafu(display("subscription sources are unsupported"))]
    SubscriptionSource,
    /// The owner type does not exist or is not reachable from schema roots.
    #[snafu(display("type is unknown or unreachable"))]
    UnknownType,
    /// The owner type is not a concrete GraphQL object type.
    #[snafu(display("owner is not a concrete object type"))]
    NotObjectType,
    /// The field does not exist on the owner object type.
    #[snafu(display("field does not exist on owner type"))]
    UnknownField,
    /// Lookahead requires an object, interface, or union output type (including lists).
    #[snafu(display("field output is not an object, interface, or union"))]
    LeafOutput,
}

/// The structured reason a `@semanticNonNull` declaration or application was rejected.
#[derive(Clone, Debug, PartialEq, Eq, Snafu)]
#[non_exhaustive]
pub enum SemanticNonNullReason {
    /// `@semanticNonNull` was declared `repeatable`.
    #[snafu(display("directive must not be repeatable"))]
    Repeatable,
    /// `@semanticNonNull` targeted locations other than `FIELD_DEFINITION`.
    #[snafu(display("directive must target only FIELD_DEFINITION"))]
    InvalidLocations,
    /// `@semanticNonNull` did not declare `levels: [Int] = [0]` (or `[Int!] = [0]`).
    #[snafu(display("directive must accept `levels: [Int] = [0]`"))]
    InvalidSignature,
    /// The `levels` argument was null or contained a non-integer value.
    #[snafu(display("`levels` must be a non-null list of non-null integers"))]
    InvalidLevels,
    /// The `levels` list was empty.
    #[snafu(display("`levels` must not be empty"))]
    EmptyLevels,
    /// A `levels` entry was negative or out of `i32` range.
    #[snafu(display("level `{level}` must be a non-negative integer"))]
    InvalidLevel {
        /// Rejected level literal.
        level: String,
    },
    /// A level exceeded the field type's list nesting depth.
    #[snafu(display("level {level} exceeds list depth {max_depth} of `{ty}`"))]
    LevelOutOfBounds {
        /// Requested level.
        level: usize,
        /// Maximum valid list depth for the field type.
        max_depth: usize,
        /// GraphQL field type spelling.
        ty: String,
    },
    /// A level targeted a position that is already strictly non-null (`!`).
    #[snafu(display("level {level} targets an already non-null position in `{ty}`"))]
    AlreadyNonNull {
        /// Requested level.
        level: usize,
        /// GraphQL field type spelling.
        ty: String,
    },
    /// The same level appeared more than once in `levels`.
    #[snafu(display("duplicate level {level}"))]
    DuplicateLevel {
        /// Repeated level.
        level: usize,
    },
    /// An implementing type's field was nullable at a level where its interface was `@semanticNonNull`.
    #[snafu(display(
        "must be non-null or @semanticNonNull at level {level} to implement {interface}.{field}"
    ))]
    InterfaceCovariance {
        /// Implemented interface name.
        interface: String,
        /// Interface field name.
        field: String,
        /// Semantically non-null level required by the interface.
        level: usize,
    },
}

/// Invalid compiler configuration (coordinates, scalar bindings, output directory, or missing operations).
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum ConfigError {
    /// The schema file list was empty.
    #[snafu(display(
        "Provide at least one GraphQL schema file with .schema(path) or .schemas(paths)."
    ))]
    MissingSchema,
    /// The group must be usable as a Rust trait name.
    #[snafu(display(
        "Invalid schema group {name:?}. Use an uppercase ASCII letter followed by ASCII letters or digits, excluding Self."
    ))]
    InvalidSchemaGroup {
        /// Rejected trait name.
        name: String,
    },
    /// A lookahead coordinate must identify a concrete object type and an existing
    /// application field returning an object, interface, or union (including lists).
    /// Scalar and enum fields, subscription sources, and introspection are unsupported.
    #[snafu(display("Invalid lookahead coordinate {coordinate:?}: {reason}."))]
    Lookahead {
        /// Rejected concrete schema coordinate.
        coordinate: String,
        /// Structured rejection reason.
        reason: CoordinateReason,
    },
    /// A telemetry coordinate must identify a concrete object type and an existing
    /// application field. Subscription sources and introspection are unsupported.
    #[snafu(display("Invalid instrumentation coordinate {coordinate:?}: {reason}."))]
    Instrumentation {
        /// Expected an existing concrete `Object.field`, excluding subscription sources and introspection.
        coordinate: String,
        /// Structured rejection reason.
        reason: CoordinateReason,
    },
    /// A relative output path requires Cargo's build-script output directory.
    #[snafu(display(
        "OUT_DIR is not set; run from a Cargo build script or supply an absolute output path"
    ))]
    MissingOutDir,
    /// A requested contract or registration refers to an absent named operation.
    #[snafu(display("Registered operation {name:?} was not found."))]
    MissingOperation {
        /// Exact operation name requested by the configuration.
        name: String,
    },
    /// An invalid GraphQL to Rust enum mapping.
    #[snafu(display("Invalid Rust enum mapping for {name:?}."))]
    EnumMapping {
        /// GraphQL enum name.
        name: String,
        /// Mapping diagnostic.
        #[snafu(source)]
        reason: EnumMappingReason,
    },
    /// An invalid or missing custom scalar registration.
    #[snafu(display("Invalid Rust codec binding for scalar {scalar:?}."))]
    ScalarBinding {
        /// GraphQL scalar name.
        scalar: String,
        /// Registration diagnostic.
        #[snafu(source)]
        reason: ScalarBindingReason,
    },
    /// The configured `fields!` path must resolve independently of the call site.
    #[snafu(display(
        "Invalid fields_path {path:?}. Use a crate-relative module path such as `crate::app::schema`."
    ))]
    InvalidFieldsPath {
        /// Rejected Rust module path.
        path: String,
    },
    /// `schema_module` is not a syntactically valid Rust module path.
    #[snafu(display("Invalid Rust schema module path {path:?}."))]
    InvalidSchemaModule {
        /// Rejected Rust module path.
        path: String,
        /// Rust parser diagnostic.
        source: syn::Error,
    },
    /// Legacy diagnostic for a schema import without operations or runtime dispatch.
    /// The compiler now supports this configuration for local `fields!` helpers.
    #[snafu(display(
        "schema_module requires a non-empty operations document or runtime_dispatch(true)"
    ))]
    SchemaModuleRequiresOperations,
}

/// Specific validation failure for an [`EndpointError`].
#[derive(Debug)]
#[non_exhaustive]
pub enum EndpointErrorKind {
    /// An endpoint declaration violated a shared HTTP contract rule.
    Contract {
        /// Shared HTTP contract diagnostic.
        source: endpoints::ContractError,
    },
    /// A projection does not select an unconditional root response key.
    Projection {
        /// Requested root response key, including any alias.
        key: String,
    },
    /// An empty null response requires a nullable projected root field.
    OnNullRequiresNullableProjection,
    /// An endpoint constructor name is not a valid Rust identifier.
    InvalidConstructorName,
    /// Two endpoint declarations on the same operation share a constructor name.
    DuplicateConstructorName,
    /// An endpoint binding refers to a variable not declared by the operation.
    UnknownVariable {
        /// Undeclared GraphQL variable name.
        variable: String,
    },
    /// An endpoint declares more than one binding for the same GraphQL variable.
    DuplicateVariableBinding {
        /// Repeated GraphQL variable name.
        variable: String,
    },
    /// An endpoint binding declared an empty external parameter or property name.
    EmptyBindingName {
        /// GraphQL variable with an empty external name.
        variable: String,
    },
    /// A GraphQL variable's type is incompatible with the selected HTTP binding source.
    InvalidBindingType {
        /// Bound GraphQL variable name.
        variable: String,
        /// GraphQL type syntax of the variable.
        ty: String,
        /// Incompatible HTTP input source.
        binding_source: endpoints::Source,
    },
    /// Two bindings (including implicit body properties) collide in the same external location.
    DuplicateExternalBinding {
        /// Parameter location (`path`, `query`, or `body`).
        location: &'static str,
        /// Colliding external parameter or property name.
        name: String,
    },
}

impl EndpointErrorKind {
    /// Stable diagnostic code prefix for this endpoint error.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Contract { source } => source.code(),
            Self::Projection { .. } => "endpoint_projection",
            Self::OnNullRequiresNullableProjection => "endpoint_on_null",
            Self::InvalidConstructorName | Self::DuplicateConstructorName => "endpoint_invalid",
            Self::UnknownVariable { .. }
            | Self::DuplicateVariableBinding { .. }
            | Self::EmptyBindingName { .. }
            | Self::InvalidBindingType { .. }
            | Self::DuplicateExternalBinding { .. } => "endpoint_binding",
        }
    }

    fn fmt_detail(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Contract { .. } => f.write_str("invalid HTTP endpoint"),
            Self::Projection { key } => write!(f, "invalid root key {key:?}"),
            Self::OnNullRequiresNullableProjection => {
                f.write_str("on_null requires a nullable root projection")
            }
            Self::InvalidConstructorName => {
                f.write_str("constructor name must be a Rust identifier")
            }
            Self::DuplicateConstructorName => f.write_str("duplicate constructor name"),
            Self::UnknownVariable { variable } => write!(f, "unknown variable ${variable}"),
            Self::DuplicateVariableBinding { variable } => {
                write!(f, "duplicate binding for ${variable}")
            }
            Self::EmptyBindingName { variable } => {
                write!(f, "empty external name for ${variable}")
            }
            Self::InvalidBindingType {
                variable,
                ty,
                binding_source,
            } => {
                write!(
                    f,
                    "variable ${variable} of type {ty} cannot use {binding_source}"
                )?;
                if matches!(binding_source, endpoints::Source::Path) {
                    f.write_str("; path parameters must be non-null scalars or enums")?;
                } else if matches!(binding_source, endpoints::Source::BodyRoot) {
                    f.write_str(". Use body_root with an input object variable")?;
                }
                Ok(())
            }
            Self::DuplicateExternalBinding { location, name } => {
                write!(f, "duplicate {location} binding {name:?}")
            }
        }
    }
}

/// Invalid build-time HTTP endpoint declaration.
#[derive(Debug)]
pub struct EndpointError {
    /// GraphQL operation name.
    pub operation: String,
    /// Generated endpoint constructor name.
    pub endpoint: String,
    /// Specific validation failure.
    pub kind: EndpointErrorKind,
}

impl std::fmt::Display for EndpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Invalid HTTP endpoint {}.{}: ",
            self.operation, self.endpoint
        )?;
        self.kind.fmt_detail(f)?;
        f.write_str(".")
    }
}

impl std::error::Error for EndpointError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            EndpointErrorKind::Contract { source } => Some(source),
            _ => None,
        }
    }
}

/// Rust code-generation failure.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum CodegenError {
    /// A response fragment would reuse a shared schema type's component name.
    #[snafu(display(
        "Operation {operation} uses fragment {fragment}, which conflicts with schema {kind} {fragment}."
    ))]
    ContractNameCollision {
        /// Operation exporting the fragment.
        operation: String,
        /// Fragment and schema type name.
        fragment: String,
        /// Shared schema type category.
        kind: &'static str,
    },
    /// Generated introspection metadata omits a required field.
    #[snafu(display("Required introspection field {object}.{field} is missing."))]
    MissingIntrospectionField {
        /// Introspection object type containing the missing field.
        object: String,
        /// Required GraphQL field name.
        field: String,
    },
    /// Invalid `@semanticNonNull` directive declaration, levels, or interface covariance.
    #[snafu(display("Invalid @semanticNonNull declaration at {target}."))]
    SemanticNonNull {
        /// Schema coordinate (`@semanticNonNull` or `Type.field`).
        target: String,
        /// Structured rejection reason.
        #[snafu(source)]
        reason: SemanticNonNullReason,
    },
    /// Generated tokens could not be parsed as a Rust source file.
    #[snafu(display("Generated Rust code has invalid syntax."))]
    GeneratedSyntax {
        /// The syntax error in the generated tokens.
        source: syn::Error,
    },
    /// Two GraphQL declarations produce the same Rust identifier.
    #[snafu(display(
        "GraphQL declarations {first} and {second} both generate Rust name {namespace}::{rust_name}."
    ))]
    NameCollision {
        /// Generated namespace containing the collision.
        namespace: String,
        /// Conflicting Rust identifier.
        rust_name: String,
        /// First GraphQL declaration.
        first: String,
        /// Second GraphQL declaration.
        second: String,
    },
    /// A GraphQL declaration cannot be represented by the generated Rust name.
    #[snafu(display(
        "GraphQL name {graphql_name:?} produces invalid Rust identifier {rust_name:?}."
    ))]
    InvalidRustName {
        /// Original GraphQL declaration.
        graphql_name: String,
        /// Proposed Rust identifier.
        rust_name: String,
        /// Rust identifier diagnostic.
        source: syn::Error,
    },
    /// A valid GraphQL feature is not implemented by this compiler yet.
    #[snafu(display("GraphQL feature {feature:?} is not supported."))]
    Unsupported {
        /// The feature that requires further implementation.
        feature: String,
    },
}

/// File I/O or atomic output-publication failure.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum FileError {
    /// A source or generated file could not be accessed.
    #[snafu(display("{}", file_access_message(path, source)))]
    Io {
        /// The affected file.
        path: PathBuf,
        /// The underlying I/O error.
        source: std::io::Error,
    },
    /// A registered operation snapshot is missing or has changed.
    #[snafu(display("Operation snapshot {} needs review. Run with GQLIFT_UPDATE_SNAPSHOTS=1 to accept changes.\n{changes}", path.display()))]
    OperationSnapshot {
        /// The checked-in snapshot file.
        path: PathBuf,
        /// Removed and added contract lines.
        changes: String,
    },
    /// Publishing output failed and previous files or publication state could not all be restored.
    #[snafu(display("Cannot restore generated output after a publication failure: {rollback} Recovery files are in {}.", recovery.display()))]
    OutputRollback {
        /// The original publication error.
        source: Box<FileError>,
        /// The first error restoring previous files.
        rollback: Box<FileError>,
        /// Retained backups and a recovery map, or pending-publication state.
        recovery: PathBuf,
    },
}

/// An error reading, validating, generating, or writing schema bindings.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum Error {
    /// Invalid compiler configuration.
    #[snafu(transparent)]
    Config {
        /// Configuration diagnostic.
        source: ConfigError,
    },
    /// Invalid build-time HTTP endpoint declaration.
    #[snafu(transparent)]
    Endpoint {
        /// Endpoint declaration diagnostic.
        source: EndpointError,
    },
    /// The schema or operation document is invalid.
    #[snafu(display("Invalid GraphQL document."))]
    Validation {
        /// Compiler diagnostics with source locations.
        source: Diagnostics,
    },
    /// Rust code generation failed.
    #[snafu(transparent)]
    Codegen {
        /// Code-generation diagnostic.
        source: CodegenError,
    },
    /// Reading input files or publishing generated output failed.
    #[snafu(transparent)]
    File {
        /// File I/O or publication diagnostic.
        source: FileError,
    },
}

fn file_access_message(path: &Path, source: &std::io::Error) -> String {
    if source.kind() == std::io::ErrorKind::NotFound {
        format!("File {} was not found.", path.display())
    } else {
        format!("Cannot access file {}.", path.display())
    }
}

impl ConfigError {
    /// Stable diagnostic code, independent of the displayed explanation.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Lookahead { .. } => "invalid_lookahead_coordinate",
            Self::Instrumentation { .. } => "invalid_instrumentation_coordinate",
            Self::InvalidSchemaGroup { .. } => "invalid_schema_group",
            Self::MissingSchema => "missing_schema",
            Self::MissingOutDir => "missing_out_dir",
            Self::MissingOperation { .. } => "registered_operation_missing",
            Self::EnumMapping { .. } => "enum_mapping",
            Self::ScalarBinding { .. } => "scalar_binding",
            Self::InvalidFieldsPath { .. } => "invalid_fields_path",
            Self::InvalidSchemaModule { .. } => "invalid_schema_module",
            Self::SchemaModuleRequiresOperations => "schema_module_requires_operations",
        }
    }
}

impl CodegenError {
    /// Stable diagnostic code, independent of the displayed explanation.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::ContractNameCollision { .. } => "contract_name_collision",
            Self::MissingIntrospectionField { .. } => "introspection_field_missing",
            Self::SemanticNonNull { .. } => "invalid_semantic_non_null",
            Self::GeneratedSyntax { .. } => "generated_syntax",
            Self::NameCollision { .. } => "generated_name_collision",
            Self::InvalidRustName { .. } => "invalid_rust_name",
            Self::Unsupported { .. } => "unsupported_feature",
        }
    }
}

impl FileError {
    /// Stable diagnostic code, independent of the displayed explanation.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Io { .. } => "file_access",
            Self::OperationSnapshot { .. } => "operation_snapshot",
            Self::OutputRollback { .. } => "output_rollback",
        }
    }
}

impl Error {
    /// Stable diagnostic code, independent of the displayed explanation.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Config { source } => source.code(),
            Self::Endpoint { source } => source.kind.code(),
            Self::Validation { .. } => "document_validation",
            Self::Codegen { source } => source.code(),
            Self::File { source } => source.code(),
        }
    }
}

impl From<gqlift_frontend::Error> for Error {
    fn from(error: gqlift_frontend::Error) -> Self {
        match error {
            gqlift_frontend::Error::Unsupported { feature } => unsupported(feature),
        }
    }
}

fn unsupported(feature: impl Into<String>) -> Error {
    CodegenError::Unsupported {
        feature: feature.into(),
    }
    .into()
}

/// Configures schema and registered-query compilation.
#[derive(Debug, Builder)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Generation switches are independent opt-ins, not states of one mode."
)]
pub struct Compiler {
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
    /// Emit typed operation directives and context factories (default: false).
    /// Enable `operation-directives` on the runtime or outermost transport crate;
    /// transport features forward to their dependencies.
    /// Disabled schemas reject custom operation directives and retain smaller contexts.
    #[builder(default)]
    operation_directives: bool,
    /// Emit transport-neutral operation contracts and direct root-field encoding.
    /// Disabled by default; ordinary GraphQL execution and encoding are unchanged.
    #[builder(default)]
    operation_contracts: bool,
    /// Also generate contracts for these named operations.
    /// When `operation_contracts` is true, all operations receive contracts;
    /// names in this list are still validated.
    #[builder(default)]
    contract_operations: Vec<String>,
    /// Declare HTTP endpoints with build-checked method, projection, and bindings.
    /// Enables contracts for their operations and requires `gqlift-openapi` in the application.
    #[builder(default)]
    endpoints: Vec<endpoints::Endpoint>,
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
    ///     .enum_mapping("Status", EnumMapping::new("::domain::Status")
    ///         .variant("ARCHIVED", "Retired"));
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
        for path in paths.clone().chain(operations) {
            println!("cargo:rerun-if-changed={}", path.display());
        }
        let mut snapshot = self.operation_snapshot.as_ref().map(|_| String::new());
        let file = generate_file_options()
            .maybe_snapshot(snapshot.as_mut())
            .schema(sources::read(paths)?)
            .schema_groups(&self.schema_groups)
            .operations(sources::read(operations)?)
            .runtime_dispatch(self.runtime_dispatch)
            .operation_directives(self.operation_directives)
            .operation_contracts(self.operation_contracts)
            .contract_operations(&self.contract_operations)
            .endpoints(&self.endpoints)
            .authorize_field(self.authorize_field)
            .introspection(self.introspection)
            .scalars(&self.scalars)
            .enum_mappings(&self.enum_mappings)
            .instrumented_resolvers(&self.instrumented_resolvers)
            .lookahead_fields(&self.lookahead_fields)
            .maybe_fields_path(self.fields_path.as_deref())
            .maybe_schema_module(self.schema_module.as_deref())
            .call()?;
        if let (Some(path), Some(text)) = (&self.operation_snapshot, snapshot) {
            println!("cargo:rerun-if-changed={}", path.display());
            println!("cargo:rerun-if-env-changed=GQLIFT_UPDATE_SNAPSHOTS");
            let update = std::env::var_os("GQLIFT_UPDATE_SNAPSHOTS").is_some_and(|v| v == "1");
            files::snapshot::check(path, &text, update)?;
        }
        files::write(&output, file, self.split_files)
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
    match fs::read(path) {
        Ok(existing) if existing == content => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => Err(error).context(IoSnafu { path })?,
    }
    fs::write(path, content).context(IoSnafu { path })?;
    Ok(())
}

/// Validates source text and generates bindings in memory.
///
/// Generated object traits live in `objects` and extend the shared `Schema`
/// contract. Methods use `resolve_` followed by the snake-case GraphQL field name.
/// Object names use `UpperCamelCase`; ambiguous Rust names are rejected.
/// Generated query functions use `execute_` followed by the
/// exact operation name internally. The documented API groups each registered
/// query under `operations::<snake_case_name>`, with `Storage`, `Data`, `execute`,
/// and input binding APIs when needed. Rust keywords use raw module identifiers
/// where supported; unrepresentable module names are rejected.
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
    generate_options()
        .schema(schema)
        .schema_path(schema_path)
        .operations(operations)
        .operations_path(operations_path)
        .call()
}

#[bon::builder]
fn generate_options(
    schema: &str,
    schema_path: impl AsRef<Path>,
    operations: &str,
    operations_path: impl AsRef<Path>,
    #[builder(default)] runtime_dispatch: bool,
    #[builder(default)] operation_directives: bool,
    #[builder(default)] operation_contracts: bool,
    #[builder(default)] contract_operations: &[String],
    #[builder(default)] endpoints: &[endpoints::Endpoint],
    #[builder(default)] authorize_field: bool,
    #[builder(default = true)] introspection: bool,
    #[builder(default)] scalars: &[(String, String)],
    #[builder(default)] enum_mappings: &[(String, EnumMapping)],
    #[builder(default)] instrumented_resolvers: &[String],
    #[builder(default)] lookahead_fields: &[String],
    schema_module: Option<&str>,
) -> Result<String, Error> {
    let file = generate_file_options()
        .schema(vec![(schema_path.as_ref(), schema.to_owned())])
        .operations(vec![(operations_path.as_ref(), operations.to_owned())])
        .runtime_dispatch(runtime_dispatch)
        .operation_directives(operation_directives)
        .operation_contracts(operation_contracts)
        .contract_operations(contract_operations)
        .endpoints(endpoints)
        .authorize_field(authorize_field)
        .introspection(introspection)
        .scalars(scalars)
        .enum_mappings(enum_mappings)
        .instrumented_resolvers(instrumented_resolvers)
        .lookahead_fields(lookahead_fields)
        .maybe_schema_module(schema_module)
        .call()?;
    Ok(prettyplease::unparse(&file))
}

fn helpers_path(path: &str) -> Result<syn::Path, Error> {
    use syn::parse::Parser;

    // A configured path must resolve identically in every resolver module.
    syn::Path::parse_mod_style
        .parse_str(path)
        .ok()
        .filter(|module| {
            module.leading_colon.is_none()
                && module.segments[0].ident == "crate"
                && module
                    .segments
                    .iter()
                    .skip(1)
                    .all(|s| codegen::is_rust_identifier(&s.ident.to_string()))
        })
        .ok_or_else(|| {
            ConfigError::InvalidFieldsPath {
                path: path.to_owned(),
            }
            .into()
        })
}

#[bon::builder]
fn generate_file_options(
    snapshot: Option<&mut String>,
    #[builder(default)] schema_groups: &[(String, PathBuf)],
    schema: Sources<'_>,
    operations: Sources<'_>,
    #[builder(default)] runtime_dispatch: bool,
    #[builder(default)] operation_directives: bool,
    #[builder(default)] operation_contracts: bool,
    #[builder(default)] contract_operations: &[String],
    #[builder(default)] endpoints: &[endpoints::Endpoint],
    #[builder(default)] authorize_field: bool,
    #[builder(default = true)] introspection: bool,
    #[builder(default)] scalars: &[(String, String)],
    #[builder(default)] enum_mappings: &[(String, EnumMapping)],
    #[builder(default)] instrumented_resolvers: &[String],
    #[builder(default)] lookahead_fields: &[String],
    fields_path: Option<&str>,
    schema_module: Option<&str>,
) -> Result<syn::File, Error> {
    let fields_path = fields_path
        .map(helpers_path)
        .transpose()?
        .unwrap_or_else(|| syn::parse_quote!(schema));
    let schema_module = schema_module
        .map(|path| {
            syn::parse_str::<syn::Path>(path).map_err(|source| {
                Error::from(ConfigError::InvalidSchemaModule {
                    path: path.to_owned(),
                    source,
                })
            })
        })
        .transpose()?;
    let schema = sources::schema(schema)?;
    let document = sources::operations(&schema, operations)?;
    let root = schema
        .schema_definition
        .query
        .as_ref()
        .ok_or_else(|| unsupported("missing_query_root"))?;
    codegen::generate(
        &schema,
        &document,
        root.as_str(),
        snapshot,
        codegen::Options {
            schema_groups,
            runtime_dispatch,
            operation_directives,
            operation_contracts,
            contract_operations,
            endpoints,
            authorize_field,
            introspection_enabled: introspection,
            scalar_bindings: scalars,
            enum_mappings,
            requested_resolvers: instrumented_resolvers,
            lookahead_fields,
            fields_path: &fields_path,
            schema_module: schema_module.as_ref(),
        },
    )
}

#[cfg(test)]
mod tests;
