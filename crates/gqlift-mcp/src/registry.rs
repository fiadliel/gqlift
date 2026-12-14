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
    /// A nullable projection configured with [`Tool::on_null`] returned null.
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
pub struct McpServer<A, C, L> {
    name: String,
    version: String,
    instructions: Option<String>,
    cache_scope: CacheScope,
    cache_ttl_ms: u64,
    visibility: Option<ToolVisibility<C>>,
    tools: BTreeMap<String, RegisteredTool<A, C, L>>,
}

impl<A, C, L> McpServer<A, C, L> {
    /// Create a new MCP server with its advertised name and version.
    #[must_use]
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            instructions: None,
            cache_scope: CacheScope::default(),
            cache_ttl_ms: DEFAULT_CACHE_TTL_MS,
            visibility: None,
            tools: BTreeMap::new(),
        }
    }

    /// Attach optional server-level instructions returned in `server/discover`.
    #[must_use]
    pub fn with_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.instructions = Some(instructions.into());
        self
    }

    /// Set which tools a caller can list and call. By default all tools are visible.
    ///
    /// The predicate receives the base request data and the registered definition.
    /// It runs once per tool when listing and again for each attempted call to a
    /// registered tool, before input binding or context factories. A hidden tool
    /// behaves like an unknown name, including for [`Self::call_tool`].
    ///
    /// Installing a predicate forces private caching regardless of builder order.
    /// Calling this method again replaces the previous predicate.
    #[must_use]
    pub fn with_tool_visibility(
        mut self,
        visible: impl Fn(&C, &ToolDefinition) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.visibility = Some(Box::new(visible));
        self
    }

    /// Set the cache scope of both `server/discover` and `tools/list`.
    /// Use [`CacheScope::Private`] when the registry varies by caller.
    /// [`Self::with_tool_visibility`] always takes precedence.
    #[must_use]
    pub fn with_cache_scope(mut self, scope: CacheScope) -> Self {
        self.cache_scope = scope;
        self
    }

    /// Set how long clients can cache `server/discover` and `tools/list` responses.
    ///
    /// Both responses advertise public caching for one hour by default. Use
    /// `.with_cache_ttl(Duration::ZERO)` while editing tool definitions. The
    /// server reports the duration in milliseconds as `ttlMs`.
    #[must_use]
    pub fn with_cache_ttl(mut self, ttl: Duration) -> Self {
        self.cache_ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        self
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
        self.insert(tool, call)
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
        self.insert(tool, call)
    }

    fn insert<O: gqlift::contract::OperationType>(
        &mut self,
        tool: Tool<O>,
        call: ErasedCallFn<A, C, L>,
    ) -> Result<&mut Self, Error> {
        let crate::tool::ToolParts {
            definition,
            projection,
            on_null,
            input_root,
        } = tool.into_parts()?;
        let std::collections::btree_map::Entry::Vacant(slot) =
            self.tools.entry(definition.name.clone())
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
