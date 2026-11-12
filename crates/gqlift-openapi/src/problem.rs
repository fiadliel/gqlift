//! Reusable HTTP problem definitions, error-matching policies, and RFC 9457 wire schemas.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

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
        if let Some(status) = default_statuses
            .iter()
            .find(|status| !DEFAULT_ERROR_STATUSES.contains(status))
        {
            return Err(Error::message(format!(
                "Unsupported default endpoint error status: {status}"
            )));
        }
        let mut allowed: BTreeSet<StatusCode> = default_statuses.iter().copied().collect();
        if let Some(codes) = codes {
            for &code in codes {
                let problem =
                    self.problem_for_code(code)
                        .ok_or_else(|| Error::UnknownErrorCode {
                            code: code.to_owned(),
                        })?;
                allowed.insert(problem.status());
            }
        } else {
            if let Some(problems) = &self.resolver_errors {
                allowed.extend(problems.values().map(EndpointProblem::status));
            }
            if let Some(rules) = &self.rules {
                allowed.extend(rules.iter().map(|rule| rule.problem.status()));
            }
        }
        self.responses_for_statuses(document, &allowed)
    }

    /// Register a reusable `EndpointStreamProblem` component for terminal in-stream
    /// Problem Details and return its `$ref` schema.
    ///
    /// Includes only post-setup statuses (`STREAM_ERROR_STATUSES`), mapped resolver
    /// codes, and batch rules. Always describes JSON Problem Details, even when
    /// HTTP errors use status-only formatting.
    ///
    /// # Errors
    /// Returns a schema-component conflict from document registration.
    pub fn stream_problem_schema(&self, document: &mut Document) -> Result<Value, Error> {
        let name = "EndpointStreamProblem";
        let schema = json!({
            "anyOf": self
                .problem_schemas(&STREAM_ERROR_STATUSES, None)
                .into_values()
                .collect::<Vec<_>>()
        });
        document.component(name, schema)?;
        Ok(json!({ "$ref": format!("#/components/schemas/{name}") }))
    }

    /// Register a named component for terminal in-stream Problem Details, scoped to
    /// post-setup defaults (`STREAM_ERROR_STATUSES`), batch rules, and the given
    /// registered resolver error codes, and return its `$ref` schema.
    ///
    /// # Errors
    /// Returns [`Error::UnknownErrorCode`] if any code is not registered, or a
    /// schema-component conflict from document registration.
    pub fn stream_problem_schema_for<'a>(
        &self,
        document: &mut Document,
        component_name: &str,
        codes: impl IntoIterator<Item = &'a str>,
    ) -> Result<Value, Error> {
        let mut allowed = BTreeSet::new();
        for code in codes {
            if self.problem_for_code(code).is_none() {
                return Err(Error::UnknownErrorCode {
                    code: code.to_owned(),
                });
            }
            allowed.insert(code);
        }
        let schema = json!({
            "anyOf": self
                .problem_schemas(&STREAM_ERROR_STATUSES, Some(&allowed))
                .into_values()
                .collect::<Vec<_>>()
        });
        document.component(component_name, schema)?;
        Ok(json!({ "$ref": format!("#/components/schemas/{component_name}") }))
    }

    /// Document HTTP 406 responses for streaming content negotiation.
    ///
    /// Uses `EndpointNotAcceptable` for negotiation failures so they can coexist
    /// with custom `EndpointError406` definitions on routes without streaming.
    /// For Problem Details responses, combines the negotiation failure schema
    /// with any existing 406 schema that does not already include it.
    /// References must point directly to registered response objects in
    /// `components/responses`. Combined responses preserve the original
    /// metadata and use the name `{component_name}NotAcceptable`.
    ///
    /// # Errors
    /// Returns an error if the existing response is not an object, a reference
    /// is unresolved or unsupported, or a component conflicts with an existing
    /// definition.
    pub fn include_not_acceptable(
        &self,
        document: &mut Document,
        responses: &mut Map<String, Value>,
    ) -> Result<(), Error> {
        let Some(existing_entry) = responses.get("406") else {
            let name = "EndpointNotAcceptable";
            let mut response = json!({"description": reason(StatusCode::NOT_ACCEPTABLE)});
            if self.format == EndpointErrorFormat::ProblemDetails {
                let default_problem = EndpointProblem::default_for(StatusCode::NOT_ACCEPTABLE);
                document.component(name, default_problem.schema_with_codes(None))?;
                response["content"] = json!({
                    "application/problem+json": {
                        "schema": { "$ref": format!("#/components/schemas/{name}") }
                    }
                });
            }
            document.response_component(name, response)?;
            responses.insert(
                "406".to_owned(),
                json!({ "$ref": format!("#/components/responses/{name}") }),
            );
            return Ok(());
        };

        let (ref_name, mut response) = resolve_406_response(document, existing_entry)?;
        if self.format != EndpointErrorFormat::ProblemDetails {
            return Ok(());
        }

        let schema_name = "EndpointNotAcceptable";
        let default_schema =
            EndpointProblem::default_for(StatusCode::NOT_ACCEPTABLE).schema_with_codes(None);
        let reference = json!({"$ref": format!("#/components/schemas/{schema_name}")});
        let existing_schema = problem_json_schema(&response)
            .cloned()
            .unwrap_or(Value::Null);
        if existing_schema == default_schema
            || existing_schema == reference
            || existing_schema["anyOf"]
                .as_array()
                .is_some_and(|schemas| schemas.contains(&reference))
        {
            return Ok(());
        }

        document.component(schema_name, default_schema)?;
        let combined_schema = if existing_schema.is_null() {
            reference
        } else {
            json!({"anyOf": [existing_schema, reference]})
        };
        response["content"]["application/problem+json"]["schema"] = combined_schema;

        if let Some(ref_name) = ref_name {
            if let Some(description) = existing_entry.get("description") {
                response["description"] = description.clone();
            }
            let response_name = format!("{ref_name}NotAcceptable");
            document.response_component(&response_name, response)?;
            responses.insert(
                "406".to_owned(),
                json!({ "$ref": format!("#/components/responses/{response_name}") }),
            );
        } else {
            responses.insert("406".to_owned(), response);
        }
        Ok(())
    }

    fn problem_schemas<'a>(
        &'a self,
        default_statuses: &[StatusCode],
        allowed_codes: Option<&BTreeSet<&str>>,
    ) -> BTreeMap<StatusCode, Value> {
        struct Entry<'a> {
            problem: EndpointProblem,
            codes: BTreeSet<&'a str>,
            open_ended: bool,
        }

        let mut problems: BTreeMap<StatusCode, Vec<Entry<'a>>> = BTreeMap::new();
        let mut add = |problem: EndpointProblem, code: Option<&'a str>, open_ended: bool| {
            let definitions = problems.entry(problem.status()).or_default();
            if let Some(existing) = definitions
                .iter_mut()
                .find(|entry| entry.problem == problem)
            {
                if let Some(code) = code {
                    existing.codes.insert(code);
                }
                existing.open_ended |= open_ended;
            } else {
                let mut codes = BTreeSet::new();
                if let Some(code) = code {
                    codes.insert(code);
                }
                definitions.push(Entry {
                    problem,
                    codes,
                    open_ended,
                });
            }
        };

        for &status in default_statuses {
            let problem = EndpointProblem::default_for(status);
            if matches!(
                status,
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
            ) {
                for code in crate::INPUT_ERROR_CODES
                    .iter()
                    .copied()
                    .filter(|code| crate::input_error_status(code) == status)
                {
                    add(problem.clone(), Some(code), true);
                }
            } else {
                add(problem, None, true);
            }
        }
        if let Some(map) = &self.resolver_errors {
            for (code, problem) in map.iter() {
                if allowed_codes.is_none_or(|allowed| allowed.contains(code.as_str())) {
                    add(problem.clone(), Some(code.as_str()), false);
                }
            }
        }
        if let Some(rules) = &self.rules {
            for rule in rules.iter() {
                add(rule.problem.clone(), None, true);
            }
        }

        problems
            .into_iter()
            .map(|(status, definitions)| {
                let schemas: Vec<_> = definitions
                    .iter()
                    .map(|entry| {
                        let codes: Vec<&str> = entry.codes.iter().copied().collect();
                        let mut schema = entry.problem.schema_with_codes(Some(&codes));
                        if entry.open_ended && !codes.is_empty() && entry.problem.includes_errors() {
                            let code = &mut schema["properties"]["errors"]["items"]["properties"]["code"];
                            *code = json!({"anyOf":[code.take(), {
                                "type":"string", "description":"Custom validation or resolver error code."
                            }]});
                        }
                        schema
                    })
                    .collect();
                let schema = if let [schema] = schemas.as_slice() {
                    schema.clone()
                } else {
                    json!({"anyOf":schemas})
                };
                (status, schema)
            })
            .collect()
    }

    fn responses_for_statuses(
        &self,
        document: &mut Document,
        allowed: &BTreeSet<StatusCode>,
    ) -> Result<Map<String, Value>, Error> {
        self.problem_schemas(&DEFAULT_ERROR_STATUSES, None)
            .into_iter()
            .filter(|(status, _)| allowed.contains(status))
            .map(|(status, schema)| {
                let code = status.as_u16();
                let name = format!("EndpointError{code}");
                let mut response = json!({"description": reason(status)});
                if self.format == EndpointErrorFormat::ProblemDetails {
                    document.component(&name, schema)?;
                    response["content"] = json!({
                        "application/problem+json": {
                            "schema": { "$ref": format!("#/components/schemas/{name}") }
                        }
                    });
                }
                document.response_component(&name, response)?;
                Ok((
                    code.to_string(),
                    json!({ "$ref": format!("#/components/responses/{name}") }),
                ))
            })
            .collect()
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

fn resolve_406_response<'a>(
    document: &Document,
    entry: &'a Value,
) -> Result<(Option<&'a str>, Value), Error> {
    if !entry.is_object() {
        return Err(Error::message("HTTP 406 responses must be objects".into()));
    }
    let Some(reference) = entry.get("$ref") else {
        return Ok((None, entry.clone()));
    };
    let reference = reference
        .as_str()
        .ok_or_else(|| Error::message("HTTP 406 response references must be strings".into()))?;
    let name = reference
        .strip_prefix("#/components/responses/")
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            Error::message(format!(
                "Unsupported HTTP 406 response reference: {reference}; use a registered response component"
            ))
        })?;
    let response = document.response_component_value(name).ok_or_else(|| {
        Error::message(format!(
            "Unresolved response component reference: {reference}"
        ))
    })?;
    if response.get("$ref").is_some() {
        return Err(Error::message(format!(
            "HTTP 406 response references must target a response object directly: {name}"
        )));
    }
    Ok((Some(name), response.clone()))
}

fn problem_json_schema(response: &Value) -> Option<&Value> {
    response
        .get("content")?
        .get("application/problem+json")?
        .get("schema")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_406_responses_preserve_metadata_and_use_distinct_names() {
        let mut document = Document::new("Custom responses", "1");
        let policy = EndpointErrorPolicy::builder()
            .resolver_error(
                "other_406",
                EndpointProblem::default_for(StatusCode::NOT_ACCEPTABLE),
            )
            .build()
            .unwrap();
        for name in ["First406", "Second406"] {
            let custom_schema = json!({"type": "object", "title": name});
            let original = json!({
                "description": format!("Custom response for {name}"),
                "headers": {"X-Reason": {"schema": {"type": "string"}}},
                "content": {
                    "application/problem+json": {
                        "schema": custom_schema,
                        "example": {"detail": "Custom failure"}
                    },
                    "text/plain": {"schema": {"type": "string"}}
                },
                "x-custom": {"keep": true}
            });
            document.response_component(name, original.clone()).unwrap();
            let mut responses = Map::from_iter([(
                "406".into(),
                json!({"$ref": format!("#/components/responses/{name}")}),
            )]);
            if name == "Second406" {
                responses["406"]["description"] = json!("Description from the reference");
            }
            policy
                .include_not_acceptable(&mut document, &mut responses)
                .unwrap();
            let combined_name = format!("{name}NotAcceptable");
            assert_eq!(
                responses["406"],
                json!({"$ref": format!("#/components/responses/{combined_name}")})
            );
            let spec = document.clone().into_json().unwrap();
            let combined = &spec["components"]["responses"][&combined_name];
            assert_eq!(spec["components"]["responses"][name], original);
            assert_eq!(combined["headers"], original["headers"]);
            assert_eq!(
                combined["content"]["text/plain"],
                original["content"]["text/plain"]
            );
            assert_eq!(combined["x-custom"], original["x-custom"]);
            assert_eq!(
                combined["description"],
                if name == "Second406" {
                    json!("Description from the reference")
                } else {
                    original["description"].clone()
                }
            );
            assert_eq!(
                combined["content"]["application/problem+json"],
                json!({
                    "schema": {"anyOf": [
                        custom_schema,
                        {"$ref": "#/components/schemas/EndpointNotAcceptable"}
                    ]},
                    "example": {"detail": "Custom failure"}
                })
            );

            // Reusing an augmented response must not create another component.
            let saved_responses = responses.clone();
            policy
                .include_not_acceptable(&mut document, &mut responses)
                .unwrap();
            assert_eq!(responses, saved_responses);
            assert_eq!(document.clone().into_json().unwrap(), spec);
        }
    }

    #[test]
    fn invalid_406_references_fail_without_changing_the_document_or_responses() {
        for format in [
            EndpointErrorFormat::ProblemDetails,
            EndpointErrorFormat::StatusOnly,
        ] {
            let policy = EndpointErrorPolicy::builder()
                .format(format)
                .build()
                .unwrap();
            let mut document = Document::new("Invalid references", "1");
            document
                .response_component("Original", json!({"description": "Custom response"}))
                .unwrap();
            document
                .response_component("Alias", json!({"$ref": "#/components/responses/Original"}))
                .unwrap();
            let original_document = document.clone().into_json().unwrap();
            for (entry, diagnostic) in [
                (
                    json!({"$ref": "#/components/responses/Missing"}),
                    "Unresolved response component reference",
                ),
                (
                    json!({"$ref": "https://example.com/openapi.json#/components/responses/Custom"}),
                    "Unsupported HTTP 406 response reference",
                ),
                (
                    json!({"$ref": "#/components/schemas/Custom"}),
                    "Unsupported HTTP 406 response reference",
                ),
                (
                    json!({"$ref": "#/components/responses/"}),
                    "Unsupported HTTP 406 response reference",
                ),
                (
                    json!({"$ref": "#/components/responses/Alias"}),
                    "must target a response object directly",
                ),
                (json!({"$ref": 7}), "references must be strings"),
                (json!("invalid response"), "responses must be objects"),
            ] {
                let mut responses = Map::from_iter([("406".into(), entry)]);
                let original_responses = responses.clone();
                let error = policy
                    .include_not_acceptable(&mut document, &mut responses)
                    .unwrap_err();
                assert!(error.to_string().contains(diagnostic), "{error}");
                assert_eq!(responses, original_responses);
                assert_eq!(document.clone().into_json().unwrap(), original_document);
            }
        }
    }

    #[test]
    fn unresolved_406_reference_can_be_retried_after_registration() {
        let policy = EndpointErrorPolicy::default();
        let mut document = Document::new("Forward reference", "1");
        let mut responses = Map::from_iter([(
            "406".into(),
            json!({"$ref": "#/components/responses/Later"}),
        )]);
        assert!(
            policy
                .include_not_acceptable(&mut document, &mut responses)
                .is_err()
        );
        document
            .response_component("Later", json!({"description": "Registered later"}))
            .unwrap();
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap();
        assert_eq!(
            responses["406"],
            json!({"$ref": "#/components/responses/LaterNotAcceptable"})
        );
        let spec = document.into_json().unwrap();
        assert_eq!(
            spec["components"]["responses"]["LaterNotAcceptable"]["description"],
            "Registered later"
        );
    }

    #[test]
    fn inline_406_responses_preserve_metadata_and_do_not_duplicate_negotiation() {
        let policy = EndpointErrorPolicy::default();
        let mut document = Document::new("Inline response", "1");
        let mut responses = Map::from_iter([(
            "406".into(),
            json!({
                "description": "Custom inline response",
                "headers": {"X-Reason": {"schema": {"type": "string"}}},
                "content": {"application/problem+json": {"schema": {"type": "object"}}}
            }),
        )]);
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap();
        assert_eq!(responses["406"]["description"], "Custom inline response");
        assert!(responses["406"]["headers"].get("X-Reason").is_some());
        assert_eq!(
            responses["406"]["content"]["application/problem+json"]["schema"]["anyOf"][1],
            json!({"$ref": "#/components/schemas/EndpointNotAcceptable"})
        );
        let original_responses = responses.clone();
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap();
        assert_eq!(responses, original_responses);

        let mut responses = Map::new();
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap();
        let original_responses = responses.clone();
        let original_document = document.clone().into_json().unwrap();
        policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap();
        assert_eq!(responses, original_responses);
        assert_eq!(document.into_json().unwrap(), original_document);
    }

    #[test]
    fn conflicting_derived_406_component_fails_registration() {
        let policy = EndpointErrorPolicy::default();
        let mut document = Document::new("Conflicting component", "1");
        document
            .response_component("Custom406", json!({"description": "Custom response"}))
            .unwrap();
        document
            .response_component(
                "Custom406NotAcceptable",
                json!({"description": "Existing component"}),
            )
            .unwrap();
        let mut responses = Map::from_iter([(
            "406".into(),
            json!({"$ref": "#/components/responses/Custom406"}),
        )]);
        let original_responses = responses.clone();
        let error = policy
            .include_not_acceptable(&mut document, &mut responses)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Conflicting response component: Custom406NotAcceptable"),
            "{error}"
        );
        assert_eq!(responses, original_responses);
    }
}
