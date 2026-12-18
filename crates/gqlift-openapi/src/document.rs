mod references;
mod routes;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::Error;

/// Alternative security requirements (OR); all schemes within each map are required.
/// Values are OAuth/OpenID scope names, or empty lists for other schemes.
pub type SecurityRequirements = Vec<BTreeMap<String, Vec<String>>>;

/// `OpenAPI` annotations for one route. These do not change execution or HTTP behavior.
///
/// The builder appends tags in order and merges responses and request examples
/// by key. Both singular and plural setters accumulate entries. For repeated
/// keys, the last value wins. All other fields can be set only once.
#[derive(Clone, Debug, bon::Builder)]
#[non_exhaustive]
pub struct EndpointMetadata {
    /// Additional application/middleware Response Objects keyed by status or `default`.
    /// Declared endpoint responses and 2xx keys/ranges cannot be replaced.
    #[builder(field)]
    pub responses: Map<String, Value>,
    /// Operation grouping tags.
    #[builder(field)]
    pub tags: Vec<String>,
    /// Named `OpenAPI` Example Objects for the JSON request body.
    #[builder(field)]
    pub request_examples: Map<String, Value>,
    /// Short operation summary.
    #[builder(into)]
    pub summary: Option<String>,
    /// Override the GraphQL operation description, including with an empty string.
    #[builder(into)]
    pub description: Option<String>,
    /// Mark the endpoint deprecated, independently of selected field deprecations.
    #[builder(default)]
    pub deprecated: bool,
    /// None inherits document security. An empty list explicitly documents public access.
    pub security: Option<SecurityRequirements>,
}

impl Default for EndpointMetadata {
    fn default() -> Self {
        Self::builder().build()
    }
}

impl<S: endpoint_metadata_builder::State> EndpointMetadataBuilder<S> {
    /// Append a grouping tag in declaration order.
    pub fn tag(mut self, tag: impl Into<String>) -> Self {
        self.tags.push(tag.into());
        self
    }

    /// Append grouping tags in iteration order.
    pub fn tags(mut self, tags: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.tags.extend(tags.into_iter().map(Into::into));
        self
    }

    /// Add an application response, replacing any previous entry for this status.
    pub fn response(mut self, status: impl Into<String>, response: Value) -> Self {
        self.responses.insert(status.into(), response);
        self
    }

    /// Merge application responses, replacing earlier entries for the same status.
    pub fn responses(
        mut self,
        responses: impl IntoIterator<Item = (impl Into<String>, Value)>,
    ) -> Self {
        self.responses.extend(
            responses
                .into_iter()
                .map(|(status, response)| (status.into(), response)),
        );
        self
    }

    /// Add a request body example, replacing any previous example with this name.
    pub fn request_example(mut self, name: impl Into<String>, example: Value) -> Self {
        self.request_examples.insert(name.into(), example);
        self
    }

    /// Merge request body examples, replacing earlier entries with the same name.
    pub fn request_examples(
        mut self,
        examples: impl IntoIterator<Item = (impl Into<String>, Value)>,
    ) -> Self {
        self.request_examples.extend(
            examples
                .into_iter()
                .map(|(name, example)| (name.into(), example)),
        );
        self
    }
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
}
