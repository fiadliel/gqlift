use std::fmt;

use crate::{Method, OperationKind};

/// An invalid HTTP endpoint, response, header, or path-template contract.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// A Location template or one of its selected response fields is invalid.
    LocationTemplate {
        /// Registration diagnostic.
        reason: String,
    },
    /// Subscriptions require one SSE 200 response and cannot select HTTP outcomes per event.
    StreamingPolicy,
    /// The response status does not permit the declared representation.
    ResponseStatus {
        /// Rejected HTTP status.
        status: u16,
    },
    /// An endpoint declared no HTTP responses.
    EmptyResponses,
    /// Two declared responses share the same HTTP status code.
    DuplicateResponseStatus {
        /// Repeated HTTP status.
        status: u16,
    },
    /// A bodyless response declared body examples.
    BodylessResponseExamples {
        /// Affected HTTP status.
        status: u16,
    },
    /// A 304 response was declared on a non-GET endpoint.
    NotModifiedRequiresGet,
    /// A manual 304 response has no corresponding 200 response.
    NotModifiedRequiresOk,
    /// Conditional GET owns `ETag` and omits it on the empty null outcome.
    OnNullEtagConflict,
    /// Conditional GET requires one JSON 200 response on GET and owns `If-None-Match`.
    ConditionalGetPolicy,
    /// Registration attempted to override a declared method.
    MethodConflict {
        /// Method owned by the endpoint declaration.
        declared: Method,
        /// Conflicting registration method.
        requested: Method,
    },
    /// The HTTP method cannot execute this GraphQL operation kind.
    MethodOperation {
        /// Selected HTTP method.
        method: Method,
        /// Selected GraphQL operation kind.
        kind: OperationKind,
    },
    /// GET cannot receive variables in a JSON body.
    GetBody,
    /// A whole-body binding overlaps another body binding.
    BodyRootConflict,
    /// The path is not an absolute path template without query or fragment delimiters.
    InvalidPathTemplate {
        /// Rejected path template.
        path: String,
    },
    /// A path placeholder does not occupy a complete ASCII identifier segment.
    InvalidPathPlaceholder {
        /// Enclosing path template.
        path: String,
        /// Malformed placeholder segment.
        segment: String,
    },
    /// Two path placeholders share the same name.
    DuplicatePathPlaceholder {
        /// Enclosing path template.
        path: String,
        /// Repeated placeholder name.
        name: String,
    },
    /// Path placeholders and path bindings do not match after inference.
    PathPlaceholderMismatch {
        /// Placeholders without an explicit binding or a matching unbound variable.
        unbound: Vec<String>,
        /// Path binding names that do not appear in the route template.
        unused: Vec<String>,
    },
    /// A `Vary` entry is neither `*` nor a valid HTTP header name.
    InvalidVaryField {
        /// Rejected `Vary` field name.
        name: String,
    },
    /// A declared header name is not a valid HTTP header name.
    InvalidHeaderName {
        /// Rejected header name.
        name: String,
    },
    /// Two declared headers share the same case-insensitive HTTP header name.
    DuplicateHeader {
        /// Repeated header name.
        name: String,
    },
    /// A reserved header cannot be declared as an `OpenAPI` Header Object.
    ReservedHeader {
        /// Reserved header name.
        name: String,
    },
    /// A header value is not a JSON object.
    HeaderNotObject {
        /// Header with non-object definition.
        name: String,
    },
    /// A header object is not a supported schema-based `OpenAPI` Header Object.
    InvalidHeaderDefinition {
        /// Header with invalid definition.
        name: String,
    },
    /// Two branch mappings name the same concrete GraphQL type.
    DuplicateBranch {
        /// Repeated concrete GraphQL type name.
        type_name: String,
    },
    /// Two branches mapping to the same HTTP status disagree on whether a body is sent.
    BranchStatusBodyConflict {
        /// Shared HTTP status code.
        status: u16,
    },
    /// Two branches mapping to the same HTTP status declare conflicting definitions for the same header.
    BranchHeaderConflict {
        /// Shared HTTP status code.
        status: u16,
        /// Conflicting HTTP header name.
        name: String,
    },
    /// Two branches mapping to the same HTTP status declare conflicting examples with the same name.
    BranchExampleConflict {
        /// Shared HTTP status code.
        status: u16,
        /// Conflicting example name.
        name: String,
    },
    /// An `on_null` response must declare an empty body.
    OnNullRequiresEmptyBody {
        /// Rejected HTTP status code.
        status: u16,
    },
}

/// Formatter for [`Error::detail`], omitting the leading diagnostic code prefix.
#[derive(Clone, Copy, Debug)]
pub struct ErrorDetail<'a>(&'a Error);

impl Error {
    /// Stable diagnostic code prefix for this contract error.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::LocationTemplate { .. } => "endpoint_location",
            Self::StreamingPolicy => "endpoint_streaming_policy",
            Self::ResponseStatus { .. } => "endpoint_response_status",
            Self::EmptyResponses
            | Self::DuplicateResponseStatus { .. }
            | Self::BodylessResponseExamples { .. } => "endpoint_response",
            Self::NotModifiedRequiresGet
            | Self::NotModifiedRequiresOk
            | Self::OnNullEtagConflict
            | Self::ConditionalGetPolicy => "endpoint_response_policy",
            Self::MethodConflict { .. } => "endpoint_method_conflict",
            Self::MethodOperation { .. } => "endpoint_method",
            Self::GetBody | Self::BodyRootConflict => "endpoint_body",
            Self::PathPlaceholderMismatch { .. } => "endpoint_binding",
            Self::InvalidPathTemplate { .. }
            | Self::InvalidPathPlaceholder { .. }
            | Self::DuplicatePathPlaceholder { .. } => "endpoint_path",
            Self::InvalidVaryField { .. }
            | Self::InvalidHeaderName { .. }
            | Self::DuplicateHeader { .. }
            | Self::ReservedHeader { .. }
            | Self::HeaderNotObject { .. }
            | Self::InvalidHeaderDefinition { .. } => "endpoint_header",
            Self::DuplicateBranch { .. }
            | Self::BranchStatusBodyConflict { .. }
            | Self::BranchHeaderConflict { .. }
            | Self::BranchExampleConflict { .. } => "endpoint_branch",
            Self::OnNullRequiresEmptyBody { .. } => "endpoint_on_null",
        }
    }

    /// Diagnostic detail without the leading [`Self::code`] prefix.
    #[must_use]
    pub const fn detail(&self) -> ErrorDetail<'_> {
        ErrorDetail(self)
    }
}

impl fmt::Display for ErrorDetail<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Error::LocationTemplate { reason } => f.write_str(reason),
            Error::StreamingPolicy => f.write_str("subscriptions require one streaming 200 response without conditional retrieval, per-event HTTP outcomes, or required application response headers"),
            Error::ResponseStatus { status } => write!(f, "{status}"),
            Error::EmptyResponses => f.write_str("an endpoint must declare at least one response"),
            Error::DuplicateResponseStatus { status } => {
                write!(f, "duplicate response status {status}")
            }
            Error::BodylessResponseExamples { status } => {
                write!(f, "bodyless response {status} cannot have body examples")
            }
            Error::NotModifiedRequiresGet => {
                f.write_str("304 responses require a declared GET endpoint (including HEAD)")
            }
            Error::NotModifiedRequiresOk => {
                f.write_str("a manually declared 304 response requires a 200 response alternative")
            }
            Error::OnNullEtagConflict => f.write_str(
                "on_null cannot require ETag when conditional GET is enabled",
            ),
            Error::ConditionalGetPolicy => f.write_str(
                "conditional GET requires one JSON 200 response on a declared GET endpoint and owns If-None-Match",
            ),
            Error::MethodConflict {
                declared,
                requested,
            } => write!(f, "declared {declared}, requested {requested}"),
            Error::MethodOperation { method, kind } => {
                write!(f, "{method} cannot execute {kind}")
            }
            Error::BodyRootConflict => f.write_str("body_root must be the only body binding, including implicit body properties"),
            Error::GetBody => f.write_str("GET requires path, query or header bindings"),
            Error::InvalidPathTemplate { path } => {
                write!(f, "endpoint path {path:?} must be an absolute path template")
            }
            Error::InvalidPathPlaceholder { path, segment } => write!(
                f,
                "path placeholder {segment:?} in {path:?} must occupy a complete segment"
            ),
            Error::DuplicatePathPlaceholder { path, name } => {
                write!(f, "repeated path placeholder {name:?} in {path:?}")
            }
            Error::PathPlaceholderMismatch { unbound, unused } => {
                if !unbound.is_empty() {
                    write!(f, "path placeholders without bindings: {unbound:?}")?;
                }
                if !unused.is_empty() {
                    if !unbound.is_empty() {
                        f.write_str("; ")?;
                    }
                    write!(f, "path bindings without placeholders: {unused:?}")?;
                }
                Ok(())
            }
            Error::InvalidVaryField { name } => write!(f, "invalid Vary field name {name:?}"),
            Error::InvalidHeaderName { name } => write!(f, "invalid HTTP header name {name:?}"),
            Error::DuplicateHeader { name } => write!(f, "duplicate HTTP header {name:?}"),
            Error::ReservedHeader { name } => write!(
                f,
                "header {name:?} requires a media type, security scheme, or cookie declaration"
            ),
            Error::HeaderNotObject { name } => {
                write!(f, "header {name:?} requires an OpenAPI Header Object")
            }
            Error::InvalidHeaderDefinition { name } => write!(
                f,
                "header {name:?} requires a schema and optional boolean requiredness; name/in are supplied by the endpoint"
            ),
            Error::DuplicateBranch { type_name } => {
                write!(f, "duplicate branch mapping for {type_name:?}")
            }
            Error::BranchStatusBodyConflict { status } => {
                write!(
                    f,
                    "branches sharing status {status} must agree on JSON vs empty body"
                )
            }
            Error::BranchHeaderConflict { status, name } => {
                write!(
                    f,
                    "branches sharing status {status} declare conflicting header {name:?}"
                )
            }
            Error::BranchExampleConflict { status, name } => {
                write!(
                    f,
                    "branches sharing status {status} declare conflicting example {name:?}"
                )
            }
            Error::OnNullRequiresEmptyBody { status } => {
                write!(f, "on_null response {status} must have an empty body")
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code(), self.detail())
    }
}

impl std::error::Error for Error {}
