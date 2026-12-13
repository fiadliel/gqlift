use gqlift::contract::OperationType;
use serde_json::{Map, Value, json};

use super::{
    Document, EndpointMetadata,
    references::{output_component, rewrite, rewrite_output},
};
use crate::{Endpoint, Error, Method, OperationSchema};

impl Document {
    /// Describe a route using the same HTTP bindings as its request handler.
    /// The endpoint ID namespaces operation IDs and schema components.
    /// Pass `EndpointMetadata::default()` for no additional annotations.
    /// GraphQL descriptions are used unless overridden. Examples are `OpenAPI`
    /// Example Objects, not bare values; examples and headers are published as supplied.
    ///
    /// # Errors
    /// Rejects duplicate IDs/methods, ambiguous path templates, subscriptions,
    /// incompatible operation kinds or body bindings on GET, mismatched projections,
    /// invalid schemas, an error response entry for 200, unknown security schemes,
    /// and request-body examples on routes without a body. Registration failures
    /// are atomic.
    pub fn route<O: OperationType>(
        &mut self,
        method: Method,
        endpoint_id: &str,
        endpoint: &Endpoint<O>,
        metadata: EndpointMetadata,
    ) -> Result<(), Error> {
        if endpoint.stream_format().is_some() {
            return Err(Error::message(
                "Streaming endpoints require Document::route_stream with a stream problem schema"
                    .into(),
            ));
        }
        self.validate_route_metadata(endpoint, &metadata)?;
        self.register(method, endpoint_id, endpoint, None, metadata)
    }

    /// Describe a streaming subscription route with an explicit JSON Schema for
    /// terminal `problem` events (typically a `$ref` from
    /// [`crate::EndpointErrorPolicy::stream_problem_schema`] or
    /// [`crate::EndpointErrorPolicy::stream_problem_schema_for`]).
    ///
    /// # Errors
    /// Rejects non-streaming endpoints and the same contract/metadata violations as [`Self::route`].
    pub fn route_stream<O: OperationType>(
        &mut self,
        method: Method,
        endpoint_id: &str,
        endpoint: &Endpoint<O>,
        stream_problem_schema: &Value,
        metadata: EndpointMetadata,
    ) -> Result<(), Error> {
        if endpoint.stream_format().is_none() {
            return Err(gqlift_http_contract::Error::StreamingPolicy.into());
        }
        if !stream_problem_schema.is_object() && !stream_problem_schema.is_boolean() {
            return Err(Error::message(
                "Stream problem schemas must be objects or booleans".into(),
            ));
        }
        self.validate_route_metadata(endpoint, &metadata)?;
        self.register(
            method,
            endpoint_id,
            endpoint,
            Some(stream_problem_schema),
            metadata,
        )
    }

    fn validate_route_metadata<O: OperationType>(
        &self,
        endpoint: &Endpoint<O>,
        metadata: &EndpointMetadata,
    ) -> Result<(), Error> {
        if let Some(requirements) = &metadata.security {
            self.validate_security(requirements)?;
        }
        if !metadata.request_examples.is_empty() && !endpoint.has_body() {
            return Err(Error::message(
                "Request body examples require a body binding".into(),
            ));
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "Build all components before atomically registering the route."
    )]
    fn register<O: OperationType>(
        &mut self,
        method: Method,
        endpoint_id: &str,
        binding: &Endpoint<O>,
        stream_problem_schema: Option<&Value>,
        metadata: EndpointMetadata,
    ) -> Result<(), Error> {
        let operation = O::CONTRACT;
        let path = &binding.path;
        binding.validate_http()?;
        binding.validate_method(method)?;
        if endpoint_id.is_empty()
            || !endpoint_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(Error::message(
                "Endpoint IDs require ASCII letters, digits, underscores, or hyphens".into(),
            ));
        }
        if self.value["paths"]
            .get(path)
            .is_some_and(|item| item.get(method.openapi_key()).is_some())
            || self.endpoint_ids.contains(endpoint_id)
        {
            return Err(Error::message(
                "Duplicate endpoint path or endpoint ID".into(),
            ));
        }
        if self.value["paths"]
            .as_object()
            .unwrap()
            .keys()
            .any(|existing| existing != path && path_shape(existing) == path_shape(path))
        {
            return Err(Error::message("Ambiguous path templates".into()));
        }
        if let Some(status) = metadata
            .responses
            .keys()
            .find(|status| binding.reserves_response_status(status))
        {
            return Err(Error::ResponseOverride {
                status: status.clone(),
            });
        }
        let input_name = format!("{endpoint_id}.RequestBody");
        let output_name = format!("{endpoint_id}.ResponseBody");
        let (mut variables, branch_outputs, single_output, output_definitions, shared) = if binding
            .branches
            .is_empty()
        {
            let (schema, shared) = OperationSchema::with_components(
                operation,
                binding.projection.as_ref(),
                binding.on_null.is_some(),
                None,
            )?;
            let mut data = schema.data;
            let defs = data
                .as_object_mut()
                .and_then(|data| data.remove("$defs"))
                .and_then(|defs| match defs {
                    Value::Object(map) => Some(map),
                    _ => None,
                });
            (schema.variables, None, Some(data), defs, shared)
        } else {
            let projection = binding
                .projection
                .as_ref()
                .ok_or(Error::BranchRequiresProjection)?;
            let crate::schema::BranchComponents {
                variables,
                outputs,
                definitions: defs,
                shared,
            } = OperationSchema::with_branch_components(operation, projection, &binding.branches)?;
            (variables, Some(outputs), None, Some(defs), shared)
        };
        variables.as_object_mut().unwrap().remove("$schema");
        // Standalone input references resolve against the schema document root.
        // Once embedded, rewrite only adapter-generated input object references.
        let definitions = variables.as_object_mut().unwrap().remove("$defs").unwrap();
        let definitions = definitions.as_object().unwrap();
        let prefix = "#/components/schemas/";
        rewrite(&mut variables, prefix);
        let mut components = Map::new();
        for (name, definition) in definitions {
            let mut definition = definition.clone();
            rewrite(&mut definition, prefix);
            components.insert(name.clone(), definition);
        }
        let (mut parameters, body, body_required) = binding.describe(&variables, &components);
        let has_body = binding.has_body();
        if has_body {
            components.insert(input_name.clone(), body);
        }
        if let Some(definitions) = output_definitions {
            for (name, mut definition) in definitions {
                rewrite_output(&mut definition, endpoint_id, &shared);
                let name = output_component(&name, endpoint_id, &shared);
                if components
                    .get(&name)
                    .is_some_and(|existing| existing != &definition)
                {
                    return Err(Error::message(format!(
                        "Conflicting schema component: {name}"
                    )));
                }
                components.insert(name, definition);
            }
        }
        if let Some(outputs) = branch_outputs {
            for (status, mut data) in outputs {
                rewrite_output(&mut data, endpoint_id, &shared);
                components.insert(format!("{output_name}.{status}"), data);
            }
        } else if let Some(mut data) = single_output {
            rewrite_output(&mut data, endpoint_id, &shared);
            components.insert(output_name.clone(), data);
        }
        for (name, definition) in &components {
            if let Some(existing) = self.value["components"]["schemas"].get(name)
                && existing != definition
            {
                return Err(Error::message(format!(
                    "Conflicting schema component {name} between {} and endpoint {endpoint_id}",
                    self.component_owners[name]
                )));
            }
        }
        parameters.extend(binding.describe_request_headers());
        let mut responses = metadata.responses;
        if binding.branches.is_empty() {
            responses.extend(binding.describe_responses(&output_name, stream_problem_schema));
        } else {
            responses.extend(binding.describe_branch_responses(&output_name));
        }
        let mut endpoint = json!({"operationId":endpoint_id, "responses":responses});
        if !parameters.is_empty() {
            endpoint["parameters"] = json!(parameters);
        }
        if has_body {
            endpoint["requestBody"] = json!({"required":body_required,
                "content":{"application/json":{"schema":{"$ref":format!("#/components/schemas/{input_name}")}}}});
        }
        if let Some(description) = operation.description {
            endpoint["description"] = json!(description);
        }
        if let Some(summary) = metadata.summary {
            endpoint["summary"] = json!(summary);
        }
        if let Some(description) = metadata.description {
            endpoint["description"] = json!(description);
        }
        if !metadata.tags.is_empty() {
            endpoint["tags"] = json!(metadata.tags);
        }
        if metadata.deprecated {
            endpoint["deprecated"] = json!(true);
        }
        if let Some(security) = metadata.security {
            endpoint["security"] = json!(security);
        }
        if !metadata.request_examples.is_empty() {
            endpoint["requestBody"]["content"]["application/json"]["examples"] =
                json!(metadata.request_examples);
        }
        for name in components.keys() {
            self.component_owners
                .entry(name.clone())
                .or_insert_with(|| format!("endpoint {endpoint_id}"));
        }
        self.value["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .extend(components);
        let paths = self.value["paths"].as_object_mut().unwrap();
        paths.entry(path.clone()).or_insert_with(|| json!({}))[method.openapi_key()] = endpoint;
        self.endpoint_ids.insert(endpoint_id.into());
        if binding.stream_format().is_some() {
            self.value["openapi"] = json!("3.2.0");
        }
        Ok(())
    }
}

fn path_shape(path: &str) -> String {
    path.split('/')
        .map(|part| if part.starts_with('{') { "{}" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}
