//! Combine application errors and streaming content negotiation in a single 406 response.

use http::StatusCode;
use serde_json::{Map, Value, json};

use super::{EndpointErrorFormat, EndpointErrorPolicy, EndpointProblem, reason};
use crate::{Document, Error};

impl EndpointErrorPolicy {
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
