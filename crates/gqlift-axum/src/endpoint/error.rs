//! Shared fixed-endpoint error mapping and response metadata.

use std::borrow::Cow;

use axum::{
    extract::rejection::PathRejection,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use gqlift_openapi::{
    EndpointErrorFormat, EndpointErrorPolicy, EndpointProblem, ExecutionError, InputDiagnostic,
};
use serde_json::{Value, json};
use snafu::Snafu;

/// Structured faults in application-owned fixed-route configuration.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum EndpointConfigurationError {
    /// The adapter does not implement the declared stream format.
    #[snafu(display("Unsupported subscription stream format: {format:?}"))]
    UnsupportedStreamFormat {
        /// Format requested by the endpoint, if one was declared.
        format: Option<gqlift_openapi::StreamFormat>,
    },
    /// The endpoint needs an explicit outcome or dynamic required header values.
    #[snafu(display("Use run and respond to select a response and supply its required headers"))]
    ResponseHandler,
    /// The selected route method cannot execute the operation kind.
    #[snafu(display(
        "endpoint_method: {} cannot execute {}",
        display_operation_subject(*method),
        gqlift_openapi::operation_kind(*kind),
    ))]
    Operation {
        /// Method declared by the manual routing helper, if present.
        method: Option<gqlift_openapi::Method>,
        /// GraphQL operation kind.
        kind: gqlift::operation::Kind,
    },
    /// The route conflicts with the declaration or a write endpoint omitted its helper.
    #[snafu(display(
        "endpoint_method_conflict: declared {declared}, route {}",
        display_route_method(*route),
    ))]
    Method {
        /// Method owned by the endpoint declaration.
        declared: gqlift_openapi::Method,
        /// Method supplied by a routing helper, or absence on a raw route.
        route: Option<gqlift_openapi::Method>,
    },
    /// The handler selected an invalid response or omitted a required header.
    #[snafu(display("Endpoint response violates its HTTP contract"))]
    Response {
        /// Response contract diagnostic.
        source: gqlift_openapi::Error,
    },
}

fn display_operation_subject(method: Option<gqlift_openapi::Method>) -> &'static str {
    method.map_or("fixed endpoints", gqlift_openapi::Method::as_str)
}

fn display_route_method(method: Option<gqlift_openapi::Method>) -> &'static str {
    method.map_or("unspecified", gqlift_openapi::Method::as_str)
}

/// Original fixed-endpoint failure, retaining execution diagnostics and causes.
///
/// The default response uses RFC 9457 Problem Details
/// with the appropriate status and no-store. Request policy failures use 403;
/// input validation failures use 422, and malformed requests use 400;
/// application, field, encoding, and projection failures use 500. Applications can
/// match the variants through [`EndpointError::kind`] for custom response bodies.
#[derive(Debug)]
#[non_exhaustive]
pub enum EndpointErrorKind {
    /// The client excluded the streaming representation.
    NotAcceptable,
    /// Application-owned setup or finalization failed, for example a transaction commit.
    Application {
        /// Public error code and message, retaining its private typed cause.
        source: gqlift::ResolverError,
    },
    /// The manual route declaration conflicts with its endpoint or operation.
    Configuration {
        /// Typed private diagnostic; default HTTP bodies hide it.
        source: EndpointConfigurationError,
    },
    /// The HTTP method cannot execute this operation.
    MethodNotAllowed {
        /// Allowed methods for the `Allow` header.
        allow: Cow<'static, str>,
    },
    /// The request contained multiple Host headers.
    DuplicateHost,
    /// Path parameters could not be decoded.
    Path(PathRejection),
    /// The path contains a malformed percent escape.
    PathEncoding,
    /// Query parameters contain malformed percent escapes or invalid UTF-8.
    QueryEncoding,
    /// The request exceeds Axum's configured body limit.
    BodyTooLarge,
    /// The request body could not be read.
    BodyRead(axum::Error),
    /// A nonempty body did not declare `application/json`.
    UnsupportedMediaType,
    /// The body is not valid JSON.
    Json(serde_json::Error),
    /// Strict binding, execution, or encoding failed.
    Execution(ExecutionError),
    /// Configured execution timeout expired and pending work was dropped.
    Timeout,
}

impl EndpointErrorKind {
    fn default_status(&self) -> StatusCode {
        match self {
            Self::MethodNotAllowed { .. } => StatusCode::METHOD_NOT_ALLOWED,
            Self::BodyTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::NotAcceptable => StatusCode::NOT_ACCEPTABLE,
            Self::Execution(ExecutionError::Request { .. }) => StatusCode::FORBIDDEN,
            Self::Execution(ExecutionError::Input { source }) => {
                gqlift_openapi::input_error_status(source.code())
            }
            Self::DuplicateHost
            | Self::Path(_)
            | Self::PathEncoding
            | Self::QueryEncoding
            | Self::BodyRead(_)
            | Self::Json(_) => StatusCode::BAD_REQUEST,
            Self::Application { .. } | Self::Configuration { .. } | Self::Execution(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }
}

impl std::fmt::Display for EndpointErrorKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Application { .. } => f.write_str("Endpoint application failed"),
            Self::NotAcceptable => f.write_str("Accept must allow the streaming representation"),
            Self::Configuration { .. } => f.write_str("Invalid endpoint configuration"),
            Self::MethodNotAllowed { allow } => {
                write!(f, "Endpoint method not allowed; use {allow}")
            }
            Self::DuplicateHost => f.write_str("Multiple Host headers are not allowed"),
            Self::Path(_) => f.write_str("Invalid endpoint path parameters"),
            Self::PathEncoding => {
                f.write_str("Invalid percent encoding in endpoint path parameters")
            }
            Self::QueryEncoding => {
                f.write_str("Invalid percent encoding or UTF-8 in endpoint query parameters")
            }
            Self::BodyTooLarge => f.write_str("Endpoint request body exceeds the configured limit"),
            Self::BodyRead(_) => f.write_str("Endpoint body read failed"),
            Self::UnsupportedMediaType => {
                f.write_str("A nonempty endpoint body requires application/json")
            }
            Self::Json(_) => f.write_str("Invalid endpoint JSON body"),
            Self::Execution(_) => f.write_str("Could not produce the endpoint response"),
            Self::Timeout => f.write_str("Endpoint execution timed out"),
        }
    }
}

impl std::error::Error for EndpointErrorKind {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Application { source } => Some(source),
            Self::Configuration { source } => Some(source),
            Self::Path(source) => Some(source),
            Self::BodyRead(source) => Some(source),
            Self::Json(source) => Some(source),
            Self::Execution(source) => Some(source),
            _ => None,
        }
    }
}

/// A failure retaining its selected problem definition and original diagnostic.
///
/// The route policy selects the RFC 9457 problem or status-only representation.
/// Inspect `kind()` for custom conversion and `problem()` for its public definition.
/// Responses use no-store, preserve `Allow` for method errors, and log 5xx failures.
#[derive(Debug)]
pub struct EndpointError {
    kind: EndpointErrorKind,
    problem: EndpointProblem,
    format: EndpointErrorFormat,
    input: Option<Box<InputDiagnostic>>,
}

impl EndpointError {
    /// Build an endpoint error by selecting a problem from `policy` while retaining `kind`.
    #[must_use]
    pub fn from_policy(policy: &EndpointErrorPolicy, kind: EndpointErrorKind) -> Self {
        let input = match &kind {
            EndpointErrorKind::Json(source) => Some(Box::new(InputDiagnostic {
                code: "invalid_json",
                detail: format!("Request body must contain valid JSON: {source}."),
                path: vec![gqlift::PathSegment::Field("body")],
            })),
            _ => None,
        };
        let selected = match &kind {
            EndpointErrorKind::Application { source }
            | EndpointErrorKind::Execution(ExecutionError::Request { source }) => {
                policy.select_resolver_error(source)
            }
            EndpointErrorKind::Execution(ExecutionError::Fields { errors }) => {
                policy.select_field_errors(errors)
            }
            _ => None,
        };
        let problem = selected
            .cloned()
            .unwrap_or_else(|| EndpointProblem::default_for(kind.default_status()));
        Self {
            kind,
            problem,
            format: policy.format(),
            input,
        }
    }

    pub(super) fn from_endpoint<O: gqlift::contract::OperationType>(
        policy: &EndpointErrorPolicy,
        endpoint: &gqlift_openapi::Endpoint<O>,
        kind: EndpointErrorKind,
    ) -> Self {
        let input = match &kind {
            EndpointErrorKind::Execution(ExecutionError::Input { source }) => {
                Some(Box::new(endpoint.input_diagnostic(source)))
            }
            _ => None,
        };
        let mut error = Self::from_policy(policy, kind);
        if input.is_some() {
            error.input = input;
        }
        error
    }

    /// Selected HTTP status, also used in the problem body.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.problem.status()
    }

    /// Selected reusable problem definition.
    #[must_use]
    pub fn problem(&self) -> &EndpointProblem {
        &self.problem
    }

    /// Inspect the original failure, including every GraphQL field error.
    #[must_use]
    pub fn kind(&self) -> &EndpointErrorKind {
        &self.kind
    }

    /// Take the diagnostic for application-specific response conversion.
    #[must_use]
    pub fn into_kind(self) -> EndpointErrorKind {
        self.kind
    }

    pub(super) fn body(&self) -> Value {
        let mut body = self.problem.body();
        if self.problem.includes_errors() {
            let errors = if let Some(input) = &self.input {
                if body.get("detail").is_none() {
                    body["detail"] = json!(input.detail);
                }
                vec![public_error(
                    &input.detail,
                    Some(input.code),
                    Some(&input.path),
                )]
            } else {
                match &self.kind {
                    EndpointErrorKind::Execution(ExecutionError::Fields { errors }) => errors
                        .iter()
                        .map(|error| {
                            public_error(error.message(), error.error.code(), Some(&error.path))
                        })
                        .collect(),
                    EndpointErrorKind::Application { source }
                    | EndpointErrorKind::Execution(ExecutionError::Request { source }) => {
                        vec![public_error(source.message(), source.code(), None)]
                    }
                    EndpointErrorKind::Execution(ExecutionError::Input { source }) => {
                        vec![public_error(
                            &source.message(),
                            Some(source.code()),
                            Some(source.path()),
                        )]
                    }
                    _ => Vec::new(),
                }
            };
            if !errors.is_empty() {
                body["errors"] = Value::Array(errors);
            }
        }
        body
    }
}

fn public_error(detail: &str, code: Option<&str>, path: Option<&[gqlift::PathSegment]>) -> Value {
    let mut value = json!({"detail":detail});
    if let Some(code) = code {
        value["code"] = json!(code);
    }
    if let Some(path) = path {
        value["path"] = json!(path);
    }
    value
}

/// Convenience constructor for building an [`EndpointError`] from an [`EndpointErrorPolicy`].
pub trait EndpointErrorPolicyExt {
    /// Build an [`EndpointError`] using this policy's status selection and error body format.
    fn error(&self, kind: EndpointErrorKind) -> EndpointError;
}

impl EndpointErrorPolicyExt for EndpointErrorPolicy {
    fn error(&self, kind: EndpointErrorKind) -> EndpointError {
        EndpointError::from_policy(self, kind)
    }
}

impl From<EndpointErrorKind> for EndpointError {
    fn from(kind: EndpointErrorKind) -> Self {
        Self::from_policy(&EndpointErrorPolicy::default(), kind)
    }
}
impl std::fmt::Display for EndpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HTTP {}", self.status())?;
        // A batch has no single source for the individual field diagnostics.
        if let EndpointErrorKind::Execution(ExecutionError::Fields { errors }) = &self.kind {
            for error in errors {
                write!(f, "; {:?}: {}", error.path, error.error)?;
            }
        }
        Ok(())
    }
}
impl std::error::Error for EndpointError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.kind)
    }
}
impl IntoResponse for EndpointError {
    fn into_response(self) -> Response {
        let status = self.status();
        if status.is_server_error() {
            tracing::error!(status = status.as_u16(), error = %self, details = ?self, "Fixed endpoint request failed");
        }
        let mut response = match self.format {
            EndpointErrorFormat::StatusOnly => {
                (status, [(header::CACHE_CONTROL, "no-store")]).into_response()
            }
            // EndpointErrorFormat is #[non_exhaustive] in gqlift-openapi; any future
            // format variant defaults to RFC 9457 Problem Details until handled explicitly.
            _ => (
                status,
                [
                    (header::CONTENT_TYPE, "application/problem+json"),
                    (header::CACHE_CONTROL, "no-store"),
                ],
                self.body().to_string(),
            )
                .into_response(),
        };
        if let EndpointErrorKind::MethodNotAllowed { allow } = self.kind {
            let value = axum::http::HeaderValue::from_str(&allow);
            debug_assert!(
                value.is_ok(),
                "Invalid application-supplied Allow header: {allow:?}"
            );
            if let Ok(value) = value {
                response.headers_mut().insert(header::ALLOW, value);
            }
        }
        response
    }
}
