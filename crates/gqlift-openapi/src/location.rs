//! Validate and render Location templates from completed projected fields.

use gqlift::contract::{ResponseFieldValues, Type};
use http::{HeaderMap, HeaderValue, header};

use crate::{Endpoint, Error, Response};

fn invalid(reason: impl Into<String>) -> Error {
    gqlift_http_contract::Error::LocationTemplate {
        reason: reason.into(),
    }
    .into()
}

impl<O: gqlift::contract::OperationType> Endpoint<O> {
    pub(crate) fn validate_locations(&self) -> Result<(), Error> {
        for (response, branch) in self
            .responses
            .iter()
            .map(|response| (response, None))
            .chain(
                self.branches
                    .iter()
                    .map(|branch| (&branch.response, Some(branch.type_name.as_str()))),
            )
        {
            let names = response.location_fields()?;
            if names.is_empty() {
                continue;
            }
            let projection = self
                .projection
                .as_ref()
                .ok_or_else(|| invalid("Location placeholders require a root object projection"))?;
            let ty = match &projection.descriptor().ty {
                Type::Nullable(inner) if self.on_null.is_some() => inner,
                ty => ty,
            };
            let variants = match ty {
                Type::Object(object) => std::slice::from_ref(*object),
                Type::Abstract(variants) => *variants,
                _ => {
                    return Err(invalid(
                        "Location placeholders require a non-null object projection or an on_null response",
                    ));
                }
            };
            for variant in variants
                .iter()
                .filter(|variant| branch.is_none_or(|name| variant.name == name))
            {
                for name in &names {
                    let field = variant
                        .fields
                        .iter()
                        .find(|field| field.name == *name)
                        .ok_or_else(|| {
                            invalid(format!(
                                "Location field {name:?} is not selected by {}'s projection",
                                O::CONTRACT.name
                            ))
                        })?;
                    if field.conditional
                        || !matches!(
                            field.ty,
                            Type::Scalar("ID" | "String" | "Int" | "Boolean") | Type::Enum { .. }
                        )
                    {
                        return Err(invalid(format!(
                            "Location field {name:?} must be an unconditional, non-null ID, String, Int, Boolean, or enum in {}",
                            variant.name
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) fn location_fields(&self) -> ResponseFieldValues {
        self.responses
            .iter()
            .chain(self.branches.iter().map(|branch| &branch.response))
            .filter_map(|response| response.location.as_ref())
            .flat_map(|template| gqlift_http_contract::placeholders(template).unwrap_or_default())
            .map(|name| (name.to_owned(), None))
            .collect()
    }
}

pub(crate) fn apply(
    response: &Response,
    fields: &ResponseFieldValues,
    headers: &mut HeaderMap,
) -> Result<(), Error> {
    let Some(template) = &response.location else {
        return Ok(());
    };
    if headers.contains_key(header::LOCATION) {
        return Err(invalid("Location is owned by the response template"));
    }
    let mut location = String::new();
    for (index, segment) in template.split('/').enumerate() {
        if index != 0 {
            location.push('/');
        }
        if let Some(name) = segment
            .strip_prefix('{')
            .and_then(|name| name.strip_suffix('}'))
        {
            let value = fields.get(name).and_then(Option::as_deref).ok_or_else(|| {
                invalid(format!(
                    "Location field {name:?} has no completed primitive value"
                ))
            })?;
            // Encode separators, reserved characters, UTF-8 bytes, and dot-only
            // segments so a field value cannot change the path structure.
            for byte in value.bytes() {
                if byte.is_ascii_alphanumeric()
                    || b"-_~".contains(&byte)
                    || byte == b'.' && value != "." && value != ".."
                {
                    location.push(char::from(byte));
                } else {
                    use std::fmt::Write;
                    write!(location, "%{byte:02X}").expect("writing to String");
                }
            }
        } else {
            location.push_str(segment);
        }
    }
    // An empty first placeholder can turn a valid template into a network-path reference.
    if !location.starts_with('/') || location.starts_with("//") {
        return Err(invalid("Rendered Location must start with a single slash"));
    }
    headers.insert(
        header::LOCATION,
        HeaderValue::from_str(&location).map_err(|error| invalid(error.to_string()))?,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_checks_the_leading_slash_after_substitution() {
        let fields = ResponseFieldValues::from([("name".into(), Some(String::new()))]);
        let mut headers = HeaderMap::new();
        let response = Response::json(201).location("/{name}/people");
        response.location_fields().unwrap();
        assert!(matches!(
            apply(&response, &fields, &mut headers),
            Err(Error::Contract {
                source: gqlift_http_contract::Error::LocationTemplate { .. }
            })
        ));
        assert!(!headers.contains_key(header::LOCATION));

        for (template, expected) in [
            ("/{name}", "/"),
            ("/people/{name}/details", "/people//details"),
        ] {
            let mut headers = HeaderMap::new();
            apply(
                &Response::json(201).location(template),
                &fields,
                &mut headers,
            )
            .unwrap();
            assert_eq!(headers[header::LOCATION], expected);
        }
    }
}
