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

#[bon::bon]
impl<O: OperationType> Tool<O> {
    /// Create an MCP tool from a compiled operation's `CONTRACT`.
    /// Use [`Self::builder`] to override defaults or validate before registration.
    ///
    /// Defaults the tool name to `O::CONTRACT.name`, description to
    /// `O::CONTRACT.description`, and `read_only_hint` to `true` for queries
    /// and `false` for mutations.
    #[must_use]
    pub fn new() -> Self {
        Self::from_contract(None, None, None)
    }

    fn from_contract(
        name: Option<String>,
        title: Option<String>,
        description: Option<String>,
    ) -> Self {
        let contract = O::CONTRACT;
        let read_only = matches!(contract.kind, Kind::Query);
        Self {
            name: name.unwrap_or_else(|| contract.name.to_owned()),
            title: title.clone(),
            description: description.or_else(|| contract.description.map(str::to_owned)),
            projection: None,
            input_root: None,
            on_null: None,
            annotations: ToolAnnotations {
                title,
                read_only_hint: Some(read_only),
                destructive_hint: if read_only { Some(false) } else { None },
                idempotent_hint: if read_only { Some(true) } else { None },
                open_world_hint: None,
            },
            operation: PhantomData,
        }
    }

    /// Configure an MCP tool using the defaults of [`Self::new`].
    /// Setters can be called in any order. Registration generates the JSON Schemas.
    #[builder(finish_fn(doc {
        /// Check the tool configuration against the compiled operation.
        ///
        /// # Errors
        /// Rejects subscriptions, empty names, invalid input roots or projections, and
        /// `on_null` without a nullable projection.
    }))]
    pub fn builder(
        /// Override the MCP tool name.
        #[builder(into)]
        name: Option<String>,
        /// Display title for the tool and its annotations.
        #[builder(into)]
        title: Option<String>,
        /// Override the operation description.
        #[builder(into)]
        description: Option<String>,
        /// Expose the fields of the only input-object variable as tool arguments.
        /// Omit the `$`. The variable is always present, even for empty arguments.
        input_root: Option<&str>,
        /// Return one unconditional root field instead of the full data object.
        project: Option<&str>,
        /// Return a `not_found` tool error with this public message for a null
        /// projection. By default null succeeds.
        #[builder(into)]
        on_null: Option<String>,
        /// Override the `readOnlyHint` annotation.
        read_only: Option<bool>,
        /// Override the `destructiveHint` annotation.
        destructive: Option<bool>,
        /// Override the `idempotentHint` annotation.
        idempotent: Option<bool>,
        /// Set the `openWorldHint` annotation.
        open_world: Option<bool>,
    ) -> Result<Self, Error> {
        let mut tool = Self::from_contract(name, title, description);
        // Fail early here. Registration must also validate tools from new() and Default.
        tool.validate_kind_and_name()?;
        if let Some(variable) = input_root {
            let root = match O::CONTRACT.variables {
                [only] if only.name == variable => ObjectInput::new(only),
                _ => None,
            };
            tool.input_root = Some(root.ok_or_else(|| Error::InvalidInputRoot {
                variable: variable.to_owned(),
            })?);
        }
        tool.projection = project
            .map(|key| Projection::field(O::CONTRACT, key))
            .transpose()?;
        // Report invalid null handling before schema generation checks it at registration.
        if on_null.is_some()
            && !tool
                .projection
                .as_ref()
                .is_some_and(|p| matches!(p.descriptor().ty, gqlift::contract::Type::Nullable(_)))
        {
            return Err(gqlift_openapi::Error::OnNullRequiresNullableProjection.into());
        }
        tool.on_null = on_null;
        let hints = &mut tool.annotations;
        hints.read_only_hint = read_only.or(hints.read_only_hint);
        hints.destructive_hint = destructive.or(hints.destructive_hint);
        hints.idempotent_hint = idempotent.or(hints.idempotent_hint);
        hints.open_world_hint = open_world;
        Ok(tool)
    }

    fn validate_kind_and_name(&self) -> Result<(), Error> {
        let contract = O::CONTRACT;
        if matches!(contract.kind, Kind::Subscription) {
            return Err(Error::UnsupportedOperationKind {
                operation: contract.name,
            });
        }
        if self.name.trim().is_empty() {
            return Err(Error::EmptyName);
        }
        Ok(())
    }

    /// Validate the operation contract and materialize its MCP `ToolDefinition`.
    ///
    /// # Errors
    /// Rejects subscriptions, empty names, or unrepresentable scalar schemas.
    pub(crate) fn into_parts(self) -> Result<ToolParts, Error> {
        self.validate_kind_and_name()?;
        let schema = OperationSchema::builder(O::CONTRACT)
            .maybe_projection(self.projection.as_ref())
            .maybe_input_root(self.input_root)
            .on_null(self.on_null.is_some())
            .build()?;
        let definition = ToolDefinition {
            name: self.name,
            title: self.title,
            description: self.description,
            input_schema: schema.variables,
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
