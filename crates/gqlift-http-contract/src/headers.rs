use std::collections::BTreeSet;

use http::header;
use serde_json::{Map, Value};

use crate::Error;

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

fn reserved_request(name: &header::HeaderName) -> bool {
    matches!(
        *name,
        header::ACCEPT | header::AUTHORIZATION | header::COOKIE | header::CONTENT_TYPE
    )
}

pub(crate) fn binding_name(name: &str) -> Result<header::HeaderName, Error> {
    let parsed = header::HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| Error::InvalidHeaderName { name: name.into() })?;
    if name == "*"
        || reserved_request(&parsed)
        || matches!(
            parsed,
            header::CONTENT_LENGTH
                | header::TRANSFER_ENCODING
                | header::CONNECTION
                | header::HOST
                | header::UPGRADE
                | header::TRAILER
                | header::TE
                | header::PROXY_AUTHORIZATION
                | header::EXPECT
        )
    {
        return Err(Error::ReservedHeader { name: name.into() });
    }
    Ok(parsed)
}

/// Validate bound header names against other request parameter declarations.
///
/// # Errors
/// A bound header cannot also be declared manually or owned by conditional GET.
pub fn validate_bound_headers<'a>(
    names: impl IntoIterator<Item = &'a str>,
    declared: &Map<String, Value>,
    conditional_get: bool,
) -> Result<(), Error> {
    for name in names {
        if declared.keys().any(|key| key.eq_ignore_ascii_case(name)) {
            return Err(Error::DuplicateHeader { name: name.into() });
        }
        if conditional_get && name.eq_ignore_ascii_case("if-none-match") {
            return Err(Error::ConditionalGetPolicy);
        }
    }
    Ok(())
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
        if !request
            && matches!(
                parsed,
                header::CONTENT_TYPE | header::CONTENT_LENGTH | header::TRANSFER_ENCODING
            )
            || request && reserved_request(&parsed)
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
