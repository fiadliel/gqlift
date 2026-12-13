//! Reusable HTTP problem definitions, error-matching policies, and RFC 9457 wire schemas.

mod documentation;
mod negotiation;
#[cfg(test)]
mod tests;

use std::{cell::Cell, collections::BTreeMap, sync::Arc};

use http::StatusCode;
use serde_json::{Map, Value, json};

use crate::{Document, Error};

/// Fixed-endpoint error representation, shared by runtime and documentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum EndpointErrorFormat {
    /// RFC 9457 JSON with `application/problem+json` (the default).
    #[default]
    ProblemDetails,
    /// HTTP status and headers with an empty body and no content type.
    StatusOnly,
}

/// Which public GraphQL diagnostics appear in a problem's `errors` extension.
/// Private backend causes are never serialized by any option.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum EndpointErrorDetails {
    /// Emit only the problem definition's public fields.
    None,
    /// Include public messages, codes, and paths on 4xx responses (the default).
    #[default]
    ClientErrors,
    /// Include public messages, codes, and paths on both 4xx and 5xx responses.
    Public,
}

/// Invalid problem definition or matching-policy configuration.
#[derive(Debug)]
pub struct EndpointPolicyError(String);

impl EndpointPolicyError {
    fn new(message: String) -> Self {
        Self(message)
    }
}

impl std::fmt::Display for EndpointPolicyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for EndpointPolicyError {}

/// An immutable error definition shared by matching rules, RFC 9457 responses,
/// and `OpenAPI` schemas. Clones share the definition.
///
/// ```
/// use gqlift_openapi::{EndpointErrorPolicy, EndpointProblem};
/// use http::StatusCode;
///
/// let missing = EndpointProblem::builder()
///     .status(StatusCode::NOT_FOUND)
///     .type_uri("https://example.com/problems/person-not-found")
///     .title("Person not found")
///     .detail("The person does not exist or is inaccessible.")
///     .build()?;
/// let policy = EndpointErrorPolicy::builder()
///     .resolver_error("missing_record", missing)
///     .build()?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndpointProblem(Arc<Definition>);

#[derive(Debug, PartialEq, Eq)]
struct Definition {
    status: StatusCode,
    type_uri: String,
    title: String,
    detail: Option<String>,
    errors: EndpointErrorDetails,
}

#[bon::bon]
impl EndpointProblem {
    /// Define a public HTTP problem. Defaults use `about:blank`, the HTTP reason
    /// phrase, and public diagnostics on client errors. A custom `type_uri` must
    /// be an absolute URI; validation preserves the configured string exactly.
    /// `about:blank` requires the standard HTTP reason phrase as its title.
    ///
    /// # Errors
    /// Rejects non-error statuses, invalid type URIs, empty titles, and custom
    /// titles paired with `about:blank` (including an omitted `type_uri`).
    #[builder]
    pub fn builder(
        status: StatusCode,
        #[builder(into)] type_uri: Option<String>,
        #[builder(into)] title: Option<String>,
        #[builder(into)] detail: Option<String>,
        #[builder(default)] errors: EndpointErrorDetails,
    ) -> Result<Self, EndpointPolicyError> {
        if !(status.is_client_error() || status.is_server_error()) {
            return Err(EndpointPolicyError::new(format!(
                "Endpoint problems require a 4xx/5xx status, got {status}"
            )));
        }
        let type_uri = type_uri.unwrap_or_else(|| "about:blank".to_owned());
        // URL parsing is forgiving. Reject repaired syntax before retaining the
        // original URI; embedded credentials alone are valid URI syntax.
        let valid = Cell::new(type_uri.is_ascii());
        let parsed = url::Url::options()
            .syntax_violation_callback(Some(&|violation| {
                if !matches!(violation, url::SyntaxViolation::EmbeddedCredentials) {
                    valid.set(false);
                }
            }))
            .parse(&type_uri)
            .map_err(|error| {
                EndpointPolicyError::new(format!(
                    "Invalid absolute problem type URI {type_uri:?}: {error}"
                ))
            })?;
        if !valid.get() {
            return Err(EndpointPolicyError::new(format!(
                "Invalid absolute problem type URI {type_uri:?}; use valid ASCII URI syntax and percent-encode other characters"
            )));
        }
        let title = title.unwrap_or_else(|| reason(status).to_owned());
        if title.is_empty() {
            return Err(EndpointPolicyError::new(
                "Endpoint problem titles must not be empty".into(),
            ));
        }
        if parsed.as_str() == "about:blank" && title != reason(status) {
            return Err(EndpointPolicyError::new(
                "Custom problem titles require a type URI other than about:blank".into(),
            ));
        }
        Ok(Self(Arc::new(Definition {
            status,
            type_uri,
            title,
            detail,
            errors,
        })))
    }

    /// Standard `about:blank` problem for an HTTP status code.
    #[must_use]
    pub fn default_for(status: StatusCode) -> Self {
        Self(Arc::new(Definition {
            status,
            type_uri: "about:blank".into(),
            title: reason(status).into(),
            detail: None,
            errors: EndpointErrorDetails::default(),
        }))
    }

    /// The HTTP response status, also emitted in the problem body.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.0.status
    }

    /// Absolute URI identifying this problem type, exactly as configured.
    #[must_use]
    pub fn type_uri(&self) -> &str {
        &self.0.type_uri
    }

    /// Stable public summary of this problem type.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.0.title
    }

    /// Application-supplied public explanation, if configured.
    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        self.0.detail.as_deref()
    }

    /// Whether this problem includes public GraphQL diagnostics in its `errors` array.
    #[must_use]
    pub fn includes_errors(&self) -> bool {
        match self.0.errors {
            EndpointErrorDetails::None => false,
            EndpointErrorDetails::ClientErrors => self.status().is_client_error(),
            EndpointErrorDetails::Public => true,
        }
    }

    /// Base RFC 9457 JSON object for this problem without runtime `errors` entries.
    #[must_use]
    pub fn body(&self) -> Value {
        let mut body =
            json!({"type":self.type_uri(), "title":self.title(), "status":self.status().as_u16()});
        if let Some(detail) = self.detail() {
            body["detail"] = json!(detail);
        }
        body
    }

    /// JSON Schema for this problem, optionally narrowing `errors[].code` to a known set.
    #[must_use]
    pub fn schema_with_codes(&self, codes: Option<&[&str]>) -> Value {
        let mut required = vec!["type", "title", "status"];
        if self.detail().is_some() {
            required.push("detail");
        }
        let mut schema = json!({
            "type":"object", "required":required,
            "properties": {
                "type":{"type":"string", "format":"uri", "const":self.type_uri()},
                "title":{"type":"string", "const":self.title()},
                "status":{"type":"integer", "const":self.status().as_u16()},
                "instance":{"type":"string", "format":"uri-reference"},
                "detail":{"type":"string"},
            },
            "additionalProperties":true,
        });
        if let Some(detail) = self.detail() {
            schema["properties"]["detail"] = json!({"type":"string", "const":detail});
        }
        if self.includes_errors() {
            let code_schema = match codes {
                Some(codes) if !codes.is_empty() => json!({"type":"string", "enum":codes}),
                _ => json!({"type":"string"}),
            };
            schema["properties"]["errors"] = json!({"type":"array", "minItems":1, "items":{
                "type":"object", "required":["detail"],
                "properties":{
                    "detail":{"type":"string"},
                    "code":code_schema,
                    "path":{"type":"array", "items":{"oneOf":[{"type":"string"}, {"type":"integer", "minimum":0}]}},
                },
                "additionalProperties":true,
            }});
        }
        schema
    }
}

/// Standard HTTP reason phrase fallback used for default problem titles and descriptions.
#[must_use]
pub fn reason(status: StatusCode) -> &'static str {
    status.canonical_reason().unwrap_or("Endpoint failure")
}

/// Possible transport-level error statuses. Routers select the applicable defaults
/// from the endpoint contract and route options.
pub const DEFAULT_ERROR_STATUSES: [StatusCode; 7] = [
    StatusCode::BAD_REQUEST,
    StatusCode::FORBIDDEN,
    StatusCode::PAYLOAD_TOO_LARGE,
    StatusCode::UNSUPPORTED_MEDIA_TYPE,
    StatusCode::UNPROCESSABLE_ENTITY,
    StatusCode::INTERNAL_SERVER_ERROR,
    StatusCode::GATEWAY_TIMEOUT,
];

/// Transport-level error statuses that can occur after HTTP 200 in a stream `problem` event.
pub const STREAM_ERROR_STATUSES: [StatusCode; 2] =
    [StatusCode::FORBIDDEN, StatusCode::INTERNAL_SERVER_ERROR];

/// Select reusable problems by resolver/application code or a complete field-error batch.
/// The same definitions generate runtime RFC 9457 responses and `OpenAPI` schemas.
///
/// Matching rules run in registration order, before code mappings. Without a
/// matching rule, all field errors must map to an identical problem; mixed or
/// unmapped failures fall back to 500.
///
/// ```
/// use gqlift_openapi::{Document, EndpointErrorPolicy, EndpointProblem};
/// use http::StatusCode;
///
/// let invalid = EndpointProblem::builder()
///     .status(StatusCode::UNPROCESSABLE_ENTITY)
///     .type_uri("https://example.com/problems/invalid-fields")
///     .title("Some fields are invalid")
///     .build()?;
/// let policy = EndpointErrorPolicy::builder()
///     .resolver_errors(["invalid_name", "invalid_email"], invalid)
///     .build()?;
/// let mut document = Document::new("People", "1");
/// let responses = policy.responses(&mut document).call()?;
/// assert!(responses.contains_key("422"));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct EndpointErrorPolicy {
    resolver_errors: Option<Arc<BTreeMap<String, EndpointProblem>>>,
    rules: Option<Arc<[ErrorMatch]>>,
    format: EndpointErrorFormat,
}

type ErrorMatcher = dyn Fn(&[gqlift::FieldError]) -> bool + Send + Sync;

struct ErrorMatch {
    problem: EndpointProblem,
    matches: Arc<ErrorMatcher>,
}

impl std::fmt::Debug for ErrorMatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ErrorMatch")
            .field("problem", &self.problem)
            .finish_non_exhaustive()
    }
}

#[bon::bon]
impl EndpointErrorPolicy {
    /// Build matching rules and choose the response format. Defaults use RFC 9457.
    /// Repeated resolver codes replace their previous mapping.
    ///
    /// # Errors
    /// Rejects empty resolver codes. Problems are validated when defined.
    #[builder]
    pub fn builder(
        #[builder(field)] resolver_errors: BTreeMap<String, EndpointProblem>,
        #[builder(field)] rules: Vec<ErrorMatch>,
        #[builder(default)] format: EndpointErrorFormat,
    ) -> Result<Self, EndpointPolicyError> {
        if resolver_errors.keys().any(String::is_empty) {
            return Err(EndpointPolicyError::new(
                "Endpoint resolver codes must not be empty".into(),
            ));
        }
        Ok(Self {
            resolver_errors: (!resolver_errors.is_empty()).then(|| Arc::new(resolver_errors)),
            rules: (!rules.is_empty()).then(|| Arc::from(rules)),
            format,
        })
    }

    /// Configured wire error representation.
    #[must_use]
    pub fn format(&self) -> EndpointErrorFormat {
        self.format
    }

    /// Look up the problem mapped to a resolver error code.
    #[must_use]
    pub fn problem_for_code(&self, code: &str) -> Option<&EndpointProblem> {
        self.resolver_errors.as_ref()?.get(code)
    }

    /// Select a configured problem for a single application or request resolver error.
    #[must_use]
    pub fn select_resolver_error(&self, error: &gqlift::ResolverError) -> Option<&EndpointProblem> {
        self.problem_for_code(error.code()?)
    }

    /// Select a configured problem for a completed GraphQL field-error batch.
    #[must_use]
    pub fn select_field_errors(&self, errors: &[gqlift::FieldError]) -> Option<&EndpointProblem> {
        self.rules
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|rule| (rule.matches)(errors))
            .map(|rule| &rule.problem)
            .or_else(|| {
                errors
                    .first()
                    .and_then(|first| self.select_resolver_error(&first.error))
                    .filter(|problem| {
                        errors
                            .iter()
                            .all(|error| self.select_resolver_error(&error.error) == Some(*problem))
                    })
            })
    }

    /// Register the policy's error schemas and reusable response components.
    ///
    /// Includes `default_statuses` and all configured problems,
    /// grouped by HTTP status code. Status-only responses have no documented
    /// body. You can register the same definitions more than once.
    ///
    /// Response components use the name `EndpointError{code}` in
    /// `components/responses`. Each returned entry references a component with
    /// `$ref`. For Problem Details responses, the method also registers a schema
    /// with the same name in `components/schemas`.
    ///
    /// If multiple policies share a document, their definitions must match for
    /// each shared status code. To document different problems for the same
    /// status code, combine them in one policy.
    /// Schema components retain the policy's full definition for each included
    /// status so routes with different defaults can share the same components.
    ///
    /// `default_statuses` must be a subset of [`DEFAULT_ERROR_STATUSES`]. It
    /// defaults to the full set when no route configuration is available.
    /// Use `codes` to include only the statuses mapped from those registered
    /// resolver codes, in addition to `default_statuses`. Without `codes`, all
    /// configured resolver problems and batch rules are included.
    ///
    /// # Errors
    /// Returns [`Error::UnknownErrorCode`] if a code is not registered, or an
    /// error if a default status is unsupported or a component conflicts with
    /// an existing definition.
    #[builder]
    pub fn responses(
        &self,
        #[builder(start_fn)] document: &mut Document,
        #[builder(default = &DEFAULT_ERROR_STATUSES)] default_statuses: &[StatusCode],
        codes: Option<&[&str]>,
    ) -> Result<Map<String, Value>, Error> {
        self.register_responses(document, default_statuses, codes)
    }
}

impl<S: endpoint_error_policy_builder::State> EndpointErrorPolicyBuilder<S> {
    /// Map a resolver or application error code to a reusable problem definition.
    pub fn resolver_error(mut self, code: impl Into<String>, problem: EndpointProblem) -> Self {
        self.resolver_errors.insert(code.into(), problem);
        self
    }

    /// Map multiple resolver or application error codes to one shared problem definition.
    ///
    /// All mapped codes share the same problem, so field-error batches containing any
    /// mix of these codes select it automatically without a custom `match_errors` rule.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "Match resolver_error's owned problem argument; EndpointProblem is Arc-backed."
    )]
    pub fn resolver_errors<I, C>(mut self, codes: I, problem: EndpointProblem) -> Self
    where
        I: IntoIterator<Item = C>,
        C: Into<String>,
    {
        for code in codes {
            self.resolver_errors.insert(code.into(), problem.clone());
        }
        self
    }

    /// Select a problem when a predicate matches the complete GraphQL field-error list.
    /// Rules run in registration order before code mappings, including mixed failures.
    pub fn match_errors(
        mut self,
        problem: EndpointProblem,
        matches: impl Fn(&[gqlift::FieldError]) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.rules.push(ErrorMatch {
            problem,
            matches: Arc::new(matches),
        });
        self
    }
}
