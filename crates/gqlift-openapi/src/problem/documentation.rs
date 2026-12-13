use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use serde_json::{Map, Value, json};

use super::{
    DEFAULT_ERROR_STATUSES, EndpointErrorFormat, EndpointErrorPolicy, EndpointProblem,
    STREAM_ERROR_STATUSES, reason,
};
use crate::{Document, Error};

impl EndpointErrorPolicy {
    pub(super) fn register_responses(
        &self,
        document: &mut Document,
        default_statuses: &[StatusCode],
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
