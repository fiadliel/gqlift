use std::{collections::BTreeMap, future::Future, pin::Pin, time::Duration};

use gqlift::{
    BorrowedResolverContext, IntoResolverContext,
    contract::{Execute, ExecutionError, Projection},
    input::VariableValues,
};
use snafu::Snafu;

use crate::arguments::{ArgumentIndex, Arguments};
use crate::{Error, JsonRpcOutcome, RequestMetadata, Tool, ToolDefinition, ToolOutput, protocol};

#[cfg(feature = "operation-directives")]
type ErasedCallFn<A, C, L> = Box<
    dyn for<'a> Fn(
            Option<&'a Projection>,
            &'a A,
            BorrowedResolverContext<'a, C, L>,
            &'a Arguments<'a>,
        )
            -> Pin<Box<dyn Future<Output = Result<ToolOutput, ExecutionError>> + Send + 'a>>
        + Send
        + Sync,
>;

#[cfg(not(feature = "operation-directives"))]
type ErasedCallFn<A, C, L> = for<'a> fn(
    Option<&'a Projection>,
    &'a A,
    BorrowedResolverContext<'a, C, L>,
    &'a Arguments<'a>,
) -> Pin<
    Box<dyn Future<Output = Result<ToolOutput, ExecutionError>> + Send + 'a>,
>;

struct RegisteredTool<A, C, L> {
    definition: ToolDefinition,
    input_root: Option<gqlift_openapi::ObjectInput>,
    index: Option<ArgumentIndex>,
    variables: &'static [gqlift::contract::Variable],
    on_null: Option<String>,
    projection: Option<Projection>,
    call: ErasedCallFn<A, C, L>,
}

/// Failure looking up or executing a registered MCP tool.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum CallError {
    /// No tool with the requested name is visible to this caller.
    #[snafu(display("Unknown MCP tool: {name:?}"))]
    UnknownTool {
        /// Requested tool name.
        name: String,
    },
    /// Tool arguments must be a JSON object.
    #[snafu(display("MCP tool arguments must be a JSON object"))]
    InvalidArguments,
    /// A nullable projection configured with [`crate::ToolBuilder::on_null`] returned null.
    #[snafu(display("{message}"))]
    NotFound {
        /// Public message configured at registration.
        message: String,
    },
    /// GraphQL variable binding, request policy, field execution, or encoding failed.
    #[snafu(transparent)]
    Execution {
        /// Retained execution diagnostic.
        source: ExecutionError,
    },
}

const DEFAULT_CACHE_TTL_MS: u64 = 3_600_000;

/// Which callers can share cached discovery and tool listings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheScope {
    /// Clients may reuse the response across callers.
    #[default]
    Public,
    /// Clients should restrict reuse to the current caller.
    Private,
}

type ToolVisibility<C> = Box<dyn Fn(&C, &ToolDefinition) -> bool + Send + Sync>;

/// Register compiled operations and dispatch MCP tool calls.
///
/// Build one server at startup and share it across handlers. To store it in
/// application state, use `Arc<McpServer<Api, Request, Loaders>>`. The three
/// types are your resolver implementation, its request data and its loader set.
/// Supply fresh request data and loaders for each call.
#[derive(bon::Builder)]
pub struct McpServer<A, C, L> {
    #[builder(start_fn, into)]
    name: String,
    #[builder(start_fn, into)]
    version: String,
    #[builder(field)]
    tools: Tools<A, C, L>,
    /// Server instructions returned in `server/discover`.
    #[builder(into)]
    instructions: Option<String>,
    /// Cache scope for discovery and tool listings. Defaults to public.
    /// A visibility predicate always forces private caching.
    #[builder(default)]
    cache_scope: CacheScope,
    /// Cache lifetime for discovery and tool listings. Defaults to one hour.
    /// Use `Duration::ZERO` while editing tool definitions.
    #[builder(default = DEFAULT_CACHE_TTL_MS, setters(name = cache_ttl),
        with = |ttl: Duration| u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX))]
    cache_ttl_ms: u64,
    /// Filter tools by caller before listing, binding inputs or creating contexts.
    /// Hidden tools behave like unknown names. Setting this predicate forces
    /// private caching regardless of setter order. By default all tools are visible.
    #[builder(setters(name = tool_visibility),
        with = |visible: impl Fn(&C, &ToolDefinition) -> bool + Send + Sync + 'static| Box::new(visible))]
    visibility: Option<ToolVisibility<C>>,
}

type Tools<A, C, L> = BTreeMap<String, RegisteredTool<A, C, L>>;

impl<A, C, L, S: mcp_server_builder::State> McpServerBuilder<A, C, L, S> {
    /// Register a compiled tool. Repeat for each operation, in any order.
    ///
    /// # Errors
    /// Returns the same errors as [`McpServer::register`], including duplicate names.
    pub fn tool<O>(mut self, tool: Tool<O>) -> Result<Self, Error>
    where
        A: Sync,
        C: Sync,
        L: Sync,
        O: Execute<A, Request = C, Loaders = L>,
    {
        McpServer::register_into(&mut self.tools, tool)?;
        Ok(self)
    }

    /// Register a tool with a per-call operation context factory. May be repeated.
    ///
    /// # Errors
    /// Returns the same errors as [`McpServer::register_with_context`].
    #[cfg(feature = "operation-directives")]
    pub fn tool_with_context<O, F>(mut self, tool: Tool<O>, context: F) -> Result<Self, Error>
    where
        A: Sync,
        C: Send + Sync,
        L: Send + Sync,
        O: gqlift::contract::ContextualExecute<A, Request = C, Loaders = L>,
        F: for<'a> Fn(
                BorrowedResolverContext<'_, C, L>,
                O::OperationContext<'a>,
            ) -> gqlift::Result<gqlift::ResolverContext<C, L>>
            + Send
            + Sync
            + 'static,
    {
        McpServer::register_with_context_into(&mut self.tools, tool, context)?;
        Ok(self)
    }
}

impl<A, C, L> McpServer<A, C, L> {
    /// Create an empty server with the default discovery and caching settings.
    #[must_use]
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self::builder(name, version).build()
    }

    /// Register a compiled GraphQL operation as an MCP tool.
    ///
    /// Execution only borrows the API, request and loaders. Their types may
    /// contain references and the resources themselves need not be `Send`.
    ///
    /// Validates the operation contract, generates its JSON Schemas once, and
    /// rejects duplicate tool names.
    ///
    /// # Errors
    /// Returns duplicate-name, projection, unsupported-kind, or schema errors.
    pub fn register<O>(&mut self, tool: Tool<O>) -> Result<&mut Self, Error>
    where
        A: Sync,
        C: Sync,
        L: Sync,
        O: Execute<A, Request = C, Loaders = L>,
    {
        Self::register_into(&mut self.tools, tool)?;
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
        A: Sync,
        C: Send + Sync,
        L: Send + Sync,
        O: gqlift::contract::ContextualExecute<A, Request = C, Loaders = L>,
        F: for<'a> Fn(
                BorrowedResolverContext<'_, C, L>,
                O::OperationContext<'a>,
            ) -> gqlift::Result<gqlift::ResolverContext<C, L>>
            + Send
            + Sync
            + 'static,
    {
        Self::register_with_context_into(&mut self.tools, tool, context)?;
        Ok(self)
    }

    fn register_into<O>(tools: &mut Tools<A, C, L>, tool: Tool<O>) -> Result<(), Error>
    where
        A: Sync,
        C: Sync,
        L: Sync,
        O: Execute<A, Request = C, Loaders = L>,
    {
        fn run<'a, A, C, L, O>(
            projection: Option<&'a Projection>,
            api: &'a A,
            context: BorrowedResolverContext<'a, C, L>,
            arguments: &'a Arguments<'a>,
        ) -> Pin<Box<dyn Future<Output = Result<ToolOutput, ExecutionError>> + Send + 'a>>
        where
            A: Sync,
            C: Sync,
            L: Sync,
            O: Execute<A, Request = C, Loaders = L>,
        {
            Box::pin(async move {
                let mut body = Vec::new();
                let encoded =
                    gqlift::__gqlift_operation!(O::CONTRACT.kind, Some(O::CONTRACT.name), {
                        O::run_into(
                            api,
                            context,
                            arguments,
                            gqlift::contract::EndpointEncoding::builder(&mut body)
                                .maybe_projection(projection)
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

        #[cfg(feature = "operation-directives")]
        // A capture-free closure can live in the registry even when the
        // API and resources passed to it contain request-scoped references.
        let call: ErasedCallFn<A, C, L> = Box::new(|projection, api, context, arguments| {
            run::<A, C, L, O>(projection, api, context, arguments)
        });
        #[cfg(not(feature = "operation-directives"))]
        let call = run::<A, C, L, O>;
        Self::insert(tools, tool, call)
    }

    #[cfg(feature = "operation-directives")]
    fn register_with_context_into<O, F>(
        tools: &mut Tools<A, C, L>,
        tool: Tool<O>,
        context: F,
    ) -> Result<(), Error>
    where
        A: Sync,
        C: Send + Sync,
        L: Send + Sync,
        O: gqlift::contract::ContextualExecute<A, Request = C, Loaders = L>,
        F: for<'a> Fn(
                BorrowedResolverContext<'_, C, L>,
                O::OperationContext<'a>,
            ) -> gqlift::Result<gqlift::ResolverContext<C, L>>
            + Send
            + Sync
            + 'static,
    {
        let context = std::sync::Arc::new(context);
        let call: ErasedCallFn<A, C, L> = Box::new(move |projection, api, base, arguments| {
            let context = std::sync::Arc::clone(&context);
            Box::pin(async move {
                let mut body = Vec::new();
                let encoded = O::run_into_with_context(
                    api,
                    arguments,
                    base.options,
                    gqlift::contract::EndpointEncoding::builder(&mut body)
                        .maybe_projection(projection)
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
        Self::insert(tools, tool, call)
    }

    fn insert<O: gqlift::contract::OperationType>(
        tools: &mut Tools<A, C, L>,
        tool: Tool<O>,
        call: ErasedCallFn<A, C, L>,
    ) -> Result<(), Error> {
        let crate::tool::ToolParts {
            definition,
            projection,
            on_null,
            input_root,
        } = tool.into_parts()?;
        let std::collections::btree_map::Entry::Vacant(slot) = tools.entry(definition.name.clone())
        else {
            return Err(Error::DuplicateTool {
                name: definition.name,
            });
        };
        slot.insert(RegisteredTool {
            definition,
            input_root,
            index: ArgumentIndex::new(O::CONTRACT.variables),
            variables: O::CONTRACT.variables,
            on_null,
            projection,
            call,
        });
        Ok(())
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

    /// Effective `cacheScope` for `server/discover` and `tools/list`.
    #[must_use]
    pub fn cache_scope(&self) -> CacheScope {
        if self.visibility.is_some() {
            CacheScope::Private
        } else {
            self.cache_scope
        }
    }

    /// Configured `ttlMs` caching hint for `server/discover` and `tools/list`.
    #[must_use]
    pub fn cache_ttl_ms(&self) -> u64 {
        self.cache_ttl_ms
    }

    /// All registered definitions in name order, including hidden tools.
    /// Use [`Self::tools_for`] for caller-facing listings.
    pub fn tools(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.tools.values().map(|tool| &tool.definition)
    }

    /// Tool definitions visible to this request in name order, as in `tools/list`.
    pub fn tools_for(&self, request: &C) -> impl Iterator<Item = &ToolDefinition> {
        self.tools()
            .filter(move |tool| self.is_visible(request, tool))
    }

    fn is_visible(&self, request: &C, tool: &ToolDefinition) -> bool {
        self.visibility
            .as_ref()
            .is_none_or(|visible| visible(request, tool))
    }
}

impl<A, C: Sync, L: Sync> McpServer<A, C, L> {
    /// Execute a registered tool directly without JSON-RPC framing.
    ///
    /// Use `context.with_budget(&budget)` to bound execution and raw output.
    /// Pass a borrowed [`gqlift_server::JsonVariables`] or an application-owned
    /// [`serde_json::Value`]. The operation applies endpoint input rules to both.
    ///
    /// # Errors
    /// Returns unknown-tool, invalid-arguments, or execution diagnostics.
    pub async fn call_tool<'a>(
        &self,
        name: &str,
        arguments: &dyn VariableValues,
        api: &A,
        context: impl IntoResolverContext<'a, C, L>,
    ) -> Result<ToolOutput, CallError>
    where
        C: 'a,
        L: 'a,
    {
        let (output, missing) = self
            .execute_tool(name, arguments, api, context.into_resolver_context())
            .await?;
        if let Some(message) = missing {
            return Err(CallError::NotFound {
                message: message.to_owned(),
            });
        }
        Ok(output)
    }

    // Only the public call_tool error needs its own copy of the message.
    pub(super) async fn execute_tool(
        &self,
        name: &str,
        arguments: &dyn VariableValues,
        api: &A,
        context: BorrowedResolverContext<'_, C, L>,
    ) -> Result<(ToolOutput, Option<&str>), CallError> {
        let Some(tool) = self
            .tools
            .get(name)
            .filter(|tool| self.is_visible(context.request, &tool.definition))
        else {
            return Err(CallError::UnknownTool {
                name: name.to_owned(),
            });
        };
        let arguments = Arguments::new(arguments, tool.index.as_ref(), tool.input_root)?;
        let output = (tool.call)(tool.projection.as_ref(), api, context, &arguments).await?;
        let missing = if output.is_null {
            tool.on_null.as_deref()
        } else {
            None
        };
        Ok((output, missing))
    }

    pub(super) fn inputs(
        &self,
        name: &str,
    ) -> (
        &'static [gqlift::contract::Variable],
        Option<gqlift_openapi::ObjectInput>,
    ) {
        let tool = &self.tools[name];
        (tool.variables, tool.input_root)
    }

    /// Handle one stateless MCP `2026-07-28` JSON-RPC 2.0 message without HTTP
    /// routing headers.
    ///
    /// Supports `server/discover`, `ping`, `tools/list`, `tools/call`,
    /// notifications, and client JSON-RPC responses.
    pub async fn handle_jsonrpc<'a>(
        &self,
        body: &[u8],
        api: &A,
        context: impl IntoResolverContext<'a, C, L>,
    ) -> JsonRpcOutcome
    where
        C: 'a,
        L: 'a,
    {
        self.handle_jsonrpc_with_metadata(body, &RequestMetadata::default(), api, context)
            .await
    }

    /// Handle one stateless MCP `2026-07-28` JSON-RPC 2.0 message while
    /// validating transport-supplied metadata headers (`MCP-Protocol-Version`,
    /// `Mcp-Method`, `Mcp-Name`) against the JSON-RPC payload.
    pub async fn handle_jsonrpc_with_metadata<'a>(
        &self,
        body: &[u8],
        metadata: &RequestMetadata<'_>,
        api: &A,
        context: impl IntoResolverContext<'a, C, L>,
    ) -> JsonRpcOutcome
    where
        C: 'a,
        L: 'a,
    {
        let context = context.into_resolver_context();
        protocol::dispatch(self, body, metadata, api, context)
            .await
            .into_value(context.options.budget)
    }

    /// Dispatch with transport metadata and encode response bodies as UTF-8 JSON.
    /// Protocol errors remain inspectable for HTTP status selection. Successful
    /// tools retain the original validated JSON spelling in structured content,
    /// including member order, duplicate keys and number tokens.
    pub async fn encode_jsonrpc_with_metadata<'a>(
        &self,
        body: &[u8],
        metadata: &RequestMetadata<'_>,
        api: &A,
        context: impl IntoResolverContext<'a, C, L>,
    ) -> JsonRpcOutcome<Vec<u8>>
    where
        C: 'a,
        L: 'a,
    {
        let context = context.into_resolver_context();
        protocol::dispatch(self, body, metadata, api, context)
            .await
            .into_bytes(context.options.budget)
    }
}
