//! Fastrace request scoping, using the same span names and attributes as OpenTelemetry.
//!
//! The application enables fastrace's `enable` feature and configures its reporter,
//! sampling, and transport parent span. No OpenTelemetry dependency is required.

use std::{cell::RefCell, future::Future, sync::Arc};

use ::fastrace::{Span as FastSpan, collector::SpanContext};

use super::Options;
use super::{Attribute, Backend, Scope, Span};

thread_local! {
    static CURRENT: RefCell<Option<Arc<Scope>>> = const { RefCell::new(None) };
}

struct ScopeGuard(Option<Arc<Scope>>);

impl ScopeGuard {
    fn enter(scope: Arc<Scope>) -> Self {
        Self(CURRENT.with(|current| current.replace(Some(scope))))
    }
}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        CURRENT.with(|current| current.replace(self.0.take()));
    }
}

pub(super) fn with_options<F: Future>(
    options: Options,
    future: F,
) -> impl Future<Output = F::Output> {
    let scope = Arc::new(Scope::new(options));
    // Each poll clones the Arc into TLS. Dropping the guard restores the outer
    // scope, costing one atomic increment and decrement per poll.
    super::on_poll(future, move || ScopeGuard::enter(Arc::clone(&scope)))
}

struct Context(Option<Arc<Scope>>);

impl Backend for Context {
    type Span = ActiveSpan;

    fn current() -> Self {
        // Looking up a parent initializes fastrace's per-thread span stack.
        // Skip that allocation outside a gqlift telemetry scope.
        Self(CURRENT.with(|current| {
            let current = current.borrow();
            let scope = current.as_ref()?;
            SpanContext::current_local_parent()?;
            Some(Arc::clone(scope))
        }))
    }

    fn scope(&self) -> Option<&Scope> {
        self.0.as_deref()
    }

    fn start(
        &self,
        name: &'static str,
        processing: &'static str,
        attributes: impl IntoIterator<Item = Attribute>,
    ) -> ActiveSpan {
        ActiveSpan(FastSpan::enter_with_local_parent(name).with_properties(|| {
            std::iter::once(super::attribute("graphql.processing.type", processing))
                .chain(attributes)
        }))
    }
}

struct ActiveSpan(FastSpan);

impl Span for ActiveSpan {
    fn enter(&self) -> impl Sized {
        self.0.set_local_parent()
    }

    fn error(&self, error: &'static str) {
        // fastrace-opentelemetry 0.19.0 maps this property to Status::Error.
        self.0
            .add_properties(|| [("span.status_code", "error"), ("error.type", error)]);
    }
}

instrumentation!();
