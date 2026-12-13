use std::marker::PhantomData;

use gqlift::{
    CachePolicy,
    contract::{OperationType, Projection},
    operation::Kind,
};
use gqlift_openapi::{ObjectInput, OperationSchema};
use serde::Serialize;
use serde_json::Value;

use crate::Error;

/// Optional behavioral hints attached to an MCP tool definition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    /// Human-readable title for display in clients.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether the tool does not modify its environment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    /// Whether the tool may perform destructive updates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    /// Whether calling the tool repeatedly with the same arguments has no additional effect.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    /// Whether the tool interacts with external entities outside a closed domain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// Static MCP tool metadata derived from a compiled operation contract.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    /// Unique tool name exposed in `tools/list` and `tools/call`.
    pub name: String,
    /// Optional human-readable display title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Description from `operations.graphql` or an explicit override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema 2020-12 describing the tool's input arguments object.
    pub input_schema: Value,
    /// JSON Schema 2020-12 describing the tool's structured output.
    ///
    /// Under MCP `2026-07-28` (SEP-2106), output schemas may describe any JSON
    /// value type (objects, arrays, or scalars).
    pub output_schema: Value,
    /// Behavioral annotations inferred from operation kind and explicit overrides.
    pub annotations: ToolAnnotations,
}

/// Configured registration for one compiled GraphQL operation as an MCP tool.
pub struct Tool<O: OperationType> {
    name: String,
    title: Option<String>,
    description: Option<String>,
    projection: Option<Projection>,
    input_root: Option<ObjectInput>,
    on_null: Option<String>,
    annotations: ToolAnnotations,
    operation: PhantomData<fn() -> O>,
}

pub(crate) struct ToolParts {
    pub definition: ToolDefinition,
    pub projection: Option<Projection>,
    pub input_root: Option<ObjectInput>,
    pub on_null: Option<String>,
}

impl<O: OperationType> Default for Tool<O> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O: OperationType> Tool<O> {
    /// Start configuring an MCP tool from a compiled operation's `CONTRACT`.
    ///
    /// Defaults the tool name to `O::CONTRACT.name`, description to
    /// `O::CONTRACT.description`, and `read_only_hint` to `true` for queries
    /// and `false` for mutations.
    #[must_use]
    pub fn new() -> Self {
        let contract = O::CONTRACT;
        let read_only = matches!(contract.kind, Kind::Query);
        Self {
            name: contract.name.to_owned(),
            title: None,
            description: contract.description.map(str::to_owned),
            projection: None,
            input_root: None,
            on_null: None,
            annotations: ToolAnnotations {
                title: None,
                read_only_hint: Some(read_only),
                destructive_hint: if read_only { Some(false) } else { None },
                idempotent_hint: if read_only { Some(true) } else { None },
                open_world_hint: None,
            },
            operation: PhantomData,
        }
    }

    /// Override the exposed MCP tool name.
    #[must_use]
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Set a human-readable display title.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        let title = title.into();
        self.title = Some(title.clone());
        self.annotations.title = Some(title);
        self
    }

    /// Override the tool description from `operations.graphql`.
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Expose the fields of one input object as top-level tool arguments.
    ///
    /// By default, each GraphQL variable is a tool argument. For an operation
    /// with `$input: UpdatePersonInput!`, call `.input_root("input")?` to accept
    /// `{"id":"1","name":"Ada"}` in `params.arguments`. The schema in `tools/list`,
    /// error messages and `inputPath` use the same field names.
    ///
    /// Empty arguments supply `{}`. Field defaults apply, but the variable is
    /// always present. Keep the default binding if clients need to omit the
    /// whole variable or pass `null`. To change the output, use [`Self::project`].
    ///
    /// # Errors
    /// Returns [`Error::InvalidInputRoot`] unless `name` matches the operation's
    /// only variable and that variable has an input object type. Omit the `$`.
    pub fn input_root(mut self, name: &str) -> Result<Self, Error> {
        let root = match O::CONTRACT.variables {
            [variable] if variable.name == name => ObjectInput::new(variable),
            _ => None,
        };
        self.input_root = Some(root.ok_or_else(|| Error::InvalidInputRoot {
            variable: name.to_owned(),
        })?);
        Ok(self)
    }

    /// Project an unconditional root response key instead of returning the full
    /// GraphQL data object.
    ///
    /// # Errors
    /// Rejects unknown or conditional root fields.
    pub fn project(mut self, key: &str) -> Result<Self, Error> {
        self.projection = Some(Projection::field(O::CONTRACT, key)?);
        Ok(self)
    }

    /// Return a `not_found` tool error when a successful projection yields null.
    ///
    /// By default, a null result succeeds. Use `.project("person")?.on_null("Person not found.")`
    /// to return `isError: true` with that public message. Registration fails if
    /// you omit [`Self::project`] or select a non-nullable field.
    #[must_use]
    pub fn on_null(mut self, message: impl Into<String>) -> Self {
        self.on_null = Some(message.into());
        self
    }

    /// Override the `readOnlyHint` annotation.
    #[must_use]
    pub fn read_only(mut self, value: bool) -> Self {
        self.annotations.read_only_hint = Some(value);
        self
    }

    /// Set the `destructiveHint` annotation.
    #[must_use]
    pub fn destructive(mut self, value: bool) -> Self {
        self.annotations.destructive_hint = Some(value);
        self
    }

    /// Set the `idempotentHint` annotation.
    #[must_use]
    pub fn idempotent(mut self, value: bool) -> Self {
        self.annotations.idempotent_hint = Some(value);
        self
    }

    /// Set the `openWorldHint` annotation.
    #[must_use]
    pub fn open_world(mut self, value: bool) -> Self {
        self.annotations.open_world_hint = Some(value);
        self
    }

    /// Validate the operation contract and materialize its MCP `ToolDefinition`.
    ///
    /// # Errors
    /// Rejects subscriptions, empty names, or unrepresentable scalar schemas.
    pub(crate) fn into_parts(self) -> Result<ToolParts, Error> {
        let contract = O::CONTRACT;
        if matches!(contract.kind, Kind::Subscription) {
            return Err(Error::UnsupportedOperationKind {
                operation: contract.name,
            });
        }
        if self.name.trim().is_empty() {
            return Err(Error::EmptyName);
        }
        let schema = if self.on_null.is_some() {
            let projection = self
                .projection
                .as_ref()
                .ok_or(gqlift_openapi::Error::OnNullRequiresNullableProjection)?;
            OperationSchema::non_null_projection(projection)?
        } else {
            OperationSchema::with_projection(contract, self.projection.as_ref())?
        };
        let mut input_schema = schema.variables;
        if let Some(root) = self.input_root {
            // Retain definitions for recursive fields and nested input objects.
            let mut flat = input_schema["$defs"][root.object_name()].clone();
            flat["type"] = Value::from("object");
            flat["$schema"] = input_schema["$schema"].take();
            flat["$defs"] = input_schema["$defs"].take();
            if let Some(description) = input_schema["properties"][root.name()].get("description") {
                flat["description"] = description.clone();
            }
            input_schema = flat;
        }
        let definition = ToolDefinition {
            name: self.name,
            title: self.title,
            description: self.description,
            input_schema,
            output_schema: schema.data,
            annotations: self.annotations,
        };
        Ok(ToolParts {
            definition,
            projection: self.projection,
            input_root: self.input_root,
            on_null: self.on_null,
        })
    }
}

/// Owned successful output from executing a registered MCP tool.
///
/// The stateless JSON-RPC dispatcher encodes `body` as both text and
/// `structuredContent`; `cache_policy`, `typename`, and `is_null` are retained
/// for custom transports calling [`crate::McpServer::call_tool`] directly.
#[derive(Clone)]
pub struct ToolOutput {
    /// Complete UTF-8 JSON output bytes, without a GraphQL envelope.
    pub body: Vec<u8>,
    /// Final execution cache constraints.
    pub cache_policy: CachePolicy,
    /// Concrete GraphQL type name of a projected abstract root, if any.
    pub typename: Option<&'static str>,
    /// Whether a projected nullable root resolved to `null`.
    pub is_null: bool,
}

impl std::fmt::Debug for ToolOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolOutput")
            .field("body", &String::from_utf8_lossy(&self.body))
            .field("cache_policy", &self.cache_policy)
            .field("typename", &self.typename)
            .field("is_null", &self.is_null)
            .finish()
    }
}
