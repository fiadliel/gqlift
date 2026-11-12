//! OpenTelemetry request scoping. The application owns the tracer provider.

use std::future::Future;

use ::opentelemetry::{
    Context as OtelContext, KeyValue, global,
    trace::{FutureExt, SpanKind, Status, TraceContextExt, Tracer},
};

use super::{Attribute, Backend, Options, Scope, Span};

struct Request {
    scope: Scope,
    tracer: global::BoxedTracer,
}

pub(super) fn with_options<F: Future>(
    options: Options,
    future: F,
) -> impl Future<Output = F::Output> {
    let request = Request {
        scope: Scope::new(options),
        tracer: global::tracer("gqlift"),
    };
    future.with_context(OtelContext::current().with_value(request))
}

struct Context(OtelContext);

impl Backend for Context {
    type Span = ActiveSpan;

    fn current() -> Self {
        Self(OtelContext::current())
    }

    fn scope(&self) -> Option<&Scope> {
        self.0.get::<Request>().map(|request| &request.scope)
    }

    fn start(
        &self,
        name: &'static str,
        processing: &'static str,
        attributes: impl IntoIterator<Item = Attribute>,
    ) -> ActiveSpan {
        let tracer = &self
            .0
            .get::<Request>()
            .expect("active telemetry scope")
            .tracer;
        let span = tracer
            .span_builder(name)
            .with_kind(SpanKind::Internal)
            .with_attributes(
                std::iter::once(KeyValue::new("graphql.processing.type", processing)).chain(
                    attributes
                        .into_iter()
                        .map(|(key, value)| KeyValue::new(key, value)),
                ),
            )
            .start_with_context(tracer, &self.0);
        ActiveSpan(self.0.with_span(span))
    }
}

struct ActiveSpan(OtelContext);

impl Span for ActiveSpan {
    fn enter(&self) -> impl Sized {
        self.0.clone().attach()
    }

    fn error(&self, error: &'static str) {
        self.0.span().set_status(Status::error(""));
        self.0
            .span()
            .set_attribute(KeyValue::new("error.type", error));
    }
}

impl Drop for ActiveSpan {
    fn drop(&mut self) {
        self.0.span().end();
    }
}

instrumentation!();
