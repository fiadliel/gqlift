//! Shared HTTP endpoint declarations and validation for `gqlift-build` and `gqlift-openapi`.
//!
//! Centralizes the HTTP contract grammar and validation rules so build-time
//! endpoint declarations and runtime `OpenAPI`/HTTP registration enforce the
//! exact same constraints without duplicating logic:
//!
//! - [`Method`]: Supported fixed-endpoint HTTP methods (`GET`, `POST`, `PUT`,
//!   `PATCH`, `DELETE`), their `OpenAPI` keys, and query/mutation allowance.
//! - [`binding::resolve`] infers and validates [`Source`] bindings for path, query and body inputs.
//! - [`placeholders`]: Absolute route path-template grammar and `{name}`
//!   extraction.
//! - [`Response`] and [`ResponseBody`]: Declared HTTP status/body outcomes,
//!   headers, and examples, validated by [`validate_responses`] and
//!   [`validate_response_policy`].
//! - [`validate_headers`] and [`vary_fields`]: `OpenAPI` header-object and
//!   `Vary` field-name validation.

pub mod binding;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use http::header;
use serde_json::{Map, Value};

/// Supported fixed-endpoint HTTP methods.
///
/// Applications must implement the replacement (`PUT`), partial-update
/// (`PATCH`), deletion (`DELETE`), and idempotency semantics promised by their
/// selected method. Streaming subscriptions use GET or POST with an explicit stream response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Method {
    /// Read-only operation with all inputs in path/query parameters.
    Get,
    /// Query or mutation with optional JSON body fields.
    Post,
    /// Create or replace a resource through an application-defined idempotent mutation.
    Put,
    /// Partially update a resource through a mutation.
    Patch,
    /// Remove a resource through an application-defined idempotent mutation.
    Delete,
}

impl Method {
    /// HTTP method name used in requests and `Allow` headers.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    /// Lowercase `OpenAPI` Path Item key for this method.
    #[must_use]
    pub const fn openapi_key(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Post => "post",
            Self::Put => "put",
            Self::Patch => "patch",
            Self::Delete => "delete",
        }
    }

    /// Whether this method can execute the given GraphQL operation kind.
    #[must_use]
    pub const fn allows(self, kind: OperationKind) -> bool {
        match kind {
            OperationKind::Query => self.allows_query(),
            OperationKind::Mutation => self.allows_mutation(),
            OperationKind::Subscription => false,
        }
    }

    /// Whether this method can execute a GraphQL query operation.
    #[must_use]
    pub const fn allows_query(self) -> bool {
        matches!(self, Self::Get | Self::Post)
    }

    /// Whether this method can execute a GraphQL mutation operation.
    #[must_use]
    pub const fn allows_mutation(self) -> bool {
        !matches!(self, Self::Get)
    }
}

impl std::fmt::Display for Method {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// GraphQL operation kind checked against an endpoint's HTTP method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationKind {
    /// Read-only query operation.
    Query,
    /// Write mutation operation.
    Mutation,
    /// Streaming subscription operation.
    Subscription,
}

impl OperationKind {
    /// Lowercase GraphQL operation keyword.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Mutation => "mutation",
            Self::Subscription => "subscription",
        }
    }
}

impl std::fmt::Display for OperationKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Reject a registration method that conflicts with an already-declared endpoint method.
///
/// # Errors
/// Returns [`Error::MethodConflict`] when `declared` is present and differs from `requested`.
pub fn check_declared_method(declared: Option<Method>, requested: Method) -> Result<(), Error> {
    if let Some(declared) = declared.filter(|declared| *declared != requested) {
        return Err(Error::MethodConflict {
            declared,
            requested,
        });
    }
    Ok(())
}

/// Validate an endpoint's HTTP method against the GraphQL operation kind and
/// whether variables remain bound to a JSON body.
///
/// # Errors
/// Rejects incompatible operation kinds or body bindings on GET.
pub fn validate_method(method: Method, kind: OperationKind, has_body: bool) -> Result<(), Error> {
    if !method.allows(kind) {
        return Err(Error::MethodOperation { method, kind });
    }
    if method == Method::Get && has_body {
        return Err(Error::GetBody);
    }
    Ok(())
}

/// HTTP input sources supported by fixed-endpoint variable bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// A complete path segment.
    Path,
    /// A scalar or repeated flat array in the query string.
    Query,
    /// One query parameter containing a JSON value.
    QueryJson,
    /// A JSON request body property.
    Body,
    /// The entire JSON request object, bound to one input object variable.
    BodyRoot,
}

impl Source {
    /// External parameter namespace used to detect duplicate binding names.
    #[must_use]
    pub const fn location(self) -> &'static str {
        match self {
            Self::Path => "path",
            Self::Query | Self::QueryJson => "query",
            Self::Body | Self::BodyRoot => "body",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Path => "path",
            Self::Query => "query",
            Self::QueryJson => "query JSON",
            Self::Body => "body",
            Self::BodyRoot => "body root",
        })
    }
}

/// Check body sources after path inference and implicit body bindings.
///
/// # Errors
/// A whole-body binding must be the only variable read from the body.
pub fn validate_body_bindings(sources: impl IntoIterator<Item = Source>) -> Result<(), Error> {
    let mut body = None;
    for source in sources {
        if matches!(source, Source::Body | Source::BodyRoot) {
            if body == Some(Source::BodyRoot) || body.is_some() && source == Source::BodyRoot {
                return Err(Error::BodyRootConflict);
            }
            body = Some(source);
        }
    }
    Ok(())
}

/// Parse and validate `{name}` placeholders from an absolute route path template.
///
/// # Errors
/// Rejects relative paths, query/fragment delimiters, partial-segment or
/// non-ASCII-identifier placeholders, and repeated placeholder names.
pub fn placeholders(path: &str) -> Result<BTreeSet<&str>, Error> {
    if !path.starts_with('/') || path.contains(['?', '#']) {
        return Err(Error::InvalidPathTemplate {
            path: path.to_owned(),
        });
    }
    let mut names = BTreeSet::new();
    for segment in path.split('/') {
        if segment.contains(['{', '}']) {
            let name = segment
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .filter(|s| {
                    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
                .ok_or_else(|| Error::InvalidPathPlaceholder {
                    path: path.to_owned(),
                    segment: segment.to_owned(),
                })?;
            if !names.insert(name) {
                return Err(Error::DuplicatePathPlaceholder {
                    path: path.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
    }
    Ok(names)
}

/// Check that every path placeholder has a binding and every path binding has a placeholder.
///
/// # Errors
/// Reports the names of unbound placeholders and unused path bindings.
pub fn validate_path_bindings<'a>(
    placeholders: &BTreeSet<&str>,
    bindings: impl IntoIterator<Item = &'a str>,
) -> Result<(), Error> {
    let paths: BTreeSet<_> = bindings.into_iter().collect();
    if paths == *placeholders {
        return Ok(());
    }
    Err(Error::PathPlaceholderMismatch {
        unbound: placeholders
            .difference(&paths)
            .map(|name| (*name).into())
            .collect(),
        unused: paths
            .difference(placeholders)
            .map(|name| (*name).into())
            .collect(),
    })
}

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
    /// Conditional GET owns ETag and omits it on the empty null outcome.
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
            Error::GetBody => f.write_str("GET requires path/query bindings"),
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

/// The representation carried by a declared response.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseBody {
    /// The operation's complete data or selected root projection, as JSON.
    Json,
    /// No response content, including for 204 and 304.
    Empty,
    /// A sequence of complete subscription results in the selected format.
    Stream(StreamFormat),
}

/// Wire formats for a sequence of independent, complete subscription results.
///
/// Future formats may include JSON Lines, JSON text sequences, or independent
/// JSON parts in multipart/mixed. Single-document JSON, raw binary streams, and
/// incremental patches have different semantics and are not subscription formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StreamFormat {
    /// SSE `next` events containing JSON data, terminal `problem` Problem Details,
    /// and a `complete` event containing JSON null on normal completion.
    ServerSentEvents,
}

impl StreamFormat {
    /// HTTP representation media type.
    #[must_use]
    pub const fn media_type(self) -> &'static str {
        match self {
            Self::ServerSentEvents => "text/event-stream",
        }
    }
}

/// Validate the method of an explicitly streaming subscription.
/// # Errors
/// Rejects write methods and GET body bindings.
pub fn validate_subscription_method(method: Method, has_body: bool) -> Result<(), Error> {
    if !matches!(method, Method::Get | Method::Post) {
        return Err(Error::MethodOperation {
            method,
            kind: OperationKind::Subscription,
        });
    }
    if method == Method::Get && has_body {
        return Err(Error::GetBody);
    }
    Ok(())
}

/// Validate streaming response semantics shared by build and runtime registration.
/// # Errors
/// Requires subscriptions to have exactly one streaming 200 response, no conditional
/// retrieval or per-event HTTP outcomes, and no required application response headers.
/// Queries and mutations cannot declare subscription response formats.
pub fn validate_streaming(
    kind: OperationKind,
    responses: &[Response],
    conditional_get: bool,
    per_event_http: bool,
) -> Result<(), Error> {
    let streams = responses
        .iter()
        .any(|response| matches!(response.body, ResponseBody::Stream(_)));
    if kind == OperationKind::Subscription {
        if !streams
            || responses.len() != 1
            || responses[0].status != 200
            || conditional_get
            || per_event_http
            || responses[0]
                .headers
                .values()
                .any(|header| header["required"] == true)
        {
            return Err(Error::StreamingPolicy);
        }
    } else if streams {
        return Err(Error::StreamingPolicy);
    }
    Ok(())
}

/// One possible HTTP outcome. Headers and examples belong to this status alone.
#[derive(Clone, Debug)]
pub struct Response {
    /// HTTP status code; validated when installed on an endpoint.
    pub status: u16,
    /// Whether this outcome carries the operation's JSON representation.
    pub body: ResponseBody,
    /// `OpenAPI` response description.
    pub description: String,
    /// `OpenAPI` Header Objects, keyed by case-insensitive HTTP header name.
    /// A header with `required: true` must be present when selecting this response.
    pub headers: Map<String, Value>,
    /// Named `OpenAPI` Example Objects for the JSON body.
    pub examples: Map<String, Value>,
    /// Origin-relative Location template populated from projected response fields.
    pub location: Option<String>,
}

impl Response {
    /// Declare a subscription stream. Only HTTP 200 is supported initially.
    #[must_use]
    pub fn stream(format: StreamFormat) -> Self {
        Self {
            body: ResponseBody::Stream(format),
            description: "Subscription event stream".into(),
            ..Self::json(200)
        }
    }
    /// Declare the operation's JSON representation with this status.
    #[must_use]
    pub fn json(status: u16) -> Self {
        Self {
            status,
            body: ResponseBody::Json,
            description: "Successful operation data".into(),
            headers: Map::new(),
            examples: Map::new(),
            location: None,
        }
    }

    /// Declare an outcome with no body. Execution still completes normally.
    #[must_use]
    pub fn empty(status: u16) -> Self {
        Self {
            body: ResponseBody::Empty,
            description: "No response content".into(),
            ..Self::json(status)
        }
    }

    /// Supply the response's `OpenAPI` description.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Declare a header using an `OpenAPI` Header Object.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, definition: Value) -> Self {
        self.headers.insert(name.into(), definition);
        self
    }

    /// Generate a required Location header from selected fields of the root projection.
    ///
    /// Placeholders occupy whole path segments, for example `/people/{id}`.
    /// Values are percent-encoded as path segments. Fields must be unconditional,
    /// non-null ID, String, Int, Boolean, or enum fields. Validation runs when installing the response.
    /// Rendering also rejects a path that starts with `//` after substitution.
    #[must_use]
    pub fn location(mut self, template: impl Into<String>) -> Self {
        self.location = Some(template.into());
        self.headers
            .retain(|name, _| !name.eq_ignore_ascii_case("location"));
        self.headers.insert(
            "Location".into(),
            serde_json::json!({
                "description": "URI of the resource",
                "required": true,
                "schema": {"type": "string", "format": "uri-reference"}
            }),
        );
        self
    }

    /// Validate the template syntax and return its response-field placeholders.
    ///
    /// # Errors
    /// Rejects streaming/empty responses, network-path references, malformed path
    /// placeholders, and literal characters that are invalid in a URI path.
    pub fn location_fields(&self) -> Result<BTreeSet<&str>, Error> {
        let Some(template) = &self.location else {
            return Ok(BTreeSet::new());
        };
        let invalid = |reason: String| Error::LocationTemplate { reason };
        if self.body != ResponseBody::Json || template.starts_with("//") {
            return Err(invalid(
                "Location requires a JSON response and an origin-relative path template".into(),
            ));
        }
        let names = placeholders(template).map_err(|error| invalid(error.to_string()))?;
        if !self.headers.iter().any(|(name, definition)| {
            name.eq_ignore_ascii_case("location")
                && definition["required"] == true
                && definition["schema"]["type"] == "string"
        }) {
            return Err(invalid(
                "Location template requires a required string Location header".into(),
            ));
        }
        let path = template.replace(['{', '}'], "");
        if path.parse::<http::Uri>().is_err()
            || !path.is_ascii()
            || path
                .bytes()
                .any(|byte| byte <= b' ' || byte == b'\\' || byte == 127)
        {
            return Err(invalid(
                "Location template must contain a valid ASCII URI path".into(),
            ));
        }
        let bytes = template.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'%'
                && !bytes
                    .get(index + 1..index + 3)
                    .is_some_and(|escape| escape.iter().all(u8::is_ascii_hexdigit))
            {
                return Err(invalid(
                    "Location template contains an invalid percent escape".into(),
                ));
            }
        }
        Ok(names)
    }

    /// Add a named `OpenAPI` Example Object for the JSON representation.
    #[must_use]
    pub fn example(mut self, name: impl Into<String>, example: Value) -> Self {
        self.examples.insert(name.into(), example);
        self
    }

    /// Validate the response status, body, and header declarations.
    ///
    /// # Errors
    /// Rejects incompatible statuses/bodies, bodyless examples, or invalid headers.
    pub fn validate(&self) -> Result<(), Error> {
        self.location_fields()?;
        if matches!(self.body, ResponseBody::Stream(_)) && self.status != 200 {
            return Err(Error::StreamingPolicy);
        }
        if !valid_status(self.status, self.body) {
            return Err(Error::ResponseStatus {
                status: self.status,
            });
        }
        if self.body == ResponseBody::Empty && !self.examples.is_empty() {
            return Err(Error::BodylessResponseExamples {
                status: self.status,
            });
        }
        validate_headers(&self.headers, HeaderLocation::Response)
    }

    /// Validate a response attached to a union or interface branch.
    ///
    /// Permits 2xx (except 294) and 4xx statuses; 204 and 205 require an empty body.
    ///
    /// # Errors
    /// Rejects incompatible statuses/bodies, bodyless examples, or invalid headers.
    pub fn validate_branch(&self) -> Result<(), Error> {
        self.location_fields()?;
        if matches!(self.body, ResponseBody::Stream(_)) {
            return Err(Error::StreamingPolicy);
        }
        if !valid_branch_status(self.status, self.body) {
            return Err(Error::ResponseStatus {
                status: self.status,
            });
        }
        if self.body == ResponseBody::Empty && !self.examples.is_empty() {
            return Err(Error::BodylessResponseExamples {
                status: self.status,
            });
        }
        validate_headers(&self.headers, HeaderLocation::Response)
    }

    /// Validate a response emitted when a nullable root projection resolves to `null`
    /// with no execution errors.
    ///
    /// Requires an empty body and a 2xx (except 294) or 4xx HTTP status.
    ///
    /// # Errors
    /// Rejects non-empty bodies, incompatible statuses, bodyless examples, or invalid headers.
    /// Conditional GET owns `ETag` and cannot supply it on this outcome.
    pub fn validate_on_null(&self, conditional_get: bool) -> Result<(), Error> {
        if self.body != ResponseBody::Empty {
            return Err(Error::OnNullRequiresEmptyBody {
                status: self.status,
            });
        }
        self.validate_branch()?;
        if conditional_get
            && self.headers.iter().any(|(name, definition)| {
                name.eq_ignore_ascii_case("etag") && definition["required"] == true
            })
        {
            return Err(Error::OnNullEtagConflict);
        }
        Ok(())
    }
}

/// One concrete GraphQL union or interface member mapped to an HTTP response.
#[derive(Clone, Debug)]
pub struct Branch {
    /// Exact GraphQL concrete object type name (for example `"Person"` or `"PersonExists"`).
    pub type_name: String,
    /// HTTP response emitted when the projected field resolves to this concrete type.
    pub response: Response,
}

impl Branch {
    /// Map a concrete GraphQL object type name to its HTTP response.
    #[must_use]
    pub fn new(type_name: impl Into<String>, response: Response) -> Self {
        Self {
            type_name: type_name.into(),
            response,
        }
    }
}

fn valid_status(status: u16, body: ResponseBody) -> bool {
    ((200..300).contains(&status) && status != 294 || status == 304)
        && (!matches!(status, 204 | 205 | 304) || body == ResponseBody::Empty)
}

fn valid_branch_status(status: u16, body: ResponseBody) -> bool {
    (((200..300).contains(&status) && status != 294) || (400..500).contains(&status))
        && (!matches!(status, 204 | 205) || body == ResponseBody::Empty)
}

struct SharedStatus<'a> {
    body: ResponseBody,
    headers: BTreeMap<String, &'a Value>,
    examples: BTreeMap<&'a str, &'a Value>,
}

/// Validate branch response mappings independently of the GraphQL schema.
///
/// Rejects duplicate type names, invalid branch responses, and conflicting
/// body, header, or example definitions among branches sharing the same HTTP status.
///
/// # Errors
/// Returns a contract error for duplicate branches, invalid responses, or
/// incompatible shared-status definitions.
pub fn validate_branches(branches: &[Branch]) -> Result<(), Error> {
    let mut types = BTreeSet::new();
    let mut by_status: BTreeMap<u16, SharedStatus<'_>> = BTreeMap::new();
    for branch in branches {
        if !types.insert(branch.type_name.as_str()) {
            return Err(Error::DuplicateBranch {
                type_name: branch.type_name.clone(),
            });
        }
        branch.response.validate_branch()?;
        let status = branch.response.status;
        if let Some(shared) = by_status.get_mut(&status) {
            if shared.body != branch.response.body {
                return Err(Error::BranchStatusBodyConflict { status });
            }
            for (name, definition) in &branch.response.headers {
                let key = name.to_ascii_lowercase();
                if let Some(existing) = shared.headers.get(&key) {
                    if *existing != definition {
                        return Err(Error::BranchHeaderConflict {
                            status,
                            name: name.clone(),
                        });
                    }
                } else {
                    shared.headers.insert(key, definition);
                }
            }
            for (name, example) in &branch.response.examples {
                if let Some(existing) = shared.examples.get(name.as_str()) {
                    if *existing != example {
                        return Err(Error::BranchExampleConflict {
                            status,
                            name: name.clone(),
                        });
                    }
                } else {
                    shared.examples.insert(name.as_str(), example);
                }
            }
        } else {
            let headers = branch
                .response
                .headers
                .iter()
                .map(|(name, definition)| (name.to_ascii_lowercase(), definition))
                .collect();
            let examples = branch
                .response
                .examples
                .iter()
                .map(|(name, example)| (name.as_str(), example))
                .collect();
            by_status.insert(
                status,
                SharedStatus {
                    body: branch.response.body,
                    headers,
                    examples,
                },
            );
        }
    }
    Ok(())
}

/// Validate and normalize representation-selection header names.
/// Repeated names collapse case-insensitively; `*` is accepted as a wildcard.
///
/// # Errors
/// Rejects names that are neither `*` nor valid HTTP header names.
pub fn vary_fields<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Result<BTreeSet<String>, Error> {
    names
        .into_iter()
        .map(|name| {
            if name == "*" {
                return Ok("*".into());
            }
            header::HeaderName::from_bytes(name.as_bytes())
                .map(|name| name.as_str().to_owned())
                .map_err(|_| Error::InvalidVaryField {
                    name: name.to_owned(),
                })
        })
        .collect()
}

/// Validate header names and the supported schema-based `OpenAPI` Header Objects.
///
/// # Errors
/// Rejects invalid/duplicate names, reserved headers, or malformed definitions.
pub fn validate_headers(
    headers: &Map<String, Value>,
    location: HeaderLocation,
) -> Result<(), Error> {
    let request = location == HeaderLocation::Request;
    let mut names = BTreeSet::new();
    for (name, definition) in headers {
        let parsed = header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| Error::InvalidHeaderName { name: name.clone() })?;
        if !names.insert(parsed.as_str().to_owned()) {
            return Err(Error::DuplicateHeader { name: name.clone() });
        }
        if parsed == header::CONTENT_TYPE
            || !request && matches!(parsed, header::CONTENT_LENGTH | header::TRANSFER_ENCODING)
            || request
                && matches!(
                    parsed,
                    header::ACCEPT | header::AUTHORIZATION | header::COOKIE
                )
        {
            return Err(Error::ReservedHeader { name: name.clone() });
        }
        let object = definition
            .as_object()
            .ok_or_else(|| Error::HeaderNotObject { name: name.clone() })?;
        if object.contains_key("content")
            || object.contains_key("name")
            || object.contains_key("in")
            || object
                .get("required")
                .is_some_and(|value| !value.is_boolean())
            || !object
                .get("schema")
                .is_some_and(|schema| schema.is_object() || schema.is_boolean())
        {
            return Err(Error::InvalidHeaderDefinition { name: name.clone() });
        }
    }
    Ok(())
}

/// Whether a header declaration describes incoming or outgoing headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderLocation {
    /// Application- or policy-consumed request header.
    Request,
    /// Declared response header.
    Response,
}

/// Validate a nonempty set of unique response alternatives.
///
/// # Errors
/// Rejects empty sets, duplicate statuses, or invalid response declarations.
pub fn validate_responses(responses: &[Response]) -> Result<(), Error> {
    if responses.is_empty() {
        return Err(Error::EmptyResponses);
    }
    let mut statuses = BTreeSet::new();
    for response in responses {
        response.validate()?;
        if !statuses.insert(response.status) {
            return Err(Error::DuplicateResponseStatus {
                status: response.status,
            });
        }
    }
    Ok(())
}

/// Validate the response contract against the chosen HTTP retrieval policy.
///
/// # Errors
/// A manual 304 requires GET and a 200 alternative. Automatic conditional
/// retrieval requires a sole JSON 200 response without a separately
/// declared `If-None-Match` parameter.
pub fn validate_response_policy(
    responses: &[Response],
    request_headers: &Map<String, Value>,
    conditional_get: bool,
    is_get: bool,
) -> Result<(), Error> {
    if responses.iter().any(|response| response.status == 304) {
        if !is_get {
            return Err(Error::NotModifiedRequiresGet);
        }
        if !responses.iter().any(|response| response.status == 200) {
            return Err(Error::NotModifiedRequiresOk);
        }
    }
    if conditional_get
        && (!is_get
            || responses.len() != 1
            || responses[0].status != 200
            || responses[0].body != ResponseBody::Json
            || request_headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("If-None-Match")))
    {
        return Err(Error::ConditionalGetPolicy);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_templates_require_json_and_valid_origin_relative_paths() {
        for template in ["/people/{id}", "/people/{id}/books/{book}", "/fixed"] {
            Response::json(201).location(template).validate().unwrap();
        }
        for template in [
            "people/{id}",
            "//evil.test/{id}",
            "/people/{id}?q=x",
            "/people/{id}#x",
            "/people/prefix-{id}",
            "/people/{id}/{id}",
            "/people/line\r\nbreak",
            "/people/a b",
            "/people/é",
            "/people/\\host",
            "/people/%",
            "/people/%GG",
        ] {
            assert!(
                Response::json(201).location(template).validate().is_err(),
                "{template:?}"
            );
        }
        assert!(
            Response::empty(204)
                .location("/people/{id}")
                .validate()
                .is_err()
        );
        assert!(
            Response::stream(StreamFormat::ServerSentEvents)
                .location("/people/{id}")
                .validate()
                .is_err()
        );
    }

    #[test]
    fn subscription_streams_reject_finite_and_per_event_http_semantics() {
        let stream = Response::stream(StreamFormat::ServerSentEvents);
        validate_streaming(
            OperationKind::Subscription,
            std::slice::from_ref(&stream),
            false,
            false,
        )
        .unwrap();
        for kind in [OperationKind::Query, OperationKind::Mutation] {
            assert!(validate_streaming(kind, std::slice::from_ref(&stream), false, false).is_err());
        }
        for responses in [
            vec![Response::json(200)],
            vec![Response::empty(204)],
            vec![stream.clone(), Response::empty(204)],
        ] {
            assert!(
                validate_streaming(OperationKind::Subscription, &responses, false, false).is_err()
            );
        }
        assert!(
            validate_streaming(
                OperationKind::Subscription,
                std::slice::from_ref(&stream),
                true,
                false
            )
            .is_err()
        );
        assert!(validate_streaming(OperationKind::Subscription, &[stream], false, true).is_err());
        validate_subscription_method(Method::Get, false).unwrap();
        validate_subscription_method(Method::Post, true).unwrap();
        assert!(validate_subscription_method(Method::Get, true).is_err());
        for method in [Method::Put, Method::Patch, Method::Delete] {
            assert!(validate_subscription_method(method, false).is_err());
        }
    }

    #[test]
    fn vary_fields_normalize_names_and_reject_invalid_values() {
        assert_eq!(
            vary_fields(["Accept-Language", "accept-language", "X-Tenant", "*"]).unwrap(),
            BTreeSet::from(["*".into(), "accept-language".into(), "x-tenant".into()])
        );
        for name in ["", "bad name", "Accept, Origin", ":"] {
            assert!(vary_fields([name]).is_err(), "{name:?}");
        }
    }

    #[test]
    fn method_policy_and_names() {
        for (method, upper, lower, query, mutation) in [
            (Method::Get, "GET", "get", true, false),
            (Method::Post, "POST", "post", true, true),
            (Method::Put, "PUT", "put", false, true),
            (Method::Patch, "PATCH", "patch", false, true),
            (Method::Delete, "DELETE", "delete", false, true),
        ] {
            assert_eq!(method.as_str(), upper);
            assert_eq!(method.to_string(), upper);
            assert_eq!(method.openapi_key(), lower);
            assert_eq!(method.allows_query(), query);
            assert_eq!(method.allows_mutation(), mutation);
        }
    }

    #[test]
    fn shared_path_template_grammar() {
        let cases: &[(&str, Option<&[&str]>)] = &[
            ("/", Some(&[])),
            ("/people", Some(&[])),
            ("/people/", Some(&[])),
            ("//people//", Some(&[])),
            ("/people/{id}", Some(&["id"])),
            ("/{parent}/people/{id}/", Some(&["id", "parent"])),
            ("/{id}/{ID}", Some(&["ID", "id"])),
            ("/{_id}/{id2}/{123}", Some(&["123", "_id", "id2"])),
            ("/cafés/{id}", Some(&["id"])),
            ("/literal%7Bid%7D", Some(&[])),
            ("", None),
            ("people", None),
            ("people/{id}", None),
            ("https://example.com/people", None),
            ("/people?", None),
            ("/people?limit=1", None),
            ("/people#", None),
            ("/people#section", None),
            ("/{}", None),
            ("/{id", None),
            ("/id}", None),
            ("/prefix{id}", None),
            ("/{id}suffix", None),
            ("/{id}{other}", None),
            ("/{{id}}", None),
            ("/{id}}", None),
            ("/{id}/{id}", None),
            ("/{id}/people/{id}", None),
            ("/{person-id}", None),
            ("/{person.id}", None),
            ("/{person id}", None),
            ("/{idé}", None),
            ("/{id/other}", None),
            ("/{%69d}", None),
            ("/{id?}", None),
            ("/{id#}", None),
        ];
        for &(path, expected) in cases {
            let actual = placeholders(path).ok();
            let expected = expected.map(|names| names.iter().copied().collect());
            assert_eq!(actual, expected, "path template: {path:?}");
        }
    }

    #[test]
    fn validate_method_checks_conflicts_operation_kinds_and_get_bodies() {
        std::assert_matches!(
            check_declared_method(Some(Method::Patch), Method::Post),
            Err(Error::MethodConflict {
                declared: Method::Patch,
                requested: Method::Post,
            })
        );
        std::assert_matches!(
            validate_method(Method::Put, OperationKind::Query, false),
            Err(Error::MethodOperation {
                method: Method::Put,
                kind: OperationKind::Query,
            })
        );
        std::assert_matches!(
            validate_method(Method::Post, OperationKind::Subscription, false),
            Err(Error::MethodOperation {
                method: Method::Post,
                kind: OperationKind::Subscription,
            })
        );
        std::assert_matches!(
            validate_method(Method::Get, OperationKind::Query, true),
            Err(Error::GetBody)
        );
        check_declared_method(Some(Method::Get), Method::Get).unwrap();
        validate_method(Method::Get, OperationKind::Query, false).unwrap();
    }
}
