//! Shared GraphQL analysis for build-time code generation and runtime preparation.
//!
//! Both `gqlift-build` and `gqlift`'s optional `interpreter` feature use this
//! crate to analyze Apollo Compiler's validated documents identically without
//! coupling build-time generation to runtime execution types.
//!
//! - [`collect`]: Field collection, fragment expansion, `@skip`/`@include`
//!   condition tracking, and concrete type discovery.
//! - [`operation_document`]: Operation normalization for matching formatting
//!   variants against registered operations.
//! - [`uses_introspection`]: Detects `__schema` and `__type` usage across
//!   selections and fragments.
//! - [`Location`]: Parser-independent source positions converted to runtime
//!   locations at the interpreter boundary.

pub mod collect;
mod operation;

pub use operation::{operation_document, uses_introspection};
use snafu::Snafu;

/// A position in query text, starting at line 1 and column 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Location {
    /// One-based line number.
    pub line: usize,
    /// One-based column number, counting Unicode scalar values.
    pub column: usize,
}

/// A validated feature that shared GraphQL analysis cannot represent.
#[derive(Debug, Snafu)]
pub enum Error {
    /// An executable directive is outside the supported selection semantics.
    #[snafu(display("unsupported_feature: {feature}"))]
    Unsupported {
        /// Unsupported feature identifier.
        feature: String,
    },
}

fn unsupported(feature: impl Into<String>) -> Error {
    Error::Unsupported {
        feature: feature.into(),
    }
}
