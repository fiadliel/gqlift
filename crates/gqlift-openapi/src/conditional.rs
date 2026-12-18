//! Conditional retrieval and representation selection headers.

use std::collections::BTreeMap;

use gqlift::contract::OperationType;
use http::{HeaderMap, HeaderValue, header};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::{Endpoint, Error, Response};

static VARY_ACCEPT: std::sync::LazyLock<gqlift::Vary> = std::sync::LazyLock::new(|| {
    let mut vary = gqlift::Vary::new();
    vary.insert(header::ACCEPT.as_str())
        .expect("valid header name");
    vary
});

impl<O: OperationType> Endpoint<O> {
    /// Enable weak `ETags` and If-None-Match revalidation for a JSON 200 GET endpoint.
    ///
    /// Stores the policy independently of other configuration. Registration and
    /// response construction validate the completed contract and derive its
    /// `OpenAPI` request parameter, response headers, and bodyless 304 outcome.
    /// Validators hash the completed JSON, so execution still occurs. Malformed
    /// conditional values are ignored. Axum supplies request headers automatically;
    /// other adapters pass them to [`Self::respond`].
    #[must_use]
    pub fn with_conditional_get(mut self) -> Self {
        self.conditional_get = true;
        self.reconfigured()
    }

    /// Declare request header names that select the representation.
    ///
    /// Emits Vary on every selected response and documents it per status.
    /// Names merge case-insensitively with execution contributions from
    /// [`gqlift::ResponsePolicy::vary`] and application-supplied Vary values;
    /// `*` dominates. Middleware adding Vary later must also merge its values.
    ///
    /// # Errors
    /// Rejects invalid header names. An empty list adds no fields. Repeated calls merge names.
    pub fn with_vary(mut self, names: &[&str]) -> Result<Self, Error> {
        for name in gqlift_http_contract::vary_fields(names.iter().copied())? {
            self.vary
                .insert(&name)
                .map_err(|_| crate::ContractError::InvalidVaryField { name })?;
        }
        Ok(self.reconfigured())
    }

    pub(crate) fn describe_responses(
        &self,
        output_name: &str,
        stream_problem_schema: Option<&Value>,
    ) -> Map<String, Value> {
        let mut responses = Map::new();
        for response in &self.responses {
            responses.insert(
                response.status.to_string(),
                crate::response::describe(
                    response,
                    output_name,
                    self.response_headers(response, self.conditional_get),
                    stream_problem_schema,
                ),
            );
        }
        if self.conditional_get {
            let response = Response::empty(304).description("Not Modified");
            responses.insert(
                "304".into(),
                crate::response::describe(
                    &response,
                    output_name,
                    self.response_headers(&response, true),
                    stream_problem_schema,
                ),
            );
        }
        if let Some(on_null) = &self.on_null {
            responses.insert(
                on_null.status.to_string(),
                crate::response::describe(
                    on_null,
                    output_name,
                    self.response_headers(on_null, false),
                    stream_problem_schema,
                ),
            );
        }
        responses
    }

    pub(crate) fn describe_branch_responses(&self, output_name: &str) -> Map<String, Value> {
        let mut by_status: BTreeMap<u16, Vec<&Response>> = BTreeMap::new();
        for branch in &self.branches {
            by_status
                .entry(branch.response.status)
                .or_default()
                .push(&branch.response);
        }
        let mut responses = Map::new();
        for (status, group) in by_status {
            let mut merged = group[0].clone();
            if group.len() > 1 {
                let mut descriptions: Vec<&str> = Vec::new();
                for response in &group {
                    if !response.description.is_empty()
                        && !descriptions.contains(&response.description.as_str())
                    {
                        descriptions.push(response.description.as_str());
                    }
                }
                if !descriptions.is_empty() {
                    merged.description = descriptions.join("; ");
                }
                for extra in &group[1..] {
                    for (name, definition) in &extra.headers {
                        add_header(&mut merged.headers, name, definition.clone());
                    }
                    for (name, example) in &extra.examples {
                        merged
                            .examples
                            .entry(name.clone())
                            .or_insert_with(|| example.clone());
                    }
                }
                // A shared status header is required in OpenAPI only when every
                // branch sharing that status requires it.
                for (name, definition) in &mut merged.headers {
                    if definition.get("required").and_then(Value::as_bool) == Some(true) {
                        let required_by_all = group.iter().all(|response| {
                            response.headers.iter().any(|(candidate, def)| {
                                candidate.eq_ignore_ascii_case(name)
                                    && def.get("required").and_then(Value::as_bool) == Some(true)
                            })
                        });
                        if !required_by_all && let Some(object) = definition.as_object_mut() {
                            object.insert("required".into(), json!(false));
                        }
                    }
                }
            }
            let branch_output_name = format!("{output_name}.{status}");
            responses.insert(
                status.to_string(),
                crate::response::describe(
                    &merged,
                    &branch_output_name,
                    self.response_headers(&merged, false),
                    None,
                ),
            );
        }
        if let Some(on_null) = &self.on_null {
            responses.insert(
                on_null.status.to_string(),
                crate::response::describe(
                    on_null,
                    output_name,
                    self.response_headers(on_null, false),
                    None,
                ),
            );
        }
        responses
    }

    fn response_headers(&self, response: &Response, include_etag: bool) -> Map<String, Value> {
        let mut headers = response.headers.clone();
        require_header(
            &mut headers,
            "Cache-Control",
            "Completed execution and transport cache constraints.",
        );
        if include_etag {
            require_header(
                &mut headers,
                "ETag",
                "Weak validator for the completed JSON representation.",
            );
        }
        if !self.vary.is_empty() || self.stream_format().is_some() {
            require_header(
                &mut headers,
                "Vary",
                "Request headers used to select the representation.",
            );
        }
        headers
    }

    /// Whether response selection and required headers can be supplied automatically.
    #[must_use]
    pub fn has_automatic_response(&self) -> bool {
        self.validated_automatic_response().unwrap_or(false)
    }

    pub(crate) fn can_select_response(&self) -> bool {
        let no_required_headers = |response: &Response, include_etag: bool| {
            response.headers.iter().all(|(name, definition)| {
                definition["required"] != true
                    || name.eq_ignore_ascii_case("cache-control")
                    || response.location.is_some() && name.eq_ignore_ascii_case("location")
                    || include_etag && name.eq_ignore_ascii_case("etag")
                    || !self.vary.is_empty() && name.eq_ignore_ascii_case("vary")
            })
        };
        let on_null_automatic = self
            .on_null
            .as_ref()
            .is_none_or(|response| no_required_headers(response, false));
        if self.branches.is_empty() {
            on_null_automatic
                && self.responses().len() == 1
                && self
                    .responses()
                    .iter()
                    .all(|response| no_required_headers(response, self.conditional_get))
        } else {
            on_null_automatic
                && self
                    .branches
                    .iter()
                    .all(|branch| no_required_headers(&branch.response, false))
        }
    }

    /// Combine execution dependencies with bound headers, [`Self::with_vary`]
    /// and stream negotiation. Custom adapters should merge this result with
    /// their own response headers. [`Self::respond`] does this automatically.
    #[must_use]
    pub fn representation_vary(&self, execution: &gqlift::Vary) -> gqlift::Vary {
        let mut vary = execution.clone();
        vary.merge(&self.vary);
        if self.stream_format().is_some() {
            vary.merge(&VARY_ACCEPT);
        }
        vary
    }

    pub(crate) fn representation_headers(
        &self,
        headers: &mut HeaderMap,
        execution: &gqlift::Vary,
    ) -> Result<(), Error> {
        gqlift_server::http::merge_vary(headers, &self.representation_vary(execution))
            .map_err(|error| Error::message(error.to_string()))
    }
}

pub(crate) fn request_parameter() -> Value {
    json!({"name":"If-None-Match", "in":"header", "required":false,
        "description":"Return 304 when any supplied entity tag matches the current representation; * matches an existing representation.",
        "schema":{"type":"string"}})
}

fn require_header(headers: &mut Map<String, Value>, name: &str, description: &str) {
    if let Some((_, definition)) = headers
        .iter_mut()
        .find(|(existing, _)| existing.eq_ignore_ascii_case(name))
    {
        definition["required"] = Value::Bool(true);
    } else {
        headers.insert(
            name.into(),
            json!({"required": true, "description": description, "schema": {"type": "string"}}),
        );
    }
}

fn add_header(headers: &mut Map<String, Value>, name: &str, definition: Value) {
    if !headers
        .keys()
        .any(|existing| existing.eq_ignore_ascii_case(name))
    {
        headers.insert(name.into(), definition);
    }
}

pub(crate) fn etag(body: &[u8]) -> HeaderValue {
    HeaderValue::from_str(&format!("W/\"{}\"", hex::encode(Sha256::digest(body))))
        .expect("SHA-256 formats as an entity tag")
}

// Parse the whole field before accepting a match. Entity tags are quoted opaque
// bytes, and commas inside those quotes are not list separators.
pub(crate) fn not_modified(headers: &HeaderMap, current: &HeaderValue) -> bool {
    let values = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect::<Vec<_>>();
    let bytes = values.join(&b',');
    let trim = |byte: &u8| matches!(byte, b' ' | b'\t');
    let bytes = bytes.trim_ascii();
    if bytes == b"*" {
        return true;
    }
    let current = current
        .as_bytes()
        .strip_prefix(b"W/")
        .unwrap_or(current.as_bytes());
    let mut rest = bytes;
    let mut matched = false;
    while !rest.is_empty() {
        rest = rest.trim_ascii_start();
        if rest.starts_with(b",") {
            rest = &rest[1..];
            continue;
        }
        rest = rest.strip_prefix(b"W/").unwrap_or(rest);
        if !rest.starts_with(b"\"") {
            return false;
        }
        let Some(end) = rest[1..]
            .iter()
            .position(|byte| *byte == b'"')
            .map(|end| end + 1)
        else {
            return false;
        };
        if !rest[1..end]
            .iter()
            .all(|byte| *byte == 0x21 || (0x23..=0x7e).contains(byte) || *byte >= 0x80)
        {
            return false;
        }
        matched |= &rest[..=end] == current;
        rest = &rest[end + 1..];
        while rest.first().is_some_and(trim) {
            rest = &rest[1..];
        }
        if !rest.is_empty() {
            if !rest.starts_with(b",") {
                return false;
            }
            rest = &rest[1..];
        }
    }
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_and_contract_vary_field_validators_agree() {
        let compare = |name: &str| {
            let mut execution = gqlift::Vary::new();
            let inserted = execution.insert(name);
            let contract = gqlift_http_contract::vary_fields([name]);
            assert_eq!(inserted.is_ok(), contract.is_ok(), "{name:?}");
            if let Ok(contract) = contract {
                assert_eq!(
                    execution.iter().collect::<Vec<_>>(),
                    contract.iter().map(String::as_str).collect::<Vec<_>>(),
                    "{name:?}"
                );
            }
        };
        // Every ASCII byte, on its own and inside a name, pins the token grammar.
        for byte in 0..=127 {
            let character = char::from(byte);
            compare(&character.to_string());
            compare(&format!("X-{character}-Field"));
        }
        for name in [
            "",
            "*",
            "Accept-Language",
            "X-TENANT",
            "Accept, Origin",
            "é",
            "x-東京",
        ] {
            compare(name);
        }
    }

    #[test]
    fn conditional_matching_handles_weak_lists_wildcards_and_quoted_commas() {
        let current = HeaderValue::from_static("W/\"a,b\"");
        for value in [
            "*",
            "\"a,b\"",
            "W/\"a,b\"",
            "\"other\", W/\"a,b\"",
            ", ,\"a,b\",",
            " \tW/\"a,b\"\t ",
        ] {
            let headers = HeaderMap::from_iter([(header::IF_NONE_MATCH, value.parse().unwrap())]);
            assert!(not_modified(&headers, &current), "{value}");
        }
        for value in [
            "",
            "\"other\"",
            "w/\"a,b\"",
            "*, \"a,b\"",
            "\"a,b\", *",
            "\"a,b\" junk",
            "\"a,b",
            "\"a,b\", W/",
            "\"a,b\" \"other\"",
        ] {
            let headers = HeaderMap::from_iter([(header::IF_NONE_MATCH, value.parse().unwrap())]);
            assert!(!not_modified(&headers, &current), "{value}");
        }
        let mut headers = HeaderMap::new();
        headers.append(header::IF_NONE_MATCH, HeaderValue::from_static("\"other\""));
        headers.append(header::IF_NONE_MATCH, current.clone());
        assert!(not_modified(&headers, &current));
    }
}
