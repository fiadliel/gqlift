//! Compiler diagnostics, stable error codes and error-chain conversions.

use std::path::{Path, PathBuf};

use snafu::Snafu;

use crate::{Diagnostics, EnumMappingReason, endpoints};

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
    #[snafu(visibility(pub(crate)))]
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
    /// Invalid persisted document manifest or conflicting registration.
    #[snafu(display("Invalid document manifest: {reason}"))]
    DocumentManifest {
        /// Explanation of the invalid entry or conflict.
        reason: String,
    },
    /// An async guard requires a schema directive that applies to field definitions.
    #[snafu(display(
        "Invalid async guard directive {name:?}. Provide a directive declared on FIELD_DEFINITION without the @ prefix."
    ))]
    InvalidAsyncGuardDirective {
        /// Configured directive name.
        name: String,
    },
    /// A guarded interface field has an implementation without the configured directive.
    #[snafu(display(
        "{interface} uses @{name}. Add @{name} to the implementing field {implementation}."
    ))]
    MissingAsyncGuardDirective {
        /// Configured directive name.
        name: String,
        /// Annotated interface field coordinate.
        interface: String,
        /// Implementing object or interface field coordinate.
        implementation: String,
    },
    /// The schema file list was empty.
    #[snafu(display(
        "Provide at least one GraphQL schema file with .schema(path) or .schemas(paths)."
    ))]
    MissingSchema,
    /// A single SDL file cannot belong to multiple group registrations.
    #[snafu(display("Duplicate schema group path {path:?}."))]
    DuplicateSchemaGroupPath {
        /// Repeated SDL path.
        path: PathBuf,
    },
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
    #[snafu(visibility(pub(crate)))]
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
    #[snafu(visibility(pub(crate)))]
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
        /// Parameter location (`path`, `query`, `header`, or `body`).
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
    #[snafu(visibility(pub(crate)))]
    GeneratedSyntax {
        /// The syntax error in the generated tokens.
        source: syn::Error,
    },
    /// Two GraphQL declarations produce the same Rust identifier.
    #[snafu(display(
        "GraphQL declarations {first} and {second} both generate Rust name {namespace}::{rust_name}."
    ))]
    #[snafu(visibility(pub(crate)))]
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
    #[snafu(visibility(pub(crate)))]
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
    #[snafu(visibility(pub(crate)))]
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
            Self::InvalidAsyncGuardDirective { .. } => "invalid_async_guard_directive",
            Self::MissingAsyncGuardDirective { .. } => "missing_async_guard_directive",
            Self::Lookahead { .. } => "invalid_lookahead_coordinate",
            Self::Instrumentation { .. } => "invalid_instrumentation_coordinate",
            Self::DuplicateSchemaGroupPath { .. } => "duplicate_schema_group_path",
            Self::InvalidSchemaGroup { .. } => "invalid_schema_group",
            Self::MissingSchema => "missing_schema",
            Self::MissingOutDir => "missing_out_dir",
            Self::DocumentManifest { .. } => "invalid_document_manifest",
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

pub(super) fn unsupported(feature: impl Into<String>) -> Error {
    CodegenError::Unsupported {
        feature: feature.into(),
    }
    .into()
}
