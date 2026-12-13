use std::collections::{BTreeMap, BTreeSet};

use gqlift::contract::OperationType;
use serde_json::{Map, Value, json};

use super::{Endpoint, Error, Method, OperationSchema};

/// Alternative security requirements (OR); all schemes within each map are required.
/// Values are OAuth/OpenID scope names, or empty lists for other schemes.
pub type SecurityRequirements = Vec<BTreeMap<String, Vec<String>>>;

/// `OpenAPI` annotations for one route. These do not change execution or HTTP behavior.
#[derive(Clone, Debug, Default)]
pub struct EndpointMetadata {
    /// Additional application/middleware Response Objects keyed by status or `default`.
    /// Declared endpoint responses and 2xx keys/ranges cannot be replaced.
    pub responses: Map<String, Value>,
    /// Short operation summary.
    pub summary: Option<String>,
    /// Override the GraphQL operation description, including with an empty string.
    pub description: Option<String>,
    /// Operation grouping tags.
    pub tags: Vec<String>,
    /// Mark the endpoint deprecated, independently of selected field deprecations.
    pub deprecated: bool,
    /// None inherits document security; an empty list explicitly documents public access.
    pub security: Option<SecurityRequirements>,
    /// Named `OpenAPI` Example Objects for the JSON request body.
    pub request_examples: Map<String, Value>,
}

/// An `OpenAPI` document for application-owned fixed HTTP routes.
///
/// Register the same operations and projections as the application's handlers.
/// This describes routes; it does not mount them or change GraphQL HTTP policy.
#[derive(Clone)]
pub struct Document {
    value: Value,
    endpoint_ids: BTreeSet<String>,
    component_owners: BTreeMap<String, String>,
}

impl Document {
    /// Whether any fixed-endpoint operations have been registered.
    /// Document metadata and reusable components do not count as routes.
    #[must_use]
    pub fn has_routes(&self) -> bool {
        !self.endpoint_ids.is_empty()
    }

    /// Create an `OpenAPI` 3.1 document with no endpoints.
    #[must_use]
    pub fn new(title: &str, version: &str) -> Self {
        Self {
            value: json!({"openapi":"3.1.0", "info":{"title":title,"version":version},
            "paths":{}, "components":{"schemas":{}}}),
            endpoint_ids: BTreeSet::new(),
            component_owners: BTreeMap::new(),
        }
    }

    /// Set the API description.
    pub fn description(&mut self, description: &str) -> &mut Self {
        self.value["info"]["description"] = json!(description);
        self
    }

    /// Append a server URL. Relative URLs are allowed by `OpenAPI`.
    /// Published as supplied, without URL or nonempty-string validation.
    #[allow(
        clippy::missing_panics_doc,
        reason = "Document owns its JSON structure; callers cannot mutate its object/array invariants."
    )]
    pub fn server(&mut self, url: &str) -> &mut Self {
        self.value
            .as_object_mut()
            .unwrap()
            .entry("servers")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap()
            .push(json!({"url":url}));
        self
    }

    /// Add or replace a tag description, retaining its position in the tag list.
    /// Names and descriptions are published as supplied, including empty strings.
    #[allow(
        clippy::missing_panics_doc,
        reason = "Document owns its JSON structure; callers cannot mutate its object/array invariants."
    )]
    pub fn tag(&mut self, name: &str, description: &str) -> &mut Self {
        let tags = self
            .value
            .as_object_mut()
            .unwrap()
            .entry("tags")
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .unwrap();
        let tag = json!({"name":name, "description":description});
        if let Some(existing) = tags.iter_mut().find(|tag| tag["name"] == name) {
            *existing = tag;
        } else {
            tags.push(tag);
        }
        self
    }

    /// Add or replace an `OpenAPI` Security Scheme Object. This does not enforce authentication.
    ///
    /// # Errors
    /// Rejects empty names and values that are not objects. Full `OpenAPI` validation
    /// of the supplied object remains the caller's responsibility.
    #[allow(
        clippy::missing_panics_doc,
        reason = "Document owns its JSON structure; callers cannot mutate its object/array invariants."
    )]
    pub fn security_scheme(&mut self, name: &str, scheme: Value) -> Result<&mut Self, Error> {
        if name.is_empty() || !scheme.is_object() {
            return Err(Error::message(
                "Security schemes require a name and an object".into(),
            ));
        }
        self.value["components"]
            .as_object_mut()
            .unwrap()
            .entry("securitySchemes")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .unwrap()
            .insert(name.into(), scheme);
        Ok(self)
    }

    /// Register an application-owned schema, for example a shared error body.
    /// References in supplied schemas are published as supplied.
    ///
    /// # Errors
    /// Rejects invalid component names, non-schema values, and conflicting definitions.
    /// Identical definitions can be registered more than once. Full schema validation
    /// remains the caller's responsibility.
    #[allow(
        clippy::missing_panics_doc,
        reason = "Document owns its JSON object invariants."
    )]
    pub fn component(&mut self, name: &str, schema: Value) -> Result<&mut Self, Error> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(Error::message(
                "Schema component names must match [A-Za-z0-9._-]+".into(),
            ));
        }
        if !schema.is_object() && !schema.is_boolean() {
            return Err(Error::message(
                "Schema components must be objects or booleans".into(),
            ));
        }
        if let Some(existing) = self.value["components"]["schemas"].get(name)
            && existing != &schema
        {
            return Err(Error::message(format!(
                "Conflicting schema component: {name}"
            )));
        }
        self.value["components"]["schemas"]
            .as_object_mut()
            .unwrap()
            .insert(name.into(), schema);
        self.component_owners
            .entry(name.into())
            .or_insert_with(|| "application component".into());
        Ok(self)
    }

    /// Register a reusable `OpenAPI` response object in `components/responses`.
    ///
    /// You can register the same definition more than once. [`Self::into_json`]
    /// checks local schema and response references when you export the document.
    /// You must validate the remaining `OpenAPI` requirements.
    ///
    /// # Errors
    /// Returns an error if the component name is invalid, the value is not an
    /// object, or an existing component with the same name has a different
    /// definition.
    #[allow(
        clippy::missing_panics_doc,
        reason = "Document methods preserve the JSON object structure."
    )]
    pub fn response_component(&mut self, name: &str, response: Value) -> Result<&mut Self, Error> {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(Error::message(
                "Response component names must match [A-Za-z0-9._-]+".into(),
            ));
        }
        if !response.is_object() {
            return Err(Error::message("Response components must be objects".into()));
        }
        let responses = self.value["components"]
            .as_object_mut()
            .unwrap()
            .entry("responses")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .unwrap();
        if let Some(existing) = responses.get(name)
            && existing != &response
        {
            return Err(Error::message(format!(
                "Conflicting response component: {name}"
            )));
        }
        responses.insert(name.into(), response);
        Ok(self)
    }

    pub(crate) fn response_component_value(&self, name: &str) -> Option<&Value> {
        self.value["components"].get("responses")?.get(name)
    }

    /// Set security defaults for all routes without an explicit override, including
    /// previously registered routes. An empty list documents public access.
    ///
    /// # Errors
    /// Rejects requirements naming schemes that have not been registered.
    pub fn security(
        &mut self,
        requirements: &[BTreeMap<String, Vec<String>>],
    ) -> Result<&mut Self, Error> {
        self.validate_security(requirements)?;
        self.value["security"] = json!(requirements);
        Ok(self)
    }

    fn validate_security(
        &self,
        requirements: &[BTreeMap<String, Vec<String>>],
    ) -> Result<(), Error> {
        for requirement in requirements {
            for name in requirement.keys() {
                if self.value["components"]["securitySchemes"]
                    .get(name)
                    .is_none()
                {
                    return Err(Error::message(format!("Unknown security scheme: {name}")));
                }
            }
        }
        Ok(())
    }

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

    /// Export the document after checking local schema and response references.
    ///
    /// You can reference components before registering them. All local schema
    /// and response references must resolve when you call this method. Validate
    /// external references and other `OpenAPI` or JSON Schema requirements
    /// separately.
    ///
    /// # Errors
    /// Returns an error if a local schema or response reference points to a
    /// missing component or a missing value within a component.
    pub fn into_json(mut self) -> Result<Value, Error> {
        let mut references = BTreeSet::new();
        if let Some(schemas) = self.value["components"]["schemas"].as_object_mut() {
            for schema in schemas.values_mut() {
                schema_references(schema, &mut references);
            }
        }
        if let Some(responses) = self.value["components"]
            .get_mut("responses")
            .and_then(Value::as_object_mut)
        {
            for response in responses.values_mut() {
                route_references(response, &mut references);
            }
        }
        if let Some(paths) = self.value["paths"].as_object_mut() {
            for path in paths.values_mut().filter_map(Value::as_object_mut) {
                for operation in path.values_mut() {
                    route_references(operation, &mut references);
                }
            }
        }
        for reference in references {
            let pointer = reference_pointer(&reference);
            if pointer
                .as_deref()
                .and_then(|pointer| self.value.pointer(pointer))
                .is_none()
            {
                let kind = if reference.starts_with("#/components/responses/") {
                    "response"
                } else {
                    "schema"
                };
                return Err(Error::message(format!(
                    "Unresolved {kind} component reference: {reference}"
                )));
            }
        }
        Ok(self.value)
    }
}

// URI-fragment decoding precedes JSON Pointer decoding (handled by Value::pointer).
fn reference_pointer(reference: &str) -> Option<String> {
    let mut bytes = reference.strip_prefix('#')?.bytes();
    let mut pointer = Vec::new();
    while let Some(byte) = bytes.next() {
        let byte = if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()?
        } else {
            byte
        };
        pointer.push(byte);
    }
    String::from_utf8(pointer).ok()
}

// Inspect schema positions, not literal examples/defaults or maps of property names.
fn schema_references(schema: &mut Value, references: &mut BTreeSet<String>) {
    super::schema::visit_schema(schema, &mut |object| {
        if let Some(Value::String(reference)) = object.get("$ref") {
            component_reference(reference, references);
        }
        if let Some(mapping) = object
            .get("discriminator")
            .and_then(|value| value.get("mapping"))
            .and_then(Value::as_object)
        {
            for reference in mapping.values().filter_map(Value::as_str) {
                component_reference(reference, references);
            }
        }
    });
}

fn component_reference(reference: &str, references: &mut BTreeSet<String>) {
    if reference.starts_with("#/components/schemas/") {
        references.insert(reference.into());
    }
}

fn path_shape(path: &str) -> String {
    path.split('/')
        .map(|part| if part.starts_with('{') { "{}" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

fn route_references(value: &mut Value, references: &mut BTreeSet<String>) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    if let Some(Value::String(reference)) = object.get("$ref")
        && reference.starts_with("#/components/responses/")
    {
        references.insert(reference.clone());
    }
    for (key, value) in object {
        match key.as_str() {
            "schema" | "itemSchema" => schema_references(value, references),
            "parameters" => {
                if let Some(parameters) = value.as_array_mut() {
                    for parameter in parameters {
                        route_references(parameter, references);
                    }
                }
            }
            "requestBody" => route_references(value, references),
            "responses" | "headers" | "content" => {
                if let Some(entries) = value.as_object_mut() {
                    for entry in entries.values_mut() {
                        route_references(entry, references);
                    }
                }
            }
            _ => {}
        }
    }
}

fn rewrite(value: &mut Value, prefix: &str) {
    super::schema::visit_schema(value, &mut |object| {
        if let Some(Value::String(reference)) = object.get_mut("$ref")
            && let Some(name) = reference.strip_prefix("#/$defs/")
        {
            *reference = format!("{prefix}{name}");
        }
    });
}

fn output_component(name: &str, endpoint_id: &str, shared: &BTreeSet<String>) -> String {
    // Check shared names first: only generated fragment-scope names may reach the split below.
    if shared.contains(name) {
        return name.into();
    }
    // Fragment names are GraphQL identifiers (no dots). Internal fragment-scope
    // prefixes distinguish their generated discriminator targets from endpoint scopes.
    if let Some(name) = name.strip_prefix("Fragment.") {
        let (fragment, generated) = name.split_once('.').expect("generated fragment scope");
        format!("{fragment}.Fragment.{generated}")
    } else if !name.contains('.') {
        name.into()
    } else {
        format!("{endpoint_id}.{name}")
    }
}

fn rewrite_output(value: &mut Value, endpoint_id: &str, shared: &BTreeSet<String>) {
    super::schema::visit_schema(value, &mut |object| {
        let relocate = |reference: &mut Value| {
            if let Some(name) = reference.as_str().and_then(|s| s.strip_prefix("#/$defs/")) {
                *reference = json!(format!(
                    "#/components/schemas/{}",
                    output_component(name, endpoint_id, shared)
                ));
            }
        };
        if let Some(reference) = object.get_mut("$ref") {
            relocate(reference);
        }
        if let Some(mapping) = object
            .get_mut("discriminator")
            .and_then(|d| d.get_mut("mapping"))
            .and_then(Value::as_object_mut)
        {
            for reference in mapping.values_mut() {
                relocate(reference);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_export_allows_forward_recursive_and_external_references() {
        let mut document = Document::new("Test", "1");
        document
            .component(
                "First",
                json!({
                    "properties": {
                        "next": {"$ref":"#/components/schemas/%53econd"},
                        "external": {"$ref":"https://example.test/schema.json"}
                    },
                    "default":{"$ref":"#/components/schemas/Literal"},
                    "examples":[{"$ref":"#/components/schemas/Literal"}]
                }),
            )
            .unwrap();
        document
            .component("Second", json!({"$ref":"#/components/schemas/First"}))
            .unwrap();
        assert!(document.into_json().is_ok());
    }

    #[test]
    fn checked_export_resolves_complete_nested_pointers() {
        let target = json!({
            "properties": {"a/b~c": {"type":"string"}, "café": false},
            "oneOf": [{"type":"string"}, {"type":"integer"}]
        });
        for suffix in ["properties/a~1b~0c", "properties/caf%C3%A9", "oneOf/1"] {
            let mut document = Document::new("Test", "1");
            document.component("Target", target.clone()).unwrap();
            document
                .component(
                    "Source",
                    json!({
                        "$ref":format!("#/components/schemas/Target/{suffix}")
                    }),
                )
                .unwrap();
            assert!(document.into_json().is_ok(), "{suffix}");
        }
        for suffix in [
            "properties/missing",
            "oneOf/2",
            "oneOf/01",
            "properties/%GG",
            "properties/%FF",
        ] {
            let mut document = Document::new("Test", "1");
            document.component("Target", target.clone()).unwrap();
            let reference = format!("#/components/schemas/Target/{suffix}");
            document
                .component("Source", json!({"$ref":reference}))
                .unwrap();
            assert_eq!(
                document.into_json().unwrap_err().to_string(),
                format!("Unresolved schema component reference: {reference}")
            );
        }
    }

    #[test]
    fn checked_export_rejects_missing_components_in_schemas_and_routes() {
        let missing = json!({"$ref":"#/components/schemas/Missing"});
        for schema in [
            missing.clone(),
            json!({"items":missing}),
            json!({"discriminator":{"mapping":{"Missing":"#/components/schemas/Missing"}}}),
        ] {
            let mut document = Document::new("Test", "1");
            document.component("Root", schema).unwrap();
            assert_eq!(
                document.into_json().unwrap_err().to_string(),
                "Unresolved schema component reference: #/components/schemas/Missing"
            );
        }
        for operation in [
            json!({"responses":{"200":{"content":{"text/event-stream":{"itemSchema":{"properties":{"data":{"contentSchema":missing}}}}}}}}),
            json!({"responses":{"400":{"content":{"application/json":{"schema":missing}}}}}),
            json!({"responses":{"200":{"headers":{"X-Request-Id":{"schema":missing}}}}}),
            json!({"requestBody":{"content":{"application/json":{"schema":missing}}}}),
            json!({"parameters":[{"schema":missing}]}),
        ] {
            let mut document = Document::new("Test", "1");
            document.value["paths"] = json!({"/test":{"post":operation}});
            assert_eq!(
                document.into_json().unwrap_err().to_string(),
                "Unresolved schema component reference: #/components/schemas/Missing"
            );
        }
        let mut document = Document::new("Test", "1");
        document.value["paths"] = json!({"/test":{"post":{"responses":{"200":{
            "content":{"application/json":{"schema":{"type":"object"},
                "example":{"schema":missing}, "examples":{"a":{"value":missing}}}},
            "x-custom":{"schema":missing}
        }}}}});
        assert!(document.into_json().is_ok());
    }

    #[test]
    fn schema_positions_are_distinct_from_literal_data_and_property_names() {
        let mut schema = json!({
            "properties": {"default": {"$ref": "#/$defs/Filter"}},
            "default": {"$ref": "#/$defs/literal"}
        });
        rewrite(&mut schema, "#/components/schemas/Input.");
        assert_eq!(
            schema["properties"]["default"]["$ref"],
            "#/components/schemas/Input.Filter"
        );
        assert_eq!(schema["default"]["$ref"], "#/$defs/literal");
        let mut scalars = super::super::ScalarSchemas::default();
        let literal = json!({"type":"object", "properties":{"$ref":{"type":"string"}},
            "default":{"$ref":"ordinary data"}});
        scalars.insert("Literal", literal.clone(), literal).unwrap();
        assert!(
            scalars
                .insert("Reference", schema, Value::Bool(true))
                .is_err()
        );
    }

    #[test]
    fn response_components_validate_names_conflicts_and_references() {
        let mut document = Document::new("Test", "1");
        assert!(
            document
                .response_component("", json!({"description": "Empty"}))
                .is_err()
        );
        assert!(
            document
                .response_component("bad/name", json!({"description": "Slash"}))
                .is_err()
        );
        assert!(
            document
                .response_component("NotObject", json!(true))
                .is_err()
        );

        let response = json!({
            "description": "Unauthorized",
            "content": {
                "application/problem+json": {
                    "schema": {"$ref": "#/components/schemas/Problem401"}
                }
            }
        });
        document
            .response_component("Unauthorized", response.clone())
            .unwrap();
        // Registering the same definition again succeeds.
        document
            .response_component("Unauthorized", response)
            .unwrap();
        // Registering a different definition with the same name fails.
        assert!(
            document
                .response_component("Unauthorized", json!({"description": "Different"}))
                .is_err()
        );

        // Export fails if a response component references a missing schema.
        let missing_schema = document.clone();
        assert_eq!(
            missing_schema.into_json().unwrap_err().to_string(),
            "Unresolved schema component reference: #/components/schemas/Problem401"
        );

        // Export succeeds after registering the missing schema.
        document
            .component("Problem401", json!({"type": "object"}))
            .unwrap();
        document.value["paths"] = json!({
            "/items": {
                "get": {
                    "responses": {
                        "401": {"$ref": "#/components/responses/Unauthorized"}
                    }
                }
            }
        });
        assert!(document.clone().into_json().is_ok());

        // Export fails if a route references a missing response component.
        document.value["paths"]["/items"]["get"]["responses"]["429"] =
            json!({"$ref": "#/components/responses/MissingResponse"});
        assert_eq!(
            document.into_json().unwrap_err().to_string(),
            "Unresolved response component reference: #/components/responses/MissingResponse"
        );
    }
}
