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
//! - `interpreter` feature: Enables runtime document parsing, formatting-variant
//!   matching against registered operations, dynamic plan caching, and opt-in
//!   runtime subscriptions.

pub mod http;
pub mod sse;
pub mod streaming;
mod variables;
pub mod ws;

#[cfg(feature = "interpreter")]
use std::sync::Arc;
use std::{
    collections::{HashMap, VecDeque},
    sync::{Mutex, PoisonError},
};

#[cfg(feature = "interpreter")]
use gqlift::dynamic;
#[cfg(feature = "interpreter")]
pub use gqlift::interpreter::ErrorDisclosure;
use gqlift::{
    operation::{self, Registered},
    schema::Definition,
};
use sha2::{Digest, Sha256};
use snafu::Snafu;
pub use variables::JsonVariables;

/// The ways a caller can identify an operation, independently of HTTP.
#[derive(Clone, Copy, Debug)]
pub enum OperationRequest<'a> {
    /// Look up an exact registered name without a query document.
    Registered {
        /// Exact GraphQL operation name.
        name: &'a str,
    },
    /// Select an operation from a supplied document.
    Document {
        /// Original query text, including formatting.
        text: &'a str,
        /// Operation to select, required for multi-operation documents.
        name: Option<&'a str>,
    },
}

/// A resolved operation; each request still binds inputs and executes resolvers.
pub enum Resolved<S: Definition> {
    /// Execute a generated registered entry directly.
    Registered(S::Operation),
    /// Execute a shared immutable runtime plan.
    #[cfg(feature = "interpreter")]
    Dynamic(Arc<dynamic::Plan>),
}

impl<S: Definition> std::fmt::Debug for Resolved<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Registered(operation) => f
                .debug_tuple("Registered")
                .field(&operation.name())
                .finish(),
            #[cfg(feature = "interpreter")]
            Self::Dynamic(plan) => f.debug_tuple("Dynamic").field(plan).finish(),
        }
    }
}

impl<S: Definition> Clone for Resolved<S> {
    fn clone(&self) -> Self {
        match self {
            Self::Registered(operation) => Self::Registered(*operation),
            #[cfg(feature = "interpreter")]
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
            #[cfg(feature = "interpreter")]
            Self::Dynamic(plan) => {
                S::execute_dynamic_subscription_with_options(
                    api, plan, variables, options, resources, send,
                )
                .await
            }
        }
    }

    /// Bind, execute, and encode with a generated schema's concrete dispatch.
    /// Returns the encoder's execution status without inspecting the bytes.
    ///
    /// # Errors
    /// Returns variable-coercion or encoding failures. A runtime plan requires
    /// bindings generated with runtime dispatch enabled.
    pub async fn execute<'a, A>(
        &self,
        api: &A,
        context: impl gqlift::wiring::IntoResolverContext<'a, S::Request, S::Loaders>,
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
                S::execute_registered(*operation, api, context, variables, output).await
            }
            #[cfg(feature = "interpreter")]
            Self::Dynamic(plan) => S::execute_dynamic(api, context, plan, variables, output).await,
        }
    }

    /// Bind, execute, and encode with an explicit operation budget.
    /// Returns the encoder's execution status without inspecting the bytes.
    ///
    /// # Errors
    /// Returns variable-coercion or encoding failures. A runtime plan requires
    /// bindings generated with runtime dispatch enabled.
    pub async fn execute_budgeted<'a, A>(
        &self,
        api: &A,
        context: impl gqlift::wiring::IntoResolverContext<'a, S::Request, S::Loaders>,
        budget: &gqlift::execution::ExecutionBudget,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
        output: &mut Vec<u8>,
    ) -> Result<gqlift::operation::ExecutionResult, gqlift::operation::Error>
    where
        S: gqlift::schema::BudgetedExecutable<A>,
        S::Request: 'a,
        S::Loaders: 'a,
    {
        let context = context.into_resolver_context();
        if self.kind() == operation::Kind::Subscription {
            return Err(operation::Error::SubscriptionRequiresStream);
        }
        match self {
            Self::Registered(operation) => {
                S::execute_registered_budgeted(*operation, api, context, budget, variables, output)
                    .await
            }
            #[cfg(feature = "interpreter")]
            Self::Dynamic(plan) => {
                S::execute_dynamic_budgeted(api, context, budget, plan, variables, output).await
            }
        }
    }

    /// Binds inputs before the context factory constructs request resources from typed
    /// operation directives.
    /// Executes the operation with the error behavior specified by `on_error`.
    ///
    /// # Errors
    /// Returns binding or encoding failures. Context rejection is an encoded request error.
    #[cfg(feature = "operation-directives")]
    pub async fn execute_with_context<A, F>(
        &self,
        api: &A,
        variables: &(impl gqlift::input::VariableValues + ?Sized),
        budget: Option<&gqlift::execution::ExecutionBudget>,
        on_error: gqlift::execution::ErrorBehavior,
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
                S::execute_registered_with_context(
                    *operation, api, variables, budget, on_error, output, context,
                )
                .await
            }
            #[cfg(feature = "interpreter")]
            Self::Dynamic(plan) => {
                S::execute_dynamic_with_context(
                    api, plan, variables, budget, on_error, output, context,
                )
                .await
            }
        }
    }

    /// Whether this operation is a query, mutation, or subscription.
    #[must_use]
    pub fn kind(&self) -> operation::Kind {
        match self {
            Self::Registered(operation) => operation.kind(),
            #[cfg(feature = "interpreter")]
            Self::Dynamic(plan) => plan.kind(),
        }
    }
}

/// Operation selection or preparation failed before execution.
#[derive(Debug, Snafu)]
pub enum Error {
    /// Runtime documents were enabled without generated runtime metadata.
    #[snafu(display(
        "Runtime documents require generated runtime dispatch. Add `.runtime_dispatch(true)` to `gqlift_build::Compiler::builder()` in build.rs and rebuild."
    ))]
    DynamicDisabled,
    /// No operation has this registered name.
    #[snafu(display("Unknown registered operation {name:?}."))]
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
    #[cfg(feature = "interpreter")]
    #[snafu(display("The query could not be prepared."))]
    Preparation {
        /// Retained parse, validation, or planning diagnostic.
        source: gqlift::interpreter::Error,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CacheKey {
    document: [u8; 32],
    operation: Option<[u8; 32]>,
}

struct Cache<S: Definition> {
    entries: HashMap<CacheKey, Resolved<S>>,
    order: VecDeque<CacheKey>,
    hits: usize,
    misses: usize,
}

/// Local cache counters. Registered names and exact documents bypass this cache.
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
/// evicted in insertion order. Active requests retain their plans after eviction.
/// Concurrent misses can prepare independently; no lock is held during parsing,
/// planning, binding, execution, or encoding. Invalid requests are not cached.
pub struct Resolver<S: Definition> {
    names: HashMap<&'static str, S::Operation>,
    documents: HashMap<&'static str, S::Operation>,
    #[cfg(feature = "interpreter")]
    interpreter: Option<gqlift::interpreter::Schema>,
    #[cfg(feature = "interpreter")]
    runtime_subscriptions: bool,
    capacity: usize,
    cache: Mutex<Cache<S>>,
}

#[bon::bon]
impl<S: Definition> Resolver<S> {
    /// Configure a generated schema connection with [`Self::builder`].
    ///
    /// Exact registered documents are always accepted. Other documents require
    /// `.runtime_documents(true)`, regardless of Cargo feature unification.
    /// Runtime subscriptions additionally require `.runtime_subscriptions(true)`.
    /// Registered subscription matches remain accepted without that opt-in.
    /// Capacity defaults to 1,024 successful plans; zero disables the document cache.
    /// With an interpreter, `.limits(...)` configures preparation budgets; omitted
    /// limits use `gqlift::interpreter::Limits::default()`.
    /// Validation errors default to `ErrorDisclosure::Redacted`; set
    /// `.error_disclosure(ErrorDisclosure::Detailed)` for development or trusted
    /// clients. This policy is independent of introspection access.
    ///
    /// # Errors
    /// Returns an error for missing runtime dispatch or invalid generated metadata
    /// when runtime documents are enabled. Generate runtime dispatch with
    /// `.runtime_dispatch(true)` on `gqlift_build::Compiler::builder()` in `build.rs`.
    #[builder]
    #[cfg_attr(
        not(feature = "interpreter"),
        allow(
            clippy::unnecessary_wraps,
            reason = "Keep the fallible builder API stable across feature sets."
        )
    )]
    pub fn new(
        #[builder(default = 1024)] capacity: usize,
        /// Accept runtime documents using this definition's generated metadata.
        /// Disabled by default, independently of Cargo feature unification.
        #[cfg(feature = "interpreter")]
        #[builder(default)]
        runtime_documents: bool,
        /// Allow subscription documents that do not match the registry. Disabled
        /// by default, independently of runtime query/mutation interpretation.
        #[cfg(feature = "interpreter")]
        #[builder(default)]
        runtime_subscriptions: bool,
        /// Preparation budgets for submitted query text. Exact registered
        /// documents and names bypass preparation, even with an interpreter.
        #[cfg(feature = "interpreter")]
        #[builder(default)]
        limits: gqlift::interpreter::Limits,
        /// Schema details included in runtime document validation messages.
        /// Redacted by default, independently of introspection access.
        #[cfg(feature = "interpreter")]
        #[builder(default)]
        error_disclosure: ErrorDisclosure,
    ) -> Result<Self, Error> {
        #[cfg(feature = "interpreter")]
        let interpreter = if runtime_documents {
            let schema = S::RUNTIME_SCHEMA.ok_or(Error::DynamicDisabled)?;
            Some(
                gqlift::interpreter::Schema::with_limits(schema, limits)
                    .map_err(|source| Error::Preparation { source })?
                    .with_error_disclosure(error_disclosure),
            )
        } else {
            None
        };
        Ok(Self {
            names: S::Operation::ALL
                .iter()
                .map(|&operation| (operation.name(), operation))
                .collect(),
            documents: S::Operation::ALL
                .iter()
                .map(|&operation| (operation.document(), operation))
                .collect(),
            #[cfg(feature = "interpreter")]
            interpreter,
            #[cfg(feature = "interpreter")]
            runtime_subscriptions,
            capacity,
            cache: Mutex::new(Cache {
                entries: HashMap::new(),
                order: VecDeque::new(),
                hits: 0,
                misses: 0,
            }),
        })
    }

    /// Resolve a registered name or supplied document without binding variables.
    /// Exact registered documents with a matching optional operation name bypass
    /// parsing, preparation limits, and the cache, with or without an interpreter.
    /// Other text requires an interpreter; text and operation selection identify a cache
    /// entry. Normalization happens only on a miss, after whole-document validation.
    ///
    /// # Errors
    /// Returns unknown-name, unregistered-document, or interpreter diagnostics.
    pub fn resolve(&self, request: OperationRequest<'_>) -> Result<Resolved<S>, Error> {
        let (text, name) = match request {
            OperationRequest::Registered { name } => {
                return self
                    .names
                    .get(name)
                    .copied()
                    .map(Resolved::Registered)
                    .ok_or_else(|| Error::UnknownOperation {
                        name: name.to_owned(),
                    });
            }
            OperationRequest::Document { text, name } => (text, name),
        };
        if let Some(&registered) = self.documents.get(text) {
            if let Some(name) = name
                && name != registered.name()
            {
                return Err(Error::UnknownOperation {
                    name: name.to_owned(),
                });
            }
            return Ok(Resolved::Registered(registered));
        }
        if !self.interpretation_enabled() {
            return Err(Error::DocumentsDisabled);
        }
        if self.capacity == 0 {
            return self.prepare(text, name);
        }
        let key = CacheKey {
            document: Sha256::digest(text.as_bytes()).into(),
            operation: name.map(|name| Sha256::digest(name.as_bytes()).into()),
        };
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(resolved) = cache.entries.get(&key).cloned() {
                cache.hits += 1;
                return Ok(resolved);
            }
            cache.misses += 1;
        }
        let resolved = self.prepare(text, name)?;
        {
            let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if !cache.entries.contains_key(&key) {
                if cache.entries.len() == self.capacity
                    && let Some(oldest) = cache.order.pop_front()
                {
                    cache.entries.remove(&oldest);
                }
                cache.order.push_back(key);
                cache.entries.insert(key, resolved.clone());
            }
        }
        Ok(resolved)
    }

    #[cfg_attr(
        not(feature = "interpreter"),
        allow(
            clippy::unused_self,
            reason = "The interpreter-enabled implementation reads resolver state."
        )
    )]
    fn interpretation_enabled(&self) -> bool {
        #[cfg(feature = "interpreter")]
        {
            self.interpreter.is_some()
        }
        #[cfg(not(feature = "interpreter"))]
        {
            false
        }
    }

    #[cfg(feature = "interpreter")]
    fn prepare(&self, text: &str, name: Option<&str>) -> Result<Resolved<S>, Error> {
        let interpreter = self.interpreter.as_ref().ok_or(Error::DocumentsDisabled)?;
        let parsed = interpreter
            .parse(text, name)
            .map_err(|source| Error::Preparation { source })?;
        if let Some(&registered) = self.documents.get(parsed.normalized().as_str()) {
            return Ok(Resolved::Registered(registered));
        }
        let plan = parsed
            .prepare()
            .map_err(|source| Error::Preparation { source })?;
        if plan.kind() == operation::Kind::Subscription && !self.runtime_subscriptions {
            return Err(Error::RuntimeSubscriptionsDisabled);
        }
        Ok(Resolved::Dynamic(Arc::new(plan)))
    }

    #[cfg(not(feature = "interpreter"))]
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
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        CacheStats {
            hits: cache.hits,
            misses: cache.misses,
            entries: cache.entries.len(),
        }
    }
}
