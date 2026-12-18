//! Optional OpenTelemetry and fastrace instrumentation, scoped to application requests.
//!
//! `telemetry-{operations,phases,resolvers}` selects instrumentation coverage.
//! Runtime plans retain operation names when `telemetry-operations` or
//! `operation-directives` is enabled. Only `telemetry-operations` enables operation spans.
//! Enable `opentelemetry`, `fastrace`, or both to select tracing backends.
//! Disabled instrumentation expands to the original expressions, including future types.
//! Instrumentation stays inactive outside the shared [`with_options`] request scope.
//! The application owns providers/reporters, sampling, propagation, and export.
//! Resolver instrumentation also requires build-time selection with
//! `gqlift_build::CompilerBuilder::instrument_resolver`.

#[cfg(feature = "telemetry-resolvers")]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{borrow::Cow, future::Future};
#[cfg(any(
    feature = "fastrace",
    feature = "telemetry-operations",
    feature = "telemetry-resolvers"
))]
use std::{
    pin::Pin,
    task::{Context, Poll},
};

// Backend entry points share the classifications and lifetime handling below.
macro_rules! instrumentation {
    () => {
        #[cfg(feature = "telemetry-resolvers")]
        #[doc(hidden)]
        pub fn resolver<T, F: Future<Output = crate::Result<T>>>(
            owner: &'static str,
            field: &'static str,
            coordinate: &'static str,
            invoke: impl FnOnce() -> F,
        ) -> impl Future<Output = crate::Result<T>> {
            super::trace_resolver::<Context, _, _>(owner, field, coordinate, invoke)
        }

        #[cfg(feature = "telemetry-operations")]
        #[doc(hidden)]
        pub fn operation<F: Future>(
            kind: crate::operation::Kind,
            name: Option<&str>,
            future: F,
        ) -> impl Future<Output = F::Output>
        where
            F::Output: super::OperationOutcome,
        {
            super::trace_operation::<Context, _>(kind, name, future)
        }

        #[cfg(feature = "telemetry-phases")]
        #[doc(hidden)]
        pub fn phase<T, E>(
            processing: &'static str,
            invoke: impl FnOnce() -> Result<T, E>,
        ) -> Result<T, E> {
            super::trace_phase::<Context, _, _>(processing, invoke)
        }
    };
}

#[cfg(feature = "fastrace")]
#[doc(hidden)]
pub mod fastrace;
#[cfg(feature = "opentelemetry")]
#[doc(hidden)]
pub mod opentelemetry;

/// Runtime selection within the instrumentation compiled into the application.
#[derive(Clone, Copy, Debug, bon::Builder)]
#[non_exhaustive]
pub struct Options {
    /// Trace single-response GraphQL and fixed-endpoint execution.
    #[builder(default = true)]
    pub operations: bool,
    /// Trace runtime parsing, validation, planning, and variable coercion.
    #[builder(default)]
    pub phases: bool,
    /// Trace application resolvers explicitly selected during schema compilation.
    #[builder(default)]
    pub resolvers: bool,
    /// Maximum resolver spans started in this scope, including repeated list rows.
    /// A zero budget disables resolver spans before span or attribute construction.
    #[builder(default = 128)]
    pub max_resolver_spans: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self::builder().build()
    }
}

/// Apply instrumentation options and a shared resolver budget to each enabled backend.
///
/// Wrap the entire request, including operation resolution, to cover preparation
/// on dynamic cache misses. Options and parent spans are attached only during polling,
/// so suspended sibling tasks cannot inherit them. Use one scope per request;
/// nested scopes establish independent budgets. Each backend enforces the same budget.
///
/// OpenTelemetry captures the parent context and tracer at this call. Fastrace uses
/// the local parent during polling: wrap the request in the application's fastrace
/// span using `fastrace::future::FutureExt::in_span`. Without a fastrace parent,
/// that backend produces no spans. The application owns providers/reporters and export.
pub fn with_options<F: Future>(options: Options, future: F) -> impl Future<Output = F::Output> {
    #[cfg(feature = "opentelemetry")]
    let future = self::opentelemetry::with_options(options, future);
    #[cfg(feature = "fastrace")]
    let future = self::fastrace::with_options(options, future);
    future
}

// A structural wrapper stores the future once. Moving it into an async block
// and then pinning it can duplicate its storage in the generated state machine.
#[cfg(any(feature = "fastrace", feature = "telemetry-resolvers"))]
pin_project_lite::pin_project! {
    struct OnPoll<F, E> {
        #[pin]
        future: F,
        enter: E,
    }
}

#[cfg(any(feature = "fastrace", feature = "telemetry-resolvers"))]
impl<F: Future, E: Fn() -> G, G> Future for OnPoll<F, E> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let _guard = (this.enter)();
        this.future.poll(cx)
    }
}

#[cfg(any(feature = "fastrace", feature = "telemetry-resolvers"))]
fn on_poll<F: Future, E: Fn() -> G, G>(future: F, enter: E) -> impl Future<Output = F::Output> {
    OnPoll { future, enter }
}

struct Scope {
    options: Options,
    #[cfg(feature = "telemetry-resolvers")]
    remaining: AtomicUsize,
}

impl Scope {
    fn new(options: Options) -> Self {
        Self {
            options,
            #[cfg(feature = "telemetry-resolvers")]
            remaining: AtomicUsize::new(options.max_resolver_spans),
        }
    }
}

type Attribute = (&'static str, Cow<'static, str>);

#[cfg(any(
    feature = "fastrace",
    feature = "telemetry-operations",
    feature = "telemetry-resolvers"
))]
fn attribute(key: &'static str, value: impl Into<Cow<'static, str>>) -> Attribute {
    (key, value.into())
}

trait Backend {
    type Span: Span;
    fn current() -> Self;
    fn scope(&self) -> Option<&Scope>;
    fn start(
        &self,
        name: &'static str,
        processing: &'static str,
        attributes: impl IntoIterator<Item = Attribute>,
    ) -> Self::Span;
}

trait Span: Sync {
    fn enter(&self) -> impl Sized;
    fn error(&self, error: &'static str);
}

struct ActiveSpan<S: Span> {
    inner: S,
    completed: bool,
}

impl<S: Span> ActiveSpan<S> {
    fn new(inner: S) -> Self {
        Self {
            inner,
            completed: false,
        }
    }

    #[cfg(feature = "telemetry-resolvers")]
    fn in_span<F: Future>(&self, future: F) -> impl Future<Output = F::Output> {
        on_poll(future, || self.inner.enter())
    }

    fn finish(&mut self, error: Option<&'static str>) {
        if let Some(error) = error {
            self.inner.error(error);
        }
        self.completed = true;
    }
}

impl<S: Span> Drop for ActiveSpan<S> {
    fn drop(&mut self) {
        if !self.completed {
            self.finish(Some(if std::thread::panicking() {
                "panic"
            } else {
                "cancelled"
            }));
        }
    }
}

/// Generated resolver support. Unselected schema fields never call this function.
#[cfg(feature = "telemetry-resolvers")]
async fn trace_resolver<B: Backend, T, F: Future<Output = crate::Result<T>>>(
    owner: &'static str,
    field: &'static str,
    coordinate: &'static str,
    invoke: impl FnOnce() -> F,
) -> crate::Result<T> {
    let context = B::current();
    let enabled = context.scope().is_some_and(|scope| {
        scope.options.resolvers
            && scope
                .remaining
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
    });
    if !enabled {
        return invoke().await;
    }
    let mut span = ActiveSpan::new(context.start(
        "GraphQL Field Execution",
        "resolve",
        [
            attribute("graphql.field.parent_type", owner),
            attribute("graphql.field.name", field),
            attribute("graphql.field.schema_coordinate", coordinate),
        ],
    ));
    // Resolver construction can itself perform work; construct under the span,
    // then keep its context current only while the returned future is polled.
    let result = span.in_span(async { invoke().await }).await;
    span.finish(result.as_ref().err().map(|_| "resolver_error"));
    result
}

/// Outcome classification shared by GraphQL and fixed-endpoint execution.
#[cfg(feature = "telemetry-operations")]
#[doc(hidden)]
pub trait OperationOutcome {
    /// Static error category, or no error for successful execution.
    fn error_type(&self) -> Option<&'static str>;
}

#[cfg(feature = "telemetry-operations")]
impl OperationOutcome for Result<crate::operation::ExecutionResult, crate::operation::Error> {
    fn error_type(&self) -> Option<&'static str> {
        match self {
            Ok(crate::operation::ExecutionResult {
                status: crate::operation::ExecutionStatus::Success,
                ..
            }) => None,
            Ok(crate::operation::ExecutionResult {
                status: crate::operation::ExecutionStatus::FieldErrors,
                ..
            }) => Some("field_errors"),
            Ok(crate::operation::ExecutionResult {
                status: crate::operation::ExecutionStatus::RequestError,
                ..
            }) => Some("request_error"),
            Err(crate::operation::Error::Input { .. }) => Some("variable_coercion"),
            Err(crate::operation::Error::Encoding { .. }) => Some("encoding"),
            Err(_) => Some("operation_error"),
        }
    }
}

#[cfg(feature = "telemetry-operations")]
impl OperationOutcome
    for Result<crate::contract::EncodedEndpoint, crate::contract::ExecutionError>
{
    fn error_type(&self) -> Option<&'static str> {
        use crate::contract::ExecutionError;
        match self {
            Ok(_) => None,
            Err(ExecutionError::Input { .. }) => Some("variable_coercion"),
            Err(ExecutionError::Request { .. }) => Some("request_error"),
            Err(ExecutionError::Fields { .. }) => Some("field_errors"),
            Err(ExecutionError::Encoding { .. }) => Some("encoding"),
            Err(ExecutionError::Projection { .. }) => Some("projection"),
        }
    }
}

/// Generated operation support, from variable binding through response encoding.
#[cfg(feature = "telemetry-operations")]
fn trace_operation<B: Backend, F: Future>(
    kind: crate::operation::Kind,
    name: Option<&str>,
    future: F,
) -> impl Future<Output = F::Output>
where
    F::Output: OperationOutcome,
{
    OperationTrace::<B, _> {
        future,
        kind,
        name,
        started: false,
        span: None,
    }
}

// Store the operation once, including before the first poll. An async wrapper
// retains the incoming future as well as its suspended state; nesting backends
// then multiplies large registered futures, even outside a tracing scope.
#[cfg(feature = "telemetry-operations")]
pin_project_lite::pin_project! {
    struct OperationTrace<'a, B: Backend, F> {
        #[pin]
        future: F,
        kind: crate::operation::Kind,
        name: Option<&'a str>,
        started: bool,
        span: Option<ActiveSpan<B::Span>>,
    }
}

#[cfg(feature = "telemetry-operations")]
impl<B: Backend, F> Future for OperationTrace<'_, B, F>
where
    F: Future,
    F::Output: OperationOutcome,
{
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        if !std::mem::replace(this.started, true) {
            let context = B::current();
            if context
                .scope()
                .is_some_and(|scope| scope.options.operations)
            {
                let kind = match this.kind {
                    crate::operation::Kind::Query => "query",
                    crate::operation::Kind::Mutation => "mutation",
                    crate::operation::Kind::Subscription => "subscription",
                };
                let attributes = std::iter::once(attribute("graphql.operation.type", kind)).chain(
                    this.name
                        .map(|name| attribute("graphql.operation.name", name.to_owned())),
                );
                *this.span = Some(ActiveSpan::new(context.start(
                    "GraphQL Operation Execution",
                    "execute",
                    attributes,
                )));
            }
        }
        let result = {
            let _guard = this.span.as_ref().map(|span| span.inner.enter());
            this.future.poll(cx)
        };
        if let Poll::Ready(result) = &result
            && let Some(mut span) = this.span.take()
        {
            let error = result.error_type();
            span.finish(error);
        }
        result
    }
}

/// Synchronous preparation/coercion support, with fixed phase classifications.
#[cfg(feature = "telemetry-phases")]
fn trace_phase<B: Backend, T, E>(
    processing: &'static str,
    invoke: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let context = B::current();
    if !context.scope().is_some_and(|scope| scope.options.phases) {
        return invoke();
    }
    let name = match processing {
        "parse" => "GraphQL Document Parsing",
        "validate" => "GraphQL Document Validation",
        "plan" => "GraphQL Operation Planning",
        "variable_coercion" => "GraphQL Variable Coercion",
        _ => "GraphQL Processing",
    };
    let mut span = ActiveSpan::new(context.start(name, processing, []));
    let result = {
        let _guard = span.inner.enter();
        invoke()
    };
    span.finish(result.as_ref().err().map(|_| processing));
    result
}

#[cfg(test)]
mod tests {
    use super::Options;

    #[test]
    fn telemetry_builder_preserves_defaults_and_explicit_zero_budget() {
        for options in [Options::default(), Options::builder().build()] {
            assert!(options.operations);
            assert!(!options.phases);
            assert!(!options.resolvers);
            assert_eq!(options.max_resolver_spans, 128);
        }
        let options = Options::builder()
            .resolvers(true)
            .max_resolver_spans(0)
            .build();
        assert_eq!(options.max_resolver_spans, 0);
    }
}
