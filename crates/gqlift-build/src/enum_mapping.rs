//! Configuration for exhaustive GraphQL and domain enum conversions.

use snafu::Snafu;

/// Generate conversions between a GraphQL enum and a Rust enum with unit variants.
///
/// Register the pair with `Compiler::builder().enum_mapping(...)` in the crate
/// that generates the schema. By default, `IN_PROGRESS` maps to `InProgress`.
/// Use [`Self::variant`] when the Rust variant has a different name.
///
/// Each variant must have exactly one counterpart. The build script checks
/// GraphQL names and duplicate targets. Rust checks both matches for missing
/// or extra variants. If your enum has payloads or covers only some values,
/// write the conversion in your resolver.
///
/// Generated arguments and results keep their GraphQL enum type. Convert an
/// argument with `let status: crate::domain::Status = cx.args.status.into();`.
/// For output, `fields!(status)` converts the model member by reference, even
/// inside options and lists. With `use gqlift::prelude::*;`, a resolver can
/// return `Ok(cx.parent.history.to_output())` for a list of mapped enums.
/// Your domain enum doesn't need `Copy` or `Clone`.
#[derive(Clone, Debug)]
pub struct EnumMapping {
    pub(crate) path: String,
    pub(crate) variants: Vec<(String, String)>,
}

impl EnumMapping {
    /// Select a domain enum using a Rust path such as `crate::domain::Status`.
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            variants: Vec::new(),
        }
    }

    /// Map an exact GraphQL value to the named Rust variant.
    #[must_use]
    pub fn variant(mut self, value: impl Into<String>, variant: impl Into<String>) -> Self {
        self.variants.push((value.into(), variant.into()));
        self
    }
}

impl From<&str> for EnumMapping {
    fn from(path: &str) -> Self {
        Self::new(path)
    }
}

impl From<String> for EnumMapping {
    fn from(path: String) -> Self {
        Self::new(path)
    }
}

/// Reason an exhaustive enum mapping could not be generated.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum EnumMappingReason {
    /// The schema has no user-defined enum with this name.
    #[snafu(display("Expected a declared GraphQL enum."))]
    InvalidTarget,
    /// Two mappings for the same GraphQL enum.
    #[snafu(display("The enum already has a mapping."))]
    Duplicate,
    /// The schema is owned by a different compilation.
    #[snafu(display("Register enum mappings in the schema crate when using schema_module."))]
    ImportedSchema,
    /// Invalid domain enum path.
    #[snafu(display("Invalid Rust enum path {path:?}. Use a path such as crate::domain::Status."))]
    InvalidPath {
        /// Configured domain enum path.
        path: String,
    },
    /// The override does not match an exact GraphQL value.
    #[snafu(display("Unknown GraphQL enum value {value:?}."))]
    UnknownValue {
        /// GraphQL value in the override.
        value: String,
    },
    /// More than one override for the same GraphQL value.
    #[snafu(display("Multiple overrides for GraphQL enum value {value:?}."))]
    DuplicateValue {
        /// Repeated GraphQL value.
        value: String,
    },
    /// The target is not a Rust variant identifier.
    #[snafu(display("Invalid Rust variant {variant:?} for {value}."))]
    InvalidVariant {
        /// GraphQL value in the override.
        value: String,
        /// Configured Rust identifier.
        variant: String,
    },
    /// Multiple GraphQL values would map to the same domain variant.
    #[snafu(display("GraphQL values {first} and {second} both map to Rust variant {variant}."))]
    DuplicateVariant {
        /// First GraphQL value.
        first: String,
        /// Second GraphQL value.
        second: String,
        /// Conflicting Rust identifier.
        variant: String,
    },
}
