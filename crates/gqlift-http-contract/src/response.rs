use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::{Error, HeaderLocation, OperationKind, placeholders, validate_headers};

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

fn valid_status(status: u16, body: ResponseBody) -> bool {
    ((200..300).contains(&status) && status != 294 || status == 304)
        && (!matches!(status, 204 | 205 | 304) || body == ResponseBody::Empty)
}

fn valid_branch_status(status: u16, body: ResponseBody) -> bool {
    (((200..300).contains(&status) && status != 294) || (400..500).contains(&status))
        && (!matches!(status, 204 | 205) || body == ResponseBody::Empty)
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
