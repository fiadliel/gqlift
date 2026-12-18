//! Transport-independent sources for registered and runtime subscriptions.
//!
//! Generated `run` functions open a source and return a runner whose `next`
//! method creates fresh event resources, executes, and returns owned response
//! bytes. An asynchronous application factory supplies request state and loaders.
//! Cancelling `next` retains the received event for retry with fresh resources.
//! Context factories and resolvers can run more than once for the same event.
//! Each subscription executes one event at a time in source order, without prefetch.
//! A slow event delays that subscription; callers and sources choose buffering policy.
//! The low-level `subscribe` and `execute_event` entry points remain available.
//! Dropping a source or runner cancels it; gqlift starts no background tasks.
//! [`Executable`] supplies generated registry dispatch with an async response
//! callback. Generated `stream` entry points retain decoded inputs internally.

use std::{pin::Pin, sync::Arc};

use futures_util::Stream;
use snafu::Snafu;

/// A runtime-independent deadline future that resolves when a timeout expires.
pub type Deadline = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Runtime-independent per-step timeout factory for subscription setup and event execution.
///
/// Each call to [`Self::start`] creates a fresh deadline (for example, wrapping
/// `tokio::time::sleep`). Idle time waiting for the next source event is not timed.
#[derive(Clone)]
pub struct Timeout(Arc<dyn Fn() -> Deadline + Send + Sync>);

impl std::fmt::Debug for Timeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Timeout(..)")
    }
}

impl Timeout {
    /// Construct a timeout factory from a closure returning a fresh deadline future.
    ///
    /// On runtimes with cooperative budgeting (such as Tokio), wrapping the timer
    /// in `tokio::task::unconstrained` is recommended so the deadline can fire
    /// even if sibling work on the same task has already consumed the budget.
    pub fn new<F, Fut>(make: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        Self(Arc::new(move || Box::pin(make())))
    }

    /// Start a fresh deadline future.
    pub fn start(&self) -> Deadline {
        (self.0)()
    }
}

/// Error behavior, execution limits and timeouts for a subscription stream.
#[derive(Clone, Debug, Default, bon::Builder)]
#[non_exhaustive]
pub struct Options {
    /// GraphQL error behavior applied independently to every event.
    #[builder(default)]
    pub on_error: crate::execution::ErrorBehavior,
    /// Fresh resolver-call and returned-list-item limits for each event and retry.
    pub limits: Option<crate::execution::ExecutionLimits>,
    /// Fresh timeout for each event execution and retry, excluding idle waits.
    /// Stream entry points also apply a separate timeout to source setup.
    pub timeout: Option<Timeout>,
}

/// One application event or a terminal failure of its source.
///
/// An event's resolver error is encoded as a GraphQL field error and does not
/// end the subscription. `Failed` ends it without producing an event response.
pub enum SourceEvent<T> {
    /// Execute one event using the ordinary GraphQL field-error rules.
    Event(crate::Result<T>),
    /// The backend source failed; no later source items may execute.
    Failed(crate::ResolverError),
}

/// An application source. Returning `None` means normal completion.
/// Low-level callers must stop polling after [`SourceEvent::Failed`].
pub type Source<'a, T> = Pin<Box<dyn Stream<Item = SourceEvent<T>> + Send + 'a>>;

/// Owned response bytes and execution metadata from one subscription event.
#[derive(Debug)]
pub struct EncodedResponse {
    /// A complete GraphQL JSON response, independent of event resources.
    pub body: Vec<u8>,
    /// Whether this event succeeded, contains field errors, or was rejected by request policy.
    pub status: crate::operation::ExecutionStatus,
}

/// Generated subscription dispatch independent of an HTTP framework or runtime.
///
/// The execution future retains decoded inputs and subscription resources, avoiding
/// a self-referential stream. Dropping it cancels setup or the active source.
pub trait Executable<A>: crate::schema::Executable<A> {
    /// Bind variables and forward encoded events until completion or cancellation.
    ///
    /// `resources` runs once for source setup and once per event. Setup loaders are
    /// dropped after the source opens; setup request state lives with the source.
    /// `send` applies backpressure: the next event is not requested until it returns.
    /// Return `ControlFlow::Break(())` to unsubscribe. Neither callback requires
    /// `'static` data, and no background task is started.
    ///
    /// # Errors
    /// Returns request policy, input, resource, source, or encoding failures. Field errors are
    /// encoded in event responses and do not terminate the subscription.
    fn execute_subscription<F, Fut, SendResponse, SendFut>(
        operation: Self::Operation,
        api: &A,
        variables: &(impl crate::input::VariableValues + ?Sized),
        resources: F,
        send: SendResponse,
    ) -> impl Future<Output = Result<(), Error>> + Send
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = crate::Result<(Self::Request, Self::Loaders)>> + Send,
        SendResponse: FnMut(EncodedResponse) -> SendFut + Send,
        SendFut: Future<Output = std::ops::ControlFlow<()>> + Send,
    {
        Self::execute_subscription_with_options(
            operation,
            api,
            variables,
            Options::default(),
            resources,
            send,
        )
    }

    /// Execute with optional fresh per-event budgets and setup/event timeouts.
    fn execute_subscription_with_options<F, Fut, SendResponse, SendFut>(
        operation: Self::Operation,
        api: &A,
        variables: &(impl crate::input::VariableValues + ?Sized),
        options: Options,
        resources: F,
        send: SendResponse,
    ) -> impl Future<Output = Result<(), Error>> + Send
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = crate::Result<(Self::Request, Self::Loaders)>> + Send,
        SendResponse: FnMut(EncodedResponse) -> SendFut + Send,
        SendFut: Future<Output = std::ops::ControlFlow<()>> + Send;

    /// Dispatch a runtime subscription plan through generated schema sources.
    fn execute_dynamic_subscription_with_options<F, Fut, SendResponse, SendFut>(
        api: &A,
        plan: &crate::dynamic::Plan,
        variables: &(impl crate::input::VariableValues + ?Sized),
        options: Options,
        resources: F,
        send: SendResponse,
    ) -> impl Future<Output = Result<(), Error>> + Send
    where
        F: FnMut() -> Fut + Send,
        Fut: Future<Output = crate::Result<(Self::Request, Self::Loaders)>> + Send,
        SendResponse: FnMut(EncodedResponse) -> SendFut + Send,
        SendFut: Future<Output = std::ops::ControlFlow<()>> + Send,
    {
        let _ = (api, plan, options, variables, resources, send);
        std::future::ready(Err(Error::NotSubscription))
    }
}

/// A failure establishing or running a subscription.
/// Runner failures are terminal; subsequent `next` calls return `Ok(None)`.
#[derive(Debug, Snafu)]
#[non_exhaustive]
pub enum Error {
    /// A fixed-endpoint event failed execution or projection.
    #[snafu(display("The subscription endpoint event failed."))]
    Endpoint {
        /// Owned execution diagnostics for endpoint error policies.
        source: crate::contract::ExecutionError,
    },
    /// A query or mutation was passed to subscription-only dispatch.
    #[snafu(display("The selected operation is not a subscription."))]
    NotSubscription,
    /// Request policy rejected the subscription before opening its source.
    #[snafu(display("The subscription request was rejected."))]
    Request {
        /// Retained public request policy failure.
        source: crate::ResolverError,
    },
    /// Variables or root arguments could not be coerced.
    #[snafu(display("Invalid subscription inputs."))]
    #[snafu(context(false))]
    Input {
        /// Retained input diagnostic.
        source: crate::input::InputError,
    },
    /// The application's source resolver failed.
    #[snafu(display("The subscription source could not be established."))]
    Source {
        /// Retained resolver failure.
        source: crate::ResolverError,
    },
    /// An established backend event source failed.
    #[snafu(display("The subscription source failed."))]
    Stream {
        /// Retained backend failure.
        source: crate::ResolverError,
    },
    /// Fresh request state and loaders could not be constructed for an event.
    #[snafu(display("Subscription event resources could not be created."))]
    #[snafu(visibility(pub(crate)))]
    Context {
        /// Retained application failure, such as expired authorization.
        source: crate::ResolverError,
    },
    /// An event response could not be encoded.
    #[snafu(display("The subscription response could not be encoded."))]
    #[snafu(context(false))]
    Encoding {
        /// Retained encoder failure.
        source: serde_json::Error,
    },
    /// Subscription setup or event execution exceeded its configured timeout.
    #[snafu(display("The subscription timed out."))]
    Timeout,
}
