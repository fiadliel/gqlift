//! Validation detail policy shared by the interpreter and server adapters.

/// Schema detail included in runtime document validation messages.
///
/// This policy is independent of introspection access. Syntax errors retain
/// their request-specific explanations. Local interpreter `Diagnostics` display
/// reports retain all compiler details in either mode. Available without the
/// `interpreter` feature so server configuration compiles in every feature set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorDisclosure {
    /// Hide schema-dependent validation details; retain document-only messages
    /// and query locations. The default.
    #[default]
    Redacted,
    /// Return the compiler's short explanation, including schema names and types.
    /// Intended for development and trusted clients.
    Detailed,
}
