//! Shared GET and JSON POST decoding, content negotiation, and response policy.
//!
//! Framework adapters own body limits, connection handling, timeouts, and request
//! context construction. This module has no dependency on an HTTP server/runtime.
//! Omitting `query` and supplying `operationName` requires explicitly enabling
//! the non-standard registered-operation extension through [`RequestOptions`].

use std::{borrow::Cow, fmt, marker::PhantomData};

use ::http::{
    HeaderMap, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, COOKIE},
};
use serde::{
    Deserialize,
    de::{IgnoredAny, MapAccess, Visitor, value::MapAccessDeserializer},
};
use serde_json::value::RawValue;

use crate::{Error, JsonVariables, OperationRequest, Resolved, Resolver};

/// A malformed application-supplied `Vary` header.
#[derive(Debug)]
pub struct InvalidVaryHeader;

impl fmt::Display for InvalidVaryHeader {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Invalid Vary header")
    }
}

impl std::error::Error for InvalidVaryHeader {}

/// Union execution/transport dependencies with every application `Vary` field.
///
/// Names normalize case-insensitively and `*` dominates. Validation completes
/// before modifying the map. Middleware adding dependencies afterward must merge
/// them as well, rather than replacing this header.
///
/// # Errors
/// Rejects invalid field names or non-ASCII header values.
pub fn merge_vary(
    headers: &mut HeaderMap,
    dependencies: &gqlift::Vary,
) -> Result<(), InvalidVaryHeader> {
    use http::header::VARY;

    let mut vary = dependencies.clone();
    for value in headers.get_all(VARY) {
        for field in value.to_str().map_err(|_| InvalidVaryHeader)?.split(',') {
            let field = field.trim_matches([' ', '\t']);
            if !field.is_empty() {
                vary.insert(field).map_err(|_| InvalidVaryHeader)?;
            }
        }
    }
    if vary.is_empty() {
        headers.remove(VARY);
    } else {
        let value = vary.iter().collect::<Vec<_>>().join(", ");
        headers.insert(VARY, value.parse().map_err(|_| InvalidVaryHeader)?);
    }
    Ok(())
}

fn decode_parameter(raw: &str, media: MediaType) -> Result<Cow<'_, str>, Response> {
    let invalid = |_| media.invalid_request("Expected UTF-8 in GraphQL URL parameters.");
    // Replace form spaces before decoding so %2B remains a literal plus.
    if raw.contains('+') {
        return percent_encoding::percent_decode_str(&raw.replace('+', " "))
            .decode_utf8()
            .map(|value| Cow::Owned(value.into_owned()))
            .map_err(invalid);
    }
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .map_err(invalid)
}

/// Normalize URL parameters into an owned JSON envelope for borrowed decoding.
///
/// Uses form URL decoding (`+` is a space). Unknown parameters are ignored;
/// duplicate recognized parameters are rejected. Empty optional parameters are
/// absent. This does not select operations; use [`Request::resolve_get_with_options`]
/// to enforce query-only execution. URI size limits belong to the HTTP server.
///
/// # Errors
/// Returns an invalid-request response for duplicates, invalid UTF-8 or invalid JSON.
#[allow(
    clippy::missing_panics_doc,
    reason = "Strings and validated raw JSON serialize infallibly into Vec."
)]
pub fn get_envelope(parameters: &str, media: MediaType) -> Result<Vec<u8>, Response> {
    let mut fields = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for pair in parameters.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let name = decode_parameter(name, media)?;
        let key = match name.as_ref() {
            "query" => "query",
            "operationName" => "operationName",
            "onError" => "onError",
            "variables" => "variables",
            "extensions" => "extensions",
            _ => continue,
        };
        if !seen.insert(key) {
            return Err(media.invalid_request("Duplicate GraphQL URL parameter."));
        }
        let value = decode_parameter(value, media)?;
        if key != "query" && key != "onError" && value.is_empty() {
            continue;
        }
        let value = if key == "variables" || key == "extensions" {
            let invalid = || {
                media.invalid_request("Expected JSON in variables and extensions URL parameters.")
            };
            let raw = RawValue::from_string(value.into_owned()).map_err(|_| invalid())?;
            if !crate::variables::valid_raw_strings_and_depth(raw.get()) {
                return Err(invalid());
            }
            raw
        } else {
            serde_json::value::to_raw_value(&value).expect("string JSON encoding")
        };
        fields.insert(key, value);
    }
    Ok(serde_json::to_vec(&fields).expect("raw envelope JSON encoding"))
}

/// Server-owned HTTP request and response policy.
/// Configure with [`Self::builder`] and attach through the framework adapter.
#[derive(Clone, Copy, Debug, Default, bon::Builder)]
pub struct RequestOptions {
    /// Accept `operationName` without `query` as an exact registered-name lookup.
    /// This non-standard GraphQL-over-HTTP extension is disabled by default.
    #[builder(default)]
    pub allow_registered_names: bool,
    /// API-wide cache constraints joined with the completed execution policy.
    /// Fields cannot relax them.
    /// Defaults to no contribution. `PrivateOnly` restricts scope without granting
    /// a lifetime; `NoStore` disables storage for the entire endpoint.
    #[builder(default)]
    pub cache_policy: gqlift::CachePolicy,
}

impl RequestOptions {
    /// Join the API baseline and request-specific constraints into execution metadata.
    ///
    /// An `Authorization` or `Cookie` header restricts storage to private caches
    /// without granting a lifetime. Use [`Self::constrain_response_with`] to
    /// replace the cookie check with a request-specific rule.
    pub fn constrain_response(
        self,
        headers: &HeaderMap,
        response: &mut gqlift::operation::ExecutionResult,
    ) {
        self.constrain_response_with(headers, response, || headers.contains_key(COOKIE));
    }

    /// Apply the route policy and a custom private-cache check.
    ///
    /// The predicate replaces the default cookie check. An `Authorization`
    /// header always restricts storage to private caches and skips the predicate.
    /// Returning `false` preserves all route and execution constraints.
    pub fn constrain_response_with(
        self,
        headers: &HeaderMap,
        response: &mut gqlift::operation::ExecutionResult,
        private_cache_when: impl FnOnce() -> bool,
    ) {
        response.cache_policy = response.cache_policy.join(self.cache_policy);
        if headers.contains_key(AUTHORIZATION) || private_cache_when() {
            response.cache_policy = response.cache_policy.join(gqlift::CachePolicy::PrivateOnly);
        }
    }
}

/// A decoded request whose variable values can borrow the request body.
#[derive(Debug, yoke::Yokeable)]
pub struct Request<'a> {
    /// Document, required unless the registered-name extension is enabled.
    pub query: Option<Cow<'a, str>>,
    /// Operation selection within a document, or an exact registered name.
    pub operation_name: Option<Cow<'a, str>>,
    /// Variables; omission and null both select an empty object.
    pub variables: JsonVariables<'a>,
    /// Client-selected execution error behavior; omission uses `PROPAGATE`.
    pub on_error: gqlift::execution::ErrorBehavior,
}

impl<'de: 'a, 'a> Deserialize<'de> for Request<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let envelope = Envelope::<DecodedVariables<'a>>::deserialize(deserializer)?;
        Ok(Self {
            query: envelope.query,
            operation_name: envelope.operation_name,
            variables: envelope.variables.0,
            on_error: envelope.on_error,
        })
    }
}

/// Shared GraphQL-over-HTTP JSON envelope parameterized over variable decoding.
#[derive(Deserialize)]
#[serde(
    rename_all = "camelCase",
    bound(deserialize = "V: Default + Deserialize<'de>")
)]
struct Envelope<'a, V> {
    #[serde(borrow)]
    query: Option<Cow<'a, str>>,
    #[serde(borrow)]
    operation_name: Option<Cow<'a, str>>,
    #[serde(default)]
    variables: V,
    #[serde(default)]
    on_error: gqlift::execution::ErrorBehavior,
    #[serde(default, rename = "extensions")]
    _extensions: Option<Object<IgnoredAny>>,
}

#[derive(Default)]
struct DecodedVariables<'a>(JsonVariables<'a>);

impl<'de: 'a, 'a> Deserialize<'de> for DecodedVariables<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<JsonVariables<'a>>::deserialize(deserializer)
            .map(Option::unwrap_or_default)
            .map(Self)
    }
}

// Variables keep the same object-or-null shape, but stay raw until operation
// selection is complete.
#[derive(Default)]
struct RawVariables<'a>(Option<&'a RawValue>);

impl<'de: 'a, 'a> Deserialize<'de> for RawVariables<'a> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Option::<&'de RawValue>::deserialize(deserializer)?;
        if raw.is_some_and(|value| !value.get().trim_start().starts_with('{')) {
            return Err(serde::de::Error::custom("Expected a variables object."));
        }
        Ok(Self(raw))
    }
}

fn malformed_request(media: MediaType) -> Response {
    media.invalid_request("Expected a JSON request object with string query and operationName fields, object variables, and onError PROPAGATE or NULL.")
}

fn decode_envelope<'a, T: Deserialize<'a>>(
    body: &'a [u8],
    media: MediaType,
) -> Result<T, Response> {
    let invalid_json = || {
        media.error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Expected valid UTF-8 JSON.",
        )
    };
    let text = std::str::from_utf8(body).map_err(|_| invalid_json())?;
    let Ok(Object(request)) = serde_json::from_str::<Object<T>>(text) else {
        // A field-type error must not hide a later JSON syntax error.
        crate::validate_json(body).map_err(|_| invalid_json())?;
        return Err(malformed_request(media));
    };
    if !crate::variables::valid_raw_strings_and_depth(text) {
        return Err(invalid_json());
    }
    Ok(request)
}

// Require JSON objects structurally: derived structs also accept sequences.
// Extensions use the same constraint while discarding their contents.
#[derive(Debug)]
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(PhantomData<T>);

        impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
            type Value = Object<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }

        deserializer.deserialize_map(ObjectVisitor(PhantomData))
    }
}

impl<'a> Request<'a> {
    /// Decode a UTF-8 JSON object, retaining borrowed raw variable values.
    ///
    /// # Errors
    /// Returns a malformed-request response for invalid JSON or envelope fields.
    pub fn decode(body: &'a [u8], media: MediaType) -> Result<Self, Response> {
        Self::decode_with_options(body, media, RequestOptions::default())
    }

    /// Decode a request with explicit server-owned extension policy.
    ///
    /// # Errors
    /// Returns a malformed-request response for invalid JSON or envelope fields,
    /// including a missing query when registered names are disabled.
    pub fn decode_with_options(
        body: &'a [u8],
        media: MediaType,
        options: RequestOptions,
    ) -> Result<Self, Response> {
        let request: Self = decode_envelope(body, media)?;
        request.validate_operation(media, options)?;
        Ok(request)
    }

    // The full WebSocket frame, including this raw payload, has already
    // passed the Unicode and depth checks.
    pub(crate) fn decode_subscription(payload: &'a RawValue) -> Result<Self, ()> {
        let Object(request) =
            serde_json::from_str::<Object<Self>>(payload.get()).map_err(|_| ())?;
        request
            .validate_operation(MediaType::Graphql, RequestOptions::default())
            .map_err(|_| ())?;
        Ok(request)
    }

    fn validate_operation(
        &self,
        media: MediaType,
        options: RequestOptions,
    ) -> Result<(), Response> {
        if self.query.is_none() && !options.allow_registered_names {
            return Err(media.invalid_request("Supply query."));
        }
        self.operation()
            .map_err(|message| media.invalid_request(message))?;
        Ok(())
    }

    /// Validate the envelope, then select an operation before decoding variable entries.
    /// Subscriptions are rejected before variable coercion. A non-object variables
    /// parameter is an invalid envelope and is rejected before operation selection.
    ///
    /// # Errors
    /// Returns envelope, selection, unsupported-transport, or variable-object errors.
    pub fn resolve_with_options<R: gqlift::schema::Definition>(
        body: &'a [u8],
        media: MediaType,
        options: RequestOptions,
        resolver: &Resolver<R>,
    ) -> Result<(Resolved<R>, Self), Response> {
        Self::resolve_for_method(body, media, options, resolver, false)
    }

    /// Select a GET query before decoding variable entries or invoking resolvers.
    /// The body must be a normalized envelope from [`get_envelope`].
    ///
    /// # Errors
    /// Returns HTTP 405 for mutations, or ordinary envelope/selection errors.
    pub fn resolve_get_with_options<R: gqlift::schema::Definition>(
        body: &'a [u8],
        media: MediaType,
        options: RequestOptions,
        resolver: &Resolver<R>,
    ) -> Result<(Resolved<R>, Self), Response> {
        Self::resolve_for_method(body, media, options, resolver, true)
    }

    fn resolve_for_method<R: gqlift::schema::Definition>(
        body: &'a [u8],
        media: MediaType,
        options: RequestOptions,
        resolver: &Resolver<R>,
        query_only: bool,
    ) -> Result<(Resolved<R>, Self), Response> {
        let raw: Envelope<'a, RawVariables<'a>> = decode_envelope(body, media)?;
        let mut request = Self {
            query: raw.query,
            operation_name: raw.operation_name,
            variables: JsonVariables::default(),
            on_error: raw.on_error,
        };
        request.validate_operation(media, options)?;
        let operation = resolver
            .resolve(
                request
                    .operation()
                    .map_err(|message| media.invalid_request(message))?,
            )
            .map_err(|error| media.resolution_error(&error))?;
        if query_only && operation.kind() == gqlift::operation::Kind::Mutation {
            let mut response = media.error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Mutations require POST.",
            );
            response.allow = Some("POST");
            return Err(response);
        }
        if operation.kind() == gqlift::operation::Kind::Subscription {
            return Err(
                media.execution_error(&gqlift::operation::Error::SubscriptionRequiresStream)
            );
        }
        if let Some(variables) = raw.variables.0 {
            request.variables =
                serde_json::from_str(variables.get()).map_err(|_| malformed_request(media))?;
        }
        Ok((operation, request))
    }

    /// Identify the operation independently of HTTP and variable representation.
    ///
    /// # Errors
    /// Returns a message if neither a document nor registered name is provided.
    pub fn operation(&self) -> Result<OperationRequest<'_>, &'static str> {
        match (self.query.as_deref(), self.operation_name.as_deref()) {
            (Some(text), name) => Ok(OperationRequest::Document { text, name }),
            (None, Some(name)) => Ok(OperationRequest::Registered { name }),
            (None, None) => Err("Supply query or a registered operationName."),
        }
    }
}

// RFC quality values have at most three decimal places and range from zero to one.
fn quality(value: &str) -> Option<u16> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if fraction.len() > 3 || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    match whole {
        "0" => {
            let digits = if fraction.is_empty() {
                0
            } else {
                fraction.parse::<u16>().ok()?
            };
            Some(
                digits
                    * match fraction.len() {
                        0 | 3 => 1,
                        1 => 100,
                        _ => 10,
                    },
            )
        }
        "1" if fraction.bytes().all(|byte| byte == b'0') => Some(1000),
        _ => None,
    }
}

pub(crate) fn accepted<const N: usize>(
    headers: &HeaderMap,
    supported: [&str; N],
) -> Result<[u16; N], Response> {
    let accept = headers
        .get_all(ACCEPT)
        .iter()
        .map(|value| value.to_str())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| {
            MediaType::Graphql.error(
                StatusCode::NOT_ACCEPTABLE,
                "not_acceptable",
                "Invalid Accept header.",
            )
        })?
        .join(",");
    if accept.split(',').all(|range| range.trim().is_empty()) {
        return Ok([1000; N]);
    }
    let mut candidates = [None; N];
    for range in accept.split(',') {
        let Ok(range) = range.trim().parse::<mime::Mime>() else {
            continue;
        };
        let Some(quality) = range
            .get_param("q")
            .map_or(Some(1000_u16), |value| quality(value.as_str()))
        else {
            continue;
        };
        if range.params().any(|(name, value)| {
            name != "q" && (name != "charset" || !value.as_str().eq_ignore_ascii_case("utf-8"))
        }) {
            continue;
        }
        for (index, supported) in supported.iter().enumerate() {
            let (ty, _) = supported.split_once('/').expect("supported media type");
            let specificity = if range.essence_str().eq_ignore_ascii_case(supported) {
                2
            } else if range.type_().as_str().eq_ignore_ascii_case(ty)
                && range.subtype() == mime::STAR
            {
                1
            } else if range.type_() == mime::STAR && range.subtype() == mime::STAR {
                0
            } else {
                continue;
            };
            let parameters = range.params().filter(|(name, _)| *name != "q").count();
            let candidate = (specificity, parameters, quality);
            if candidates[index].is_none_or(|previous| candidate > previous) {
                candidates[index] = Some(candidate);
            }
        }
    }
    Ok(candidates.map(|candidate| candidate.map_or(0, |(_, _, quality)| quality)))
}

#[test]
fn empty_accept_ranges_match_an_absent_header() {
    let mut headers = HeaderMap::new();
    for value in ["  ", "", ", "] {
        headers.append(ACCEPT, value.parse().unwrap());
        assert_eq!(accepted(&headers, ["application/json"]).unwrap(), [1000]);
    }
    headers.append(ACCEPT, "text/plain".parse().unwrap());
    assert_eq!(accepted(&headers, ["application/json"]).unwrap(), [0]);
}

/// Reject ambiguous GraphQL requests before reading the body or upgrading.
///
/// # Errors
/// Returns HTTP 400 if the request contains multiple Host headers.
#[doc(hidden)]
pub fn validate_host(headers: &HeaderMap) -> Result<(), Response> {
    if headers
        .get_all(::http::header::HOST)
        .iter()
        .nth(1)
        .is_some()
    {
        return Err(MediaType::Graphql.error(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "Multiple Host headers are not allowed.",
        ));
    }
    Ok(())
}

/// Shared JSON request validation for GraphQL, REST and MCP adapters.
#[doc(hidden)]
#[must_use]
pub fn is_json_content_type(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(CONTENT_TYPE).iter();
    let single = values.next().filter(|_| values.next().is_none());
    single
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<mime::Mime>().ok())
        .is_some_and(|value| {
            value.type_() == mime::APPLICATION
                && value.subtype() == mime::JSON
                && value.suffix().is_none()
                && value.params().all(|(name, value)| {
                    name == "charset" && value.as_str().eq_ignore_ascii_case("utf-8")
                })
        })
}

/// Negotiated JSON response semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaType {
    /// GraphQL response JSON for all statuses.
    Graphql,
    /// Plain JSON for 2xx responses; non-2xx use GraphQL response JSON.
    Json,
}

impl MediaType {
    /// Content-Type to emit on the encoded response.
    #[must_use]
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Graphql => "application/graphql-response+json; charset=utf-8",
            Self::Json => "application/json; charset=utf-8",
        }
    }

    fn essence(self) -> &'static str {
        match self {
            Self::Graphql => "application/graphql-response+json",
            Self::Json => "application/json",
        }
    }

    /// Negotiate Accept and validate the JSON POST Content-Type.
    ///
    /// # Errors
    /// Returns HTTP 400 for duplicate Host headers, or 406 or 415 for unsupported media types.
    pub fn for_post(headers: &HeaderMap) -> Result<Self, Response> {
        let media = Self::for_get(headers)?;
        media.validate_post_content_type(headers)?;
        Ok(media)
    }

    /// Negotiate a GET response without requiring a request Content-Type.
    ///
    /// # Errors
    /// Returns HTTP 400 for duplicate Host headers or 406 when no response media type is acceptable.
    pub fn for_get(headers: &HeaderMap) -> Result<Self, Response> {
        validate_host(headers)?;
        let [graphql, json] = accepted(headers, [Self::Graphql.essence(), Self::Json.essence()])?;
        if graphql == 0 && json == 0 {
            return Err(Self::Graphql.error(
                StatusCode::NOT_ACCEPTABLE,
                "not_acceptable",
                "Accept must allow application/graphql-response+json or application/json.",
            ));
        }
        let media = if graphql >= json {
            Self::Graphql
        } else {
            Self::Json
        };
        Ok(media)
    }

    pub(crate) fn validate_post_content_type(self, headers: &HeaderMap) -> Result<(), Response> {
        if !is_json_content_type(headers) {
            return Err(self.error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "Content-Type must be application/json with UTF-8 encoding.",
            ));
        }
        Ok(())
    }

    /// Wrap direct encoder output using its status, without reading the bytes.
    /// Field errors use HTTP 294 with GraphQL response JSON, including null data;
    /// plain JSON uses HTTP 200 for those same execution results.
    /// Request policy errors use HTTP 403.
    /// The execution outcome is retained: copying a query's cache policy onto an
    /// error response cannot make [`Response::cache_control`] permit storage.
    #[must_use]
    pub fn success(self, body: Vec<u8>, status: gqlift::operation::ExecutionStatus) -> Response {
        let execution_status = status;
        let status = match status {
            gqlift::operation::ExecutionStatus::Success => StatusCode::OK,
            gqlift::operation::ExecutionStatus::RequestError => StatusCode::FORBIDDEN,
            gqlift::operation::ExecutionStatus::FieldErrors if self == Self::Json => StatusCode::OK,
            gqlift::operation::ExecutionStatus::FieldErrors => {
                const {
                    match StatusCode::from_u16(294) {
                        Ok(status) => status,
                        Err(_) => panic!("valid partial-success status"),
                    }
                }
            }
        };
        Response {
            status,
            execution_status,
            media: if status.is_success() {
                self
            } else {
                Self::Graphql
            },
            body,
            cache_policy: gqlift::CachePolicy::NoStore,
            vary: gqlift::Vary::new(),
            allow: None,
        }
    }

    /// Encode a protocol or application-level failure without a JSON DOM.
    #[must_use]
    pub fn error(self, status: StatusCode, code: &str, message: &str) -> Response {
        let mut body = Vec::new();
        body.extend_from_slice(b"{\"errors\":[{\"message\":");
        json_escape_simd::escape_into(message, &mut body);
        body.extend_from_slice(b",\"extensions\":{\"code\":");
        json_escape_simd::escape_into(code, &mut body);
        body.extend_from_slice(b"}}]}");
        self.request_error(status, body)
    }

    /// Encode a syntactically valid JSON request with a malformed envelope.
    #[must_use]
    pub fn invalid_request(self, message: &str) -> Response {
        self.error(StatusCode::UNPROCESSABLE_ENTITY, "invalid_request", message)
    }

    fn request_error(self, status: StatusCode, body: Vec<u8>) -> Response {
        Response {
            status,
            execution_status: gqlift::operation::ExecutionStatus::RequestError,
            media: if status.is_success() {
                self
            } else {
                Self::Graphql
            },
            body,
            cache_policy: gqlift::CachePolicy::NoStore,
            vary: gqlift::Vary::new(),
            allow: None,
        }
    }

    #[cfg(gqlift_interpreter)]
    fn diagnostics_error(
        self,
        status: StatusCode,
        code: &str,
        diagnostics: &gqlift::interpreter::Diagnostics,
    ) -> Response {
        let mut body = Vec::new();
        body.extend_from_slice(b"{\"errors\":[");
        for (index, error) in diagnostics.errors().enumerate() {
            if index != 0 {
                body.push(b',');
            }
            body.extend_from_slice(b"{\"message\":");
            json_escape_simd::escape_into(&error.message, &mut body);
            if !error.locations.is_empty() {
                body.extend_from_slice(b",\"locations\":");
                serde_json::to_writer(&mut body, &error.locations)
                    .expect("query locations JSON encoding");
            }
            body.extend_from_slice(b",\"extensions\":{\"code\":");
            json_escape_simd::escape_into(code, &mut body);
            body.extend_from_slice(b"}}");
        }
        body.extend_from_slice(b"]}");
        self.request_error(status, body)
    }

    /// Encode operation selection/preparation failures, without a data entry.
    #[must_use]
    pub fn resolution_error(self, error: &Error) -> Response {
        let (code, message) = match error {
            Error::RuntimeSubscriptionsRequireDocuments => {
                return self.error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "Internal server error.",
                );
            }
            Error::DynamicDisabled => {
                return self.error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "dynamic_dispatch_disabled",
                    "The server schema does not support runtime dispatch.",
                );
            }
            Error::UnknownOperation { .. } => ("unknown_operation", error.to_string()),
            Error::DocumentsDisabled => ("documents_disabled", error.to_string()),
            Error::RuntimeSubscriptionsDisabled => {
                ("runtime_subscriptions_disabled", error.to_string())
            }
            #[cfg(gqlift_interpreter)]
            Error::Preparation { source } => {
                let message = match source {
                    gqlift::interpreter::Error::LimitExceeded { .. } => {
                        return self.error(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "query_limit",
                            &source.to_string(),
                        );
                    }
                    gqlift::interpreter::Error::Parse { source } => {
                        return self.diagnostics_error(
                            StatusCode::BAD_REQUEST,
                            "document_parse",
                            source,
                        );
                    }
                    gqlift::interpreter::Error::Validation { source } => {
                        return self.diagnostics_error(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "invalid_operation",
                            source,
                        );
                    }
                    gqlift::interpreter::Error::Operation { source } => source.to_string(),
                    gqlift::interpreter::Error::IntrospectionDisabled => {
                        let failure = gqlift::wiring::introspection_disabled_error();
                        return self.error(
                            StatusCode::FORBIDDEN,
                            "introspection_disabled",
                            failure.message(),
                        );
                    }
                    gqlift::interpreter::Error::Unsupported { .. } => source.to_string(),
                    gqlift::interpreter::Error::Plan { .. } => {
                        return self.error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "plan_validation",
                            "The operation could not be prepared.",
                        );
                    }
                };
                ("invalid_operation", message)
            }
        };
        self.error(StatusCode::UNPROCESSABLE_ENTITY, code, &message)
    }

    /// Encode variable coercion failures before execution.
    #[must_use]
    pub fn input_error(self, error: &gqlift::input::InputError) -> Response {
        let mut body = br#"{"errors":["#.to_vec();
        error.encode_into(&mut body);
        body.extend_from_slice(b"]}");
        self.request_error(StatusCode::UNPROCESSABLE_ENTITY, body)
    }

    /// Encode a binding, encoding, or generated-dispatch configuration failure.
    #[must_use]
    pub fn execution_error(self, error: &gqlift::operation::Error) -> Response {
        match error {
            gqlift::operation::Error::Input { source } => self.input_error(source),
            gqlift::operation::Error::SubscriptionRequiresStream => self.error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "subscription_requires_stream",
                "Subscriptions require a streaming transport.",
            ),
            gqlift::operation::Error::Encoding { .. } => self.error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "encoding_failed",
                "The response could not be encoded.",
            ),
            gqlift::operation::Error::DynamicDisabled => self.error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "dynamic_dispatch_disabled",
                "The server schema does not support runtime dispatch.",
            ),
        }
    }
}

/// Encoded response ready for a framework's body type.
#[derive(Debug)]
pub struct Response {
    /// HTTP status, independent of framework types.
    pub status: StatusCode,
    /// Semantic execution outcome, independent of the HTTP status. Cache control
    /// rejects request and field errors even when a legacy response uses HTTP 200.
    pub execution_status: gqlift::operation::ExecutionStatus,
    /// Response media type; non-2xx statuses use GraphQL response JSON.
    pub media: MediaType,
    /// Owned bytes written directly by the response encoder.
    pub body: Vec<u8>,
    /// Final cache constraints; defaults to no storage. [`Self::cache_control`]
    /// independently prevents storage of request and field errors.
    pub cache_policy: gqlift::CachePolicy,
    /// Execution dependencies to merge with transport-owned representation headers.
    pub vary: gqlift::Vary,
    /// Allowed methods on a method rejection, encoded as the Allow header.
    pub allow: Option<&'static str>,
}

impl Response {
    /// Borrow the encoded JSON body as UTF-8 text without copying it.
    ///
    /// # Errors
    /// Returns an error if the public [`Self::body`] bytes contain invalid UTF-8.
    /// Responses produced by Gqlift's JSON encoder contain valid UTF-8.
    pub fn body_str(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.body)
    }

    /// HTTP cache control. Request/field errors, non-2xx responses, and GraphQL's
    /// partial-success 294 retain no-store even if a caller assigns a cache policy.
    /// Successful execution honors the completed policy.
    #[must_use]
    pub fn cache_control(&self) -> String {
        if self.execution_status != gqlift::operation::ExecutionStatus::Success
            || !self.status.is_success()
            || self.status.as_u16() == 294
        {
            return "no-store".into();
        }
        cache_control(self.cache_policy)
    }
}

/// Format completed cache constraints for an HTTP `Cache-Control` header.
///
/// Policies without a granted lifetime use no-store. Durations round down to
/// whole seconds. The caller must enforce HTTP-status and execution-outcome
/// restrictions; adapters using [`Response`] should call [`Response::cache_control`].
#[must_use]
pub fn cache_control(policy: gqlift::CachePolicy) -> String {
    match policy {
        gqlift::CachePolicy::Unspecified
        | gqlift::CachePolicy::PrivateOnly
        | gqlift::CachePolicy::NoStore => "no-store".into(),
        gqlift::CachePolicy::Store { scope, max_age } => {
            let scope = match scope {
                gqlift::CacheScope::Public => "public",
                gqlift::CacheScope::Private => "private",
            };
            format!("{scope}, max-age={}", max_age.as_secs())
        }
    }
}
