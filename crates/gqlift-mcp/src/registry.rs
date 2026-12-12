use std::{collections::BTreeMap, future::Future, pin::Pin, time::Duration};

use gqlift::{
    ResolverContext,
    contract::{Execute, ExecutionError, Projection},
    execution::ExecutionBudget,
    input::VariableValues,
    wiring::Serve,
};
use snafu::Snafu;

use crate::arguments::{ArgumentIndex, Arguments};
use crate::{Error, JsonRpcOutcome, RequestMetadata, Tool, ToolDefinition, ToolOutput, protocol};

#[cfg(feature = "operation-directives")]
type ErasedCallFn<A, C, L> = Box<
    dyn for<'a> Fn(
            Option<&'a Projection>,
            &'a A,
            &'a ResolverContext<C, L>,
            &'a Arguments<'a>,
            Option<&'a ExecutionBudget>,
        )
            -> Pin<Box<dyn Future<Output = Result<ToolOutput, ExecutionError>> + Send + 'a>>
        + Send
        + Sync,
>;

#[cfg(not(feature = "operation-directives"))]
type ErasedCallFn<A, C, L> = for<'a> fn(
    Option<&'a Projection>,
    &'a A,
    &'a ResolverContext<C, L>,
    &'a Arguments<'a>,
    Option<&'a ExecutionBudget>,
) -> Pin<
    Box<dyn Future<Output = Result<ToolOutput, ExecutionError>> + Send + 'a>,
>;

struct RegisteredTool<A, C, L> {
    definition: ToolDefinition,
    index: Option<ArgumentIndex>,
    projection: Option<Projection>,
    call: ErasedCallFn<A, C, L>,
}

/// Failure looking up or executing a registered MCP tool.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum CallError {
    /// No tool with the requested name is registered.
    #[snafu(display("Unknown MCP tool: {name:?}"))]
    UnknownTool {
        /// Requested tool name.
        name: String,
    },
    /// Tool arguments must be a JSON object.
    #[snafu(display("MCP tool arguments must be a JSON object"))]
    InvalidArguments,
    /// GraphQL variable binding, request policy, field execution, or encoding failed.
    #[snafu(transparent)]
    Execution {
        /// Retained execution diagnostic.
        source: ExecutionError,
    },
}

const DEFAULT_CACHE_TTL_MS: u64 = 3_600_000;

/// Transport-agnostic registry of compiled `gqlift` operations exposed as MCP tools.
///
/// Build once at startup and share via `Arc<McpServer<A, C, L>>` across Axum
/// handlers or other transports (such as `stdio` or an `rmcp` adapter).
pub struct McpServer<A, C, L> {
    name: String,
    version: String,
    instructions: Option<String>,
    cache_ttl_ms: u64,
    tools: BTreeMap<String, RegisteredTool<A, C, L>>,
}

impl<A, C, L> McpServer<A, C, L>
where
    A: Sync + 'static,
    C: Send + Sync + 'static,
    L: Serve<C> + Send + Sync + 'static,
{
    /// Create a new MCP server with its advertised name and version.
    #[must_use]
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            instructions: None,
            cache_ttl_ms: DEFAULT_CACHE_TTL_MS,
            tools: BTreeMap::new(),
        }
    }

    /// Attach optional server-level instructions returned in `server/discover`.
    #[must_use]
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Configure the `ttlMs` caching hint advertised in `server/discover` and
    /// `tools/list` (defaults to 1 hour).
    #[must_use]
    pub fn with_cache_ttl(mut self, ttl: Duration) -> Self {
        self.cache_ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        self
    }

    /// Register a compiled GraphQL operation as an MCP tool.
    ///
    /// Validates the operation contract, generates its JSON Schemas once, and
    /// rejects duplicate tool names.
    ///
    /// # Errors
    /// Returns duplicate-name, projection, unsupported-kind, or schema errors.
    pub fn register<O>(&mut self, tool: Tool<O>) -> Result<&mut Self, Error>
    where
        O: Execute<A, Request = C, Loaders = L>,
        O::Storage: 'static,
    {
        fn run<'a, A, C, L, O>(
            projection: Option<&'a Projection>,
            api: &'a A,
            context: &'a ResolverContext<C, L>,
            arguments: &'a Arguments<'a>,
            budget: Option<&'a ExecutionBudget>,
        ) -> Pin<Box<dyn Future<Output = Result<ToolOutput, ExecutionError>> + Send + 'a>>
        where
            A: Sync + 'static,
            C: Send + Sync + 'static,
            L: Serve<C> + Send + Sync + 'static,
            O: Execute<A, Request = C, Loaders = L>,
            O::Storage: 'static,
        {
            Box::pin(async move {
                let mut body = Vec::new();
                let encoded =
                    gqlift::__gqlift_operation!(O::CONTRACT.kind, Some(O::CONTRACT.name), {
                        O::run_into(
                            api,
                            gqlift::wiring::IntoResolverContext::into_resolver_context(context),
                            arguments,
                            gqlift::contract::EndpointEncoding::builder(&mut body)
                                .maybe_projection(projection)
                                .maybe_budget(budget)
                                .build(),
                        )
                        .await
                    })?;
                Ok(ToolOutput {
                    body,
                    cache_policy: encoded.cache_policy,
                    typename: encoded.typename,
                    is_null: encoded.is_null,
                })
            })
        }

        let (definition, projection) = tool.into_parts()?;
        if self.tools.contains_key(&definition.name) {
            return Err(Error::DuplicateTool {
                name: definition.name,
            });
        }

        let name = definition.name.clone();
        #[cfg(feature = "operation-directives")]
        let call: ErasedCallFn<A, C, L> = Box::new(run::<A, C, L, O>);
        #[cfg(not(feature = "operation-directives"))]
        let call = run::<A, C, L, O>;
        self.tools.insert(
            name,
            RegisteredTool {
                definition,
                index: ArgumentIndex::new(O::CONTRACT.variables),
                projection,
                call,
            },
        );
        Ok(self)
    }

    /// Register a tool with a context factory receiving its coerced operation directives.
    /// The base context supplies transport identity and request metadata. The returned
    /// request resources belong to this tool call and remain alive through encoding.
    /// Invalid variables or directive arguments do not invoke the factory.
    ///
    /// # Errors
    /// Returns the same registration failures as [`Self::register`].
    #[cfg(feature = "operation-directives")]
    pub fn register_with_context<O, F>(
        &mut self,
        tool: Tool<O>,
        context: F,
    ) -> Result<&mut Self, Error>
    where
        O: gqlift::contract::ContextualExecute<A, Request = C, Loaders = L>,
        O::Storage: 'static,
        F: for<'a> Fn(
                &ResolverContext<C, L>,
                O::OperationContext<'a>,
            ) -> gqlift::Result<ResolverContext<C, L>>
            + Send
            + Sync
            + 'static,
    {
        let (definition, projection) = tool.into_parts()?;
        if self.tools.contains_key(&definition.name) {
            return Err(Error::DuplicateTool {
                name: definition.name,
            });
        }
        let context = std::sync::Arc::new(context);
        let call: ErasedCallFn<A, C, L> =
            Box::new(move |projection, api, base, arguments, budget| {
                let context = std::sync::Arc::clone(&context);
                Box::pin(async move {
                    let mut body = Vec::new();
                    let encoded = O::run_into_with_context(
                        api,
                        arguments,
                        gqlift::contract::EndpointEncoding::builder(&mut body)
                            .maybe_projection(projection)
                            .maybe_budget(budget)
                            .build(),
                        |operation| context(base, operation),
                    )
                    .await?;
                    Ok(ToolOutput {
                        body,
                        cache_policy: encoded.cache_policy,
                        typename: encoded.typename,
                        is_null: encoded.is_null,
                    })
                })
            });
        self.tools.insert(
            definition.name.clone(),
            RegisteredTool {
                definition,
                index: ArgumentIndex::new(O::CONTRACT.variables),
                projection,
                call,
            },
        );
        Ok(self)
    }

    /// Advertised MCP server name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Advertised MCP server version.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Optional server-level instructions.
    #[must_use]
    pub fn instructions(&self) -> Option<&str> {
        self.instructions.as_deref()
    }

    /// Configured `ttlMs` caching hint for `server/discover` and `tools/list`.
    #[must_use]
    pub fn cache_ttl_ms(&self) -> u64 {
        self.cache_ttl_ms
    }

    /// Registered tool definitions in deterministic name order.
    pub fn tools(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.tools.values().map(|tool| &tool.definition)
    }

    /// Execute a registered tool directly without JSON-RPC framing.
    ///
    /// Pass a borrowed [`gqlift_server::JsonVariables`] or an application-owned
    /// [`serde_json::Value`]. The operation applies endpoint input rules to both.
    ///
    /// # Errors
    /// Returns unknown-tool, invalid-arguments, or execution diagnostics.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: &dyn VariableValues,
        api: &A,
        context: &ResolverContext<C, L>,
        budget: Option<&ExecutionBudget>,
    ) -> Result<ToolOutput, CallError> {
        let Some(tool) = self.tools.get(name) else {
            return Err(CallError::UnknownTool {
                name: name.to_owned(),
            });
        };
        let arguments = Arguments::new(arguments, tool.index.as_ref())?;
        let output =
            (tool.call)(tool.projection.as_ref(), api, context, &arguments, budget).await?;
        Ok(output)
    }

    /// Handle one stateless MCP `2026-07-28` JSON-RPC 2.0 message without HTTP
    /// routing headers.
    ///
    /// Supports `server/discover`, `ping`, `tools/list`, `tools/call`,
    /// notifications, and client JSON-RPC responses.
    pub async fn handle_jsonrpc(
        &self,
        body: &[u8],
        api: &A,
        context: &ResolverContext<C, L>,
        budget: Option<&ExecutionBudget>,
    ) -> JsonRpcOutcome {
        protocol::dispatch(
            self,
            body,
            &RequestMetadata::default(),
            api,
            context,
            budget,
        )
        .await
        .into_value(budget)
    }

    /// Handle one stateless MCP `2026-07-28` JSON-RPC 2.0 message while
    /// validating transport-supplied metadata headers (`MCP-Protocol-Version`,
    /// `Mcp-Method`, `Mcp-Name`) against the JSON-RPC payload.
    pub async fn handle_jsonrpc_with_metadata(
        &self,
        body: &[u8],
        metadata: &RequestMetadata<'_>,
        api: &A,
        context: &ResolverContext<C, L>,
        budget: Option<&ExecutionBudget>,
    ) -> JsonRpcOutcome {
        protocol::dispatch(self, body, metadata, api, context, budget)
            .await
            .into_value(budget)
    }

    /// Dispatch with transport metadata and encode response bodies as UTF-8 JSON.
    /// Protocol errors remain inspectable for HTTP status selection. Successful
    /// tools retain the original validated JSON spelling in structured content,
    /// including member order, duplicate keys and number tokens.
    pub async fn encode_jsonrpc_with_metadata(
        &self,
        body: &[u8],
        metadata: &RequestMetadata<'_>,
        api: &A,
        context: &ResolverContext<C, L>,
        budget: Option<&ExecutionBudget>,
    ) -> JsonRpcOutcome<Vec<u8>> {
        protocol::dispatch(self, body, metadata, api, context, budget)
            .await
            .into_bytes(budget)
    }
}
