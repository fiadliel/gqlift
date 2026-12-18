//! Framework-independent operation resolution and GraphQL-over-HTTP/SSE policy.
//!
//! [`Resolver`] maps incoming [`OperationRequest`] values to [`Resolved`]
//! operations—either registered build-time operations or (with the `interpreter`
//! feature) cached runtime plans. Execution stays concrete in the generated
//! schema and application adapter.
//!
//! # Modules & features
//!
//! - [`http`]: GraphQL-over-HTTP GET/POST request parsing, content negotiation,
//!   media types, and status-code policy.
//! - [`sse`]: GraphQL-over-SSE distinct-connections request validation and
//!   event framing.
//! - [`ws`]: Runtime-independent `graphql-transport-ws` messages and connection state.
//! - [`streaming`]: Public error encoding shared by SSE and WebSocket adapters.
//! - [`JsonVariables`]: Borrowed JSON variable provider for decoded request
//!   envelopes.
//! - [`IndexedJson`]: Validated request bytes with lazy field decoding.
//! - `interpreter` feature: Enables runtime document parsing, formatting-variant
//!   matching against registered operations, dynamic plan caching, and opt-in
//!   runtime subscriptions.

mod cache;
pub mod http;
pub mod sse;
pub mod streaming;
mod variables;
pub mod ws;

#[cfg(gqlift_interpreter)]
use std::sync::Arc;
use std::{
    borrow::Cow,
    collections::HashMap,
    num::NonZeroUsize,
    sync::{Mutex, PoisonError},
};

use cache::{Cache, CacheKey};
pub use gqlift::ErrorDisclosure;
#[cfg(gqlift_interpreter)]
use gqlift::dynamic;
use gqlift::{
    operation::{self, Registered},
    schema::Definition,
};
use sha2::{Digest, Sha256};
#[cfg(gqlift_interpreter)]
use snafu::ResultExt;
use snafu::Snafu;
pub use variables::{IndexedJson, JsonVariables, validate_json};

/// Text supplied by the caller or an exact persisted document identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Document<'a> {
    /// Original GraphQL source.
    Text(&'a str),
    /// Look up a compiled operation without interpreting the identifier.
    Id(&'a str),
}

/// A document and optional operation selection, independent of transport.
#[derive(Clone, Copy, Debug)]
pub struct OperationRequest<'a> {
    /// Document to execute.
    pub document: Document<'a>,
    /// Required for multi-operation text. Must match when supplied with an ID.
    pub operation_name: Option<&'a str>,
}

/// Document representations accepted by a transport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentPolicy {
    /// Accept either query text or a persisted document ID.
    #[default]
    Standard,
    /// Require a persisted document ID even if runtime interpretation is enabled.
    TrustedOnly,
}

/// A resolved operation; each request still binds inputs and executes resolvers.
pub enum Resolved<S: Definition> {
    /// Execute a generated registered entry directly.
    Registered(S::Operation),
    /// Execute a shared immutable runtime plan.
    #[cfg(gqlift_interpreter)]
    Dynamic(Arc<dynamic::Plan>),
}

impl<S: Definition> std::fmt::Debug for Resolved<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Registered(operation) => f
                .debug_tuple("Registered")
                .field(&operation.name())
                .finish(),
            #[cfg(gqlift_interpreter)]
            Self::Dynamic(plan) => f.debug_tuple("Dynamic").field(plan).finish(),
        }
    }
}

impl<S: Definition> Clone for Resolved<S> {
    fn clone(&self) -> Self {
        match self {
            Self::Registered(operation) => Self::Registered(*operation),
            #[cfg(gqlift_interpreter)]
            Self::Dynamic(plan) => Self::Dynamic(Arc::clone(plan)),
        }
    }
}

impl<S: Definition> Resolved<S> {
    /// Run a registered or runtime subscription with fresh resources and backpressure.
    /// Dropping this future cancels the subscription. No background task is started.
    ///
    /// # Errors
    /// Returns subscription failures, or `NotSubscription` for queries/mutations.
    pub async fn subscribe<A, F, Fut, SendResponse, SendFut>(
        &self,
        api: &A,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
        resources: F,
        send: SendResponse,
    ) -> Result<(), gqlift::subscription::Error>
    where
        S: gqlift::subscription::Executable<A>,
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = gqlift::Result<(S::Request, S::Loaders)>> + Send,
        SendResponse: FnMut(gqlift::subscription::EncodedResponse) -> SendFut + Send,
        SendFut: Future<Output = std::ops::ControlFlow<()>> + Send,
    {
        self.subscribe_with_options(
            api,
            variables,
            gqlift::subscription::Options::default(),
            resources,
            send,
        )
        .await
    }

    /// Subscribe with fresh per-event limits and setup/event timeouts.
    /// Idle time awaiting source events and overall stream lifetime remain application controlled.
    ///
    /// # Errors
    /// Returns subscription setup, timeout, or terminal failures.
    pub async fn subscribe_with_options<A, F, Fut, SendResponse, SendFut>(
        &self,
        api: &A,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
        options: gqlift::subscription::Options,
        resources: F,
        send: SendResponse,
    ) -> Result<(), gqlift::subscription::Error>
    where
        S: gqlift::subscription::Executable<A>,
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = gqlift::Result<(S::Request, S::Loaders)>> + Send,
        SendResponse: FnMut(gqlift::subscription::EncodedResponse) -> SendFut + Send,
        SendFut: Future<Output = std::ops::ControlFlow<()>> + Send,
    {
        if self.kind() != operation::Kind::Subscription {
            return Err(gqlift::subscription::Error::NotSubscription);
        }
        match self {
            Self::Registered(operation) => {
                S::execute_subscription_with_options(
                    *operation, api, variables, options, resources, send,
                )
                .await
            }
            #[cfg(gqlift_interpreter)]
            Self::Dynamic(plan) => {
                S::execute_dynamic_subscription_with_options(
                    api, plan, variables, options, resources, send,
                )
                .await
            }
        }
    }

    /// Bind variables and return an owned encoded response.
    /// Use [`Self::run_into`] to append to an existing buffer.
    ///
    /// # Errors
    /// Returns input or encoding failures. Subscriptions require streaming.
    pub async fn run<'a, A>(
        &self,
        api: &A,
        context: impl gqlift::IntoResolverContext<'a, S::Request, S::Loaders>,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
    ) -> Result<operation::EncodedResponse, gqlift::operation::Error>
    where
        S: gqlift::schema::Executable<A>,
        S::Request: 'a,
        S::Loaders: 'a,
    {
        let mut body = Vec::new();
        let result = self.run_into(api, context, variables, &mut body).await?;
        Ok(result.with_body(body))
    }

    /// Bind, execute, and encode with a generated schema's concrete dispatch.
    /// Returns the encoder's execution status without inspecting the bytes.
    ///
    /// # Errors
    /// Returns variable-coercion or encoding failures. A runtime plan requires
    /// bindings generated with runtime dispatch enabled.
    pub async fn run_into<'a, A>(
        &self,
        api: &A,
        context: impl gqlift::IntoResolverContext<'a, S::Request, S::Loaders>,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
        output: &mut Vec<u8>,
    ) -> Result<gqlift::operation::ExecutionResult, gqlift::operation::Error>
    where
        S: gqlift::schema::Executable<A>,
        S::Request: 'a,
        S::Loaders: 'a,
    {
        let context = context.into_resolver_context();
        if self.kind() == operation::Kind::Subscription {
            return Err(operation::Error::SubscriptionRequiresStream);
        }
        match self {
            Self::Registered(operation) => {
                S::run_registered_into(*operation, api, context, variables, output).await
            }
            #[cfg(gqlift_interpreter)]
            Self::Dynamic(plan) => S::run_dynamic_into(api, context, plan, variables, output).await,
        }
    }

    /// Bind inputs before creating request resources and return an owned response.
    /// Use [`Self::run_into_with_context`] to reuse an output buffer.
    ///
    /// # Errors
    /// Returns input or encoding failures. Context rejection is encoded as a request error.
    #[cfg(feature = "operation-directives")]
    pub async fn run_with_context<A, F>(
        &self,
        api: &A,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
        options: gqlift::execution::ExecutionOptions<'_>,
        context: F,
    ) -> Result<operation::EncodedResponse, gqlift::operation::Error>
    where
        S: gqlift::schema::ContextualExecutable<A>,
        S::Request: Send,
        S::Loaders: Send,
        F: for<'a> FnOnce(
                S::OperationContext<'a>,
            )
                -> gqlift::Result<gqlift::ResolverContext<S::Request, S::Loaders>>
            + Send,
    {
        let mut body = Vec::new();
        let result = self
            .run_into_with_context(api, variables, options, &mut body, context)
            .await?;
        Ok(result.with_body(body))
    }

    /// Binds inputs before the context factory constructs request resources from typed
    /// operation directives.
    /// Executes the operation with the supplied options.
    ///
    /// # Errors
    /// Returns binding or encoding failures. Context rejection is an encoded request error.
    #[cfg(feature = "operation-directives")]
    pub async fn run_into_with_context<A, F>(
        &self,
        api: &A,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
        options: gqlift::execution::ExecutionOptions<'_>,
        output: &mut Vec<u8>,
        context: F,
    ) -> Result<gqlift::operation::ExecutionResult, gqlift::operation::Error>
    where
        S: gqlift::schema::ContextualExecutable<A>,
        S::Request: Send,
        S::Loaders: Send,
        F: for<'a> FnOnce(
                S::OperationContext<'a>,
            )
                -> gqlift::Result<gqlift::ResolverContext<S::Request, S::Loaders>>
            + Send,
    {
        if self.kind() == operation::Kind::Subscription {
            return Err(operation::Error::SubscriptionRequiresStream);
        }
        match self {
            Self::Registered(operation) => {
                S::run_registered_into_with_context(
                    *operation, api, variables, options, output, context,
                )
                .await
            }
            #[cfg(gqlift_interpreter)]
            Self::Dynamic(plan) => {
                S::run_dynamic_into_with_context(api, plan, variables, options, output, context)
                    .await
            }
        }
    }

    /// Whether this operation is a query, mutation, or subscription.
    #[must_use]
    pub fn kind(&self) -> operation::Kind {
        match self {
            Self::Registered(operation) => operation.kind(),
            #[cfg(gqlift_interpreter)]
            Self::Dynamic(plan) => plan.kind(),
        }
    }
}

/// Resolver configuration, operation selection, or preparation failed before execution.
#[derive(Debug, Snafu)]
pub enum Error {
    /// Runtime documents were enabled without the interpreter or generated
    /// runtime metadata.
    #[snafu(display(
        "Runtime documents require the `interpreter` Cargo feature, which also generates runtime dispatch. Enable it on `gqlift`, `gqlift-server`, or `gqlift-axum`, remove any `.runtime_dispatch(false)` from build.rs, and rebuild."
    ))]
    DynamicDisabled,
    /// Runtime subscriptions were enabled without runtime document preparation.
    #[snafu(display(
        "Setting .runtime_subscriptions(true) requires .runtime_documents(true) on the same resolver."
    ))]
    RuntimeSubscriptionsRequireDocuments,
    /// The identifier is absent from this resolver's registry.
    #[snafu(display("Unknown document ID."))]
    UnknownDocument,
    /// The operation name does not match the selected document.
    #[snafu(display("Operation name {name:?} does not match the document."))]
    UnknownOperation {
        /// Requested name.
        name: String,
    },
    /// The document is not an exact registry match and interpretation is disabled.
    #[snafu(display(
        "Supply an exact registered query document; runtime interpretation is disabled."
    ))]
    DocumentsDisabled,
    /// The document selects a subscription outside the compiled registry.
    #[snafu(display(
        "Runtime subscriptions are disabled; supply a registered subscription document."
    ))]
    RuntimeSubscriptionsDisabled,
    /// The interpreter rejected a query document.
    #[cfg(gqlift_interpreter)]
    #[snafu(display("The query could not be prepared."))]
    Preparation {
        /// Retained parse, validation, or planning diagnostic.
        source: gqlift::interpreter::Error,
    },
}

/// Local cache counters. Document IDs and exact documents bypass this cache.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheStats {
    /// Exact-text document cache hits.
    pub hits: usize,
    /// Cache misses while caching is enabled, including invalid documents.
    /// Exact registry matches, lookups without an interpreter, and zero-capacity
    /// resolutions do not affect counters.
    pub misses: usize,
    /// Retained successful resolutions.
    pub entries: usize,
}

/// One immutable schema registry and a bounded, process-local document cache.
///
/// Scope an instance to one schema version. Successful document resolutions are
/// evicted using CLOCK. Active requests retain their plans after eviction.
/// Concurrent misses can prepare independently; no lock is held during parsing,
/// planning, binding, execution, or encoding. Invalid requests are not cached.
pub struct Resolver<S: Definition> {
    document_ids: HashMap<&'static str, S::Operation>,
    documents: HashMap<&'static str, S::Operation>,
    #[cfg(gqlift_interpreter)]
    interpreter: Option<gqlift::interpreter::Interpreter>,
    #[cfg(gqlift_interpreter)]
    runtime_subscriptions: bool,
    cache: Option<Mutex<Cache<Resolved<S>>>>,
}

#[bon::bon]
impl<S: Definition> Resolver<S> {
    /// Configure a generated schema connection with [`Self::builder`].
    ///
    /// By default every compiled operation is registered. Select a subset with
    /// `.registered_operations([operations::get_person::OPERATION])`.
    /// Exact documents in this resolver's registry are always accepted. Runtime documents and
    /// subscriptions default to disabled, regardless of Cargo feature unification
    /// or generated metadata. Opt in with `.runtime_documents(true)` for runtime
    /// queries and mutations, and `.runtime_subscriptions(true)` for subscriptions.
    /// Capacity defaults to 1,024 successful plans; zero disables the document cache.
    /// With an interpreter, `.limits(...)` configures preparation budgets; omitted
    /// limits use `gqlift::interpreter::Limits::default()`.
    /// Validation errors default to `ErrorDisclosure::Redacted`; set
    /// `.error_disclosure(ErrorDisclosure::Detailed)` for development or trusted
    /// clients. This policy is independent of introspection access.
    ///
    /// # Errors
    /// Returns [`Error::RuntimeSubscriptionsRequireDocuments`] if runtime subscriptions
    /// are enabled without runtime documents, [`Error::DynamicDisabled`] for runtime documents
    /// without the `interpreter` Cargo feature or generated runtime dispatch, and
    /// an error for invalid generated metadata.
    #[builder]
    pub fn new(
        #[builder(default = 1024)] capacity: usize,
        /// Register only these compiled operations for ID, exact document and
        /// normalized document lookup. Omit to register all, or pass `[]` for none.
        /// Duplicate entries have no effect. With runtime documents enabled,
        /// unselected documents can still execute as dynamic plans.
        #[builder(with = |operations: impl IntoIterator<Item = S::Operation>| operations.into_iter().collect())]
        registered_operations: Option<Vec<S::Operation>>,
        /// Accept runtime documents using this definition's generated metadata.
        /// Defaults to false, regardless of Cargo features or generated metadata.
        /// Available in every feature set; `true` fails at build without the
        /// `interpreter` feature.
        #[builder(default)]
        runtime_documents: bool,
        /// Allow subscription documents that do not match the registry.
        /// Defaults to false. Runtime document preparation must also be enabled.
        #[builder(default)]
        runtime_subscriptions: bool,
        /// Preparation budgets for submitted query text. Exact registered
        /// documents and names bypass preparation, even with an interpreter.
        #[cfg(gqlift_interpreter)]
        #[builder(default)]
        limits: gqlift::interpreter::Limits,
        /// Schema details included in runtime document validation messages.
        /// Redacted by default, independently of introspection access.
        #[builder(default)]
        error_disclosure: ErrorDisclosure,
    ) -> Result<Self, Error> {
        if runtime_subscriptions && !runtime_documents {
            return Err(Error::RuntimeSubscriptionsRequireDocuments);
        }
        #[cfg(gqlift_interpreter)]
        let interpreter = if runtime_documents {
            let schema = S::RUNTIME_SCHEMA.ok_or(Error::DynamicDisabled)?;
            Some(
                gqlift::interpreter::Interpreter::builder(schema)
                    .limits(limits)
                    .error_disclosure(error_disclosure)
                    .build()
                    .context(PreparationSnafu)?,
            )
        } else {
            None
        };
        #[cfg(not(gqlift_interpreter))]
        {
            let _ = error_disclosure;
            if runtime_documents {
                return Err(Error::DynamicDisabled);
            }
        }
        let operations = registered_operations.map_or(Cow::Borrowed(S::Operation::ALL), Cow::Owned);
        Ok(Self {
            document_ids: operations
                .iter()
                .map(|&operation| (operation.document_id(), operation))
                .collect(),
            documents: operations
                .iter()
                .map(|&operation| (operation.document(), operation))
                .collect(),
            #[cfg(gqlift_interpreter)]
            interpreter,
            #[cfg(gqlift_interpreter)]
            runtime_subscriptions,
            cache: NonZeroUsize::new(capacity).map(|capacity| Mutex::new(Cache::new(capacity))),
        })
    }

    fn select(operation: S::Operation, name: Option<&str>) -> Result<Resolved<S>, Error> {
        if let Some(name) = name
            && name != operation.name()
        {
            return Err(Error::UnknownOperation {
                name: name.to_owned(),
            });
        }
        Ok(Resolved::Registered(operation))
    }

    /// Resolve a persisted ID or supplied document without binding variables.
    /// Exact registered documents with a matching optional operation name bypass
    /// parsing, preparation limits, and the cache, with or without an interpreter.
    /// Other text requires an interpreter; text and operation selection identify a cache
    /// entry. Normalization happens only on a miss, after whole-document validation.
    ///
    /// # Errors
    /// Returns an unknown ID, selection, registration or interpreter error.
    pub fn resolve(&self, request: OperationRequest<'_>) -> Result<Resolved<S>, Error> {
        let name = request.operation_name;
        let text = match request.document {
            Document::Id(id) => {
                let &operation = self.document_ids.get(id).ok_or(Error::UnknownDocument)?;
                return Self::select(operation, name);
            }
            Document::Text(text) => text,
        };
        if let Some(&registered) = self.documents.get(text) {
            return Self::select(registered, name);
        }
        if !self.interpretation_enabled() {
            return Err(Error::DocumentsDisabled);
        }
        let Some(cache) = &self.cache else {
            return self.prepare(text, name);
        };
        let key = CacheKey {
            document: Sha256::digest(text.as_bytes()).into(),
            operation: name.map(|name| Sha256::digest(name.as_bytes()).into()),
        };
        {
            let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(resolved) = cache.get(&key) {
                return Ok(resolved);
            }
        }
        let resolved = self.prepare(text, name)?;
        let evicted = {
            let mut cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
            cache.insert(key, &resolved)
        };
        drop(evicted);
        Ok(resolved)
    }

    #[cfg_attr(
        not(gqlift_interpreter),
        allow(
            clippy::unused_self,
            reason = "The interpreter-enabled implementation reads resolver state."
        )
    )]
    fn interpretation_enabled(&self) -> bool {
        #[cfg(gqlift_interpreter)]
        {
            self.interpreter.is_some()
        }
        #[cfg(not(gqlift_interpreter))]
        {
            false
        }
    }

    #[cfg(gqlift_interpreter)]
    fn prepare(&self, text: &str, name: Option<&str>) -> Result<Resolved<S>, Error> {
        let interpreter = self.interpreter.as_ref().ok_or(Error::DocumentsDisabled)?;
        let parsed = interpreter.parse(text, name).context(PreparationSnafu)?;
        if !self.documents.is_empty()
            && let Some(&registered) = self.documents.get(parsed.normalized().as_str())
        {
            return Ok(Resolved::Registered(registered));
        }
        let plan = parsed.prepare().context(PreparationSnafu)?;
        if plan.kind() == operation::Kind::Subscription && !self.runtime_subscriptions {
            return Err(Error::RuntimeSubscriptionsDisabled);
        }
        Ok(Resolved::Dynamic(Arc::new(plan)))
    }

    #[cfg(not(gqlift_interpreter))]
    #[allow(
        clippy::unused_self,
        reason = "Keep the same method signature as interpreter-enabled preparation."
    )]
    fn prepare(&self, _: &str, _: Option<&str>) -> Result<Resolved<S>, Error> {
        Err(Error::DocumentsDisabled)
    }

    /// Inspect cache behavior without exposing the stored plans.
    #[must_use]
    pub fn cache_stats(&self) -> CacheStats {
        let Some(cache) = &self.cache else {
            return CacheStats {
                hits: 0,
                misses: 0,
                entries: 0,
            };
        };
        let cache = cache.lock().unwrap_or_else(PoisonError::into_inner);
        CacheStats {
            hits: cache.hits,
            misses: cache.misses,
            entries: cache.len(),
        }
    }
}
