//! Selective instrumentation, async lifetime behavior, and compile-out contracts.

use std::{
    borrow::Cow,
    future::{Future, poll_fn},
    task::Poll,
};

use futures::executor::block_on;
use gqlift::ResolverError;

#[cfg(feature = "opentelemetry")]
static OTEL_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

mod schema {
    gqlift::include_schema!("telemetry.rs");
}
mod baseline {
    gqlift::include_schema!("telemetry-baseline.rs");
}

struct Api;

macro_rules! implement {
    ($schema:ident) => {
        impl $schema::Schema for Api {
            type Request = ();
            type Loaders = ();
        }

        impl $schema::Models for Api {
            type Person = i32;
        }
        impl $schema::objects::query::Resolvers for Api {
            fn resolve_person<'a>(
                &'a self,
                _: $schema::objects::query::context::Person<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<i32>> + Send + 'a {
                std::future::ready(Ok(1))
            }
            fn resolve_people<'a>(
                &'a self,
                _: $schema::objects::query::context::People<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<Vec<i32>>> + Send + 'a {
                std::future::ready(Ok(vec![1, 2]))
            }
            fn resolve_lookup<'a>(
                &'a self,
                cx: $schema::objects::query::context::Lookup<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<i32>> + Send + 'a {
                let id = cx.args.id;
                let mut suspended = false;
                poll_fn(move |cx| {
                    assert_ne!(id, 998, "resolver panic");
                    if id == 999 {
                        return Poll::Pending;
                    }
                    if !std::mem::replace(&mut suspended, true) {
                        cx.waker().wake_by_ref();
                        return Poll::Pending;
                    }
                    Poll::Ready(if id < 0 {
                        Err(ResolverError::new("private failure", "lookup_failed"))
                    } else {
                        Ok(id)
                    })
                })
            }
            fn resolve_optional_failure<'a>(
                &'a self,
                _: $schema::objects::query::context::OptionalFailure<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<Option<i32>>> + Send + 'a {
                std::future::ready(Err(ResolverError::new(
                    "private failure",
                    "optional_failure",
                )))
            }
        }
        impl $schema::objects::person::Resolvers for Api {
            fn resolve_name<'a>(
                &'a self,
                _: $schema::objects::person::context::Name<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<Cow<'a, str>>> + Send + 'a {
                std::future::ready(Ok(Cow::Borrowed("mapped name")))
            }
            fn resolve_value<'a>(
                &'a self,
                cx: $schema::objects::person::context::Value<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<i32>> + Send + 'a {
                std::future::ready(Ok(*cx.parent))
            }
            fn resolve_score<'a>(
                &'a self,
                cx: $schema::objects::person::context::Score<'a, Self>,
            ) -> impl Future<Output = gqlift::Result<i32>> + Send + 'a {
                std::future::ready(Ok(*cx.parent * cx.args.multiplier))
            }
        }
    };
}
implement!(schema);
implement!(baseline);

#[test]
fn telemetry_selection_preserves_registered_results() {
    let execution_context = gqlift::ResolverContext::empty();
    let variables = serde_json::json!({});
    let mut actual = Vec::new();
    let mut expected = Vec::new();
    block_on(schema::operations::observed::run_into(
        &Api,
        &execution_context,
        &variables,
        &mut actual,
    ))
    .unwrap();
    block_on(baseline::operations::observed::run_into(
        &Api,
        &execution_context,
        &variables,
        &mut expected,
    ))
    .unwrap();
    assert_eq!(actual, expected);
}

#[cfg(feature = "telemetry-operations")]
#[test]
fn operation_name_api_is_independent_of_tracing_backends() {
    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let named = interpreter
        .prepare("query Named { lookup(id: 7) }", None)
        .unwrap();
    assert_eq!(named.operation_name(), Some("Named"));

    let adapter = || {
        gqlift::dynamic::Plan::builder(named.schema(), named.kind())
            .selections(named.selections().to_vec())
            .roots(named.roots().to_vec())
            .introspection(named.uses_introspection())
    };
    let renamed = adapter().operation_name("AdapterName").build().unwrap();
    assert_eq!(renamed.operation_name(), Some("AdapterName"));
    let unnamed = adapter()
        .maybe_operation_name(None::<String>)
        .build()
        .unwrap();
    assert_eq!(unnamed.operation_name(), None);

    let anonymous = interpreter.prepare("{ lookup(id: 7) }", None).unwrap();
    assert_eq!(anonymous.operation_name(), None);
}

#[cfg(not(all(
    feature = "telemetry-resolvers",
    any(feature = "opentelemetry", feature = "fastrace")
)))]
#[test]
fn telemetry_compiled_out_preserves_future_layout() {
    let execution_context = gqlift::ResolverContext::empty();
    let variables = serde_json::json!({});
    let selected_inputs = schema::operations::observed::decode(&variables).unwrap();
    let plain_inputs = baseline::operations::observed::decode(&variables).unwrap();
    let mut selected = schema::operations::observed::Storage::default();
    let mut plain = baseline::operations::observed::Storage::default();
    let selected = schema::operations::observed::execute(
        &Api,
        &execution_context,
        &selected_inputs,
        &mut selected,
    );
    let plain = baseline::operations::observed::execute(
        &Api,
        &execution_context,
        &plain_inputs,
        &mut plain,
    );
    assert_eq!(
        std::mem::size_of_val(&selected),
        std::mem::size_of_val(&plain)
    );

    // Disabled macros must discard metadata expressions, not merely ignore values.
    let future = gqlift::__gqlift_resolver!(panic!(), panic!(), panic!(), std::future::ready(7));
    assert_eq!(
        std::mem::size_of_val(&future),
        std::mem::size_of_val(&std::future::ready(7))
    );
    assert_eq!(block_on(future), 7);
}

#[cfg(all(
    any(feature = "opentelemetry", feature = "fastrace"),
    any(
        feature = "telemetry-operations",
        feature = "telemetry-phases",
        feature = "telemetry-resolvers"
    )
))]
#[test]
fn telemetry_scope_stores_future_once() {
    let future = std::future::ready([0_u8; 16_384]);
    let original_size = std::mem::size_of_val(&future);
    let scoped = gqlift::telemetry::with_options(gqlift::telemetry::Options::default(), future);
    assert!(
        std::mem::size_of_val(&scoped) <= original_size + 128,
        "request scoping must add only context storage, not duplicate the inner future"
    );
}

#[cfg(feature = "telemetry-operations")]
#[test]
#[allow(
    clippy::large_futures,
    reason = "The regression requires a large inline operation future."
)]
fn operation_tracing_stores_large_future_once_across_backends() {
    async fn work() -> Result<gqlift::operation::ExecutionResult, gqlift::operation::Error> {
        let data = [0_u8; 16_384];
        std::future::ready(()).await;
        std::hint::black_box(data);
        Ok(gqlift::operation::ExecutionResult {
            status: gqlift::operation::ExecutionStatus::Success,
            cache_policy: gqlift::CachePolicy::Unspecified,
            vary: gqlift::Vary::new(),
        })
    }
    let plain = work();
    let traced = async {
        gqlift::__gqlift_operation!(gqlift::operation::Kind::Query, None, { work().await })
    };
    assert!(
        std::mem::size_of_val(&traced) <= std::mem::size_of_val(&plain) + 1_024,
        "nested tracing backends must add span state rather than copies of the operation: {} vs {} bytes",
        std::mem::size_of_val(&traced),
        std::mem::size_of_val(&plain),
    );
    assert_eq!(
        block_on(traced).unwrap().status,
        gqlift::operation::ExecutionStatus::Success
    );
}

#[cfg(all(
    feature = "opentelemetry",
    any(
        feature = "telemetry-operations",
        feature = "telemetry-phases",
        feature = "telemetry-resolvers"
    )
))]
mod enabled {
    use std::sync::{Arc, Mutex};

    use gqlift::{
        input::VariableValues,
        schema::Executable,
        telemetry::{Options, with_options},
    };
    use opentelemetry::{
        Context, KeyValue, global,
        trace::{SpanContext, SpanId, Status, TraceContextExt, TraceFlags, TraceId, TraceState},
    };
    use opentelemetry_sdk::{
        error::OTelSdkResult,
        trace::{SdkTracerProvider, Span, SpanData, SpanProcessor},
    };

    use super::*;

    #[derive(Debug, Clone, Default)]
    pub(super) struct Capture(Arc<Mutex<Vec<SpanData>>>);
    impl SpanProcessor for Capture {
        fn on_start(&self, _: &mut Span, _: &Context) {}
        fn on_end(&self, span: SpanData) {
            self.0.lock().unwrap().push(span);
        }
        fn force_flush(&self) -> OTelSdkResult {
            Ok(())
        }
        fn shutdown_with_timeout(&self, _: std::time::Duration) -> OTelSdkResult {
            Ok(())
        }
    }
    impl Capture {
        pub(super) fn take(&self) -> Vec<SpanData> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }
    fn has(span: &SpanData, key: &'static str, value: &'static str) -> bool {
        span.attributes.contains(&KeyValue::new(key, value))
    }
    fn count(spans: &[SpanData], processing: &'static str) -> usize {
        spans
            .iter()
            .filter(|span| has(span, "graphql.processing.type", processing))
            .count()
    }
    fn assert_execution_counts(spans: &[SpanData], resolvers: usize) {
        assert_eq!(
            count(spans, "execute"),
            usize::from(cfg!(feature = "telemetry-operations"))
        );
        assert_eq!(
            count(spans, "resolve"),
            if cfg!(feature = "telemetry-resolvers") {
                resolvers
            } else {
                0
            }
        );
    }
    #[cfg(feature = "telemetry-operations")]
    fn assert_parent_links(spans: &[SpanData], request_parent: SpanId) {
        let operation = spans
            .iter()
            .find(|span| has(span, "graphql.processing.type", "execute"))
            .expect("operation span");
        assert_eq!(operation.parent_span_id, request_parent);
        let operation_id = operation.span_context.span_id();
        assert!(
            spans
                .iter()
                .filter(|span| !has(span, "graphql.processing.type", "execute"))
                .all(|child| child.parent_span_id == operation_id),
            "resolver and phase spans must belong to the operation: {spans:?}"
        );
    }
    #[cfg(not(feature = "telemetry-operations"))]
    fn assert_parent_links(spans: &[SpanData], request_parent: SpanId) {
        assert!(
            spans
                .iter()
                .all(|span| span.parent_span_id == request_parent),
            "without an operation span, children must use the request parent: {spans:?}"
        );
    }
    fn options() -> Options {
        options_with_budget(100)
    }

    fn options_with_budget(max: usize) -> Options {
        Options::builder()
            .phases(true)
            .resolvers(true)
            .max_resolver_spans(max)
            .build()
    }
    async fn run(output: &mut Vec<u8>, variables: &(impl VariableValues + ?Sized)) {
        let execution_context = gqlift::ResolverContext::empty();
        schema::operations::observed::run_into(&Api, &execution_context, variables, output)
            .await
            .unwrap();
    }

    #[test]
    #[cfg(feature = "telemetry-operations")]
    fn completed_operation_span_ends_before_the_future_is_dropped() {
        let _lock = super::OTEL_LOCK.lock().unwrap();
        let capture = Capture::default();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(capture.clone())
            .build();
        global::set_tracer_provider(provider.clone());
        let mut future = std::pin::pin!(with_options(options(), async {
            gqlift::__gqlift_operation!(gqlift::operation::Kind::Query, None, {
                Ok::<_, gqlift::operation::Error>(gqlift::operation::ExecutionResult {
                    status: gqlift::operation::ExecutionStatus::Success,
                    cache_policy: gqlift::CachePolicy::Unspecified,
                    vary: gqlift::Vary::new(),
                })
            })
        }));
        let mut cx = std::task::Context::from_waker(futures::task::noop_waker_ref());
        assert!(future.as_mut().poll(&mut cx).is_ready());
        assert_eq!(count(&capture.take(), "execute"), 1);
        provider.shutdown().unwrap();
    }

    #[test]
    fn shared_flat_tasks_preserve_selected_resolver_spans() {
        let _lock = super::OTEL_LOCK.lock().unwrap();
        let capture = Capture::default();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(capture.clone())
            .build();
        global::set_tracer_provider(provider.clone());
        let context = gqlift::ResolverContext::empty();
        for active in [false, true] {
            let variables = serde_json::json!({"active": active});
            let mut actual = Vec::new();
            let mut expected = Vec::new();
            let parent = SpanContext::new(
                TraceId::from(43),
                SpanId::from(8),
                TraceFlags::SAMPLED,
                true,
                TraceState::default(),
            );
            let guard = Context::new()
                .with_remote_span_context(parent.clone())
                .attach();
            let future = with_options(
                options(),
                schema::operations::wide_observed::run_into(
                    &Api,
                    &context,
                    &variables,
                    &mut actual,
                ),
            );
            drop(guard);
            block_on(future).unwrap();
            let spans = capture.take();
            assert_execution_counts(&spans, if active { 40 } else { 0 });
            if cfg!(feature = "telemetry-resolvers") {
                for field in ["value", "score"] {
                    assert_eq!(
                        spans
                            .iter()
                            .filter(|span| has(span, "graphql.field.name", field))
                            .count(),
                        if active { 20 } else { 0 }
                    );
                }
            }
            assert_parent_links(&spans, parent.span_id());
            assert!(
                spans
                    .iter()
                    .all(|span| span.span_context.trace_id() == parent.trace_id())
            );
            block_on(baseline::operations::wide_observed::run_into(
                &Api,
                &context,
                &variables,
                &mut expected,
            ))
            .unwrap();
            assert_eq!(actual, expected);
            let body: serde_json::Value = serde_json::from_slice(&actual).unwrap();
            assert_eq!(
                body["data"]["person"].as_object().unwrap().len(),
                if active { 40 } else { 0 }
            );
        }
        provider.shutdown().unwrap();
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "One process-wide provider keeps the telemetry scenarios isolated from parallel tests."
    )]
    fn telemetry_scopes_select_spans_preserve_context_and_bound_volume() {
        let execution_context = gqlift::ResolverContext::empty();
        let _lock = super::OTEL_LOCK.lock().unwrap();
        let capture = Capture::default();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(capture.clone())
            .build();
        global::set_tracer_provider(provider.clone());
        let variables = serde_json::json!({});
        let mut output = Vec::new();

        block_on(run(&mut output, &variables));
        assert!(
            capture.take().is_empty(),
            "unconfigured execution must not emit spans"
        );

        let parent = SpanContext::new(
            TraceId::from(42),
            SpanId::from(7),
            TraceFlags::SAMPLED,
            true,
            TraceState::default(),
        );
        let guard = Context::new()
            .with_remote_span_context(parent.clone())
            .attach();
        let future = with_options(options(), run(&mut output, &variables));
        drop(guard);
        block_on(future);
        assert!(!Context::current().span().span_context().is_valid());
        let spans = capture.take();
        assert_execution_counts(&spans, 6);
        assert_eq!(
            count(&spans, "variable_coercion"),
            usize::from(cfg!(feature = "telemetry-phases"))
        );
        assert!(
            spans
                .iter()
                .all(|span| span.span_context.trace_id() == parent.trace_id())
        );
        assert!(
            !spans
                .iter()
                .any(|span| has(span, "graphql.field.name", "name")),
            "mapping resolver was not selected"
        );
        assert!(spans.iter().all(|span| span.status == Status::Unset));
        assert_parent_links(&spans, parent.span_id());

        #[cfg(feature = "telemetry-resolvers")]
        {
            let constructed = std::cell::Cell::new(false);
            let flag = &constructed;
            let future = gqlift::__gqlift_resolver!("Query", "lookup", "Query.lookup", {
                flag.set(true);
                assert!(
                    Context::current().span().span_context().is_valid(),
                    "synchronous resolver construction must run under its span"
                );
                std::future::ready(Ok::<_, ResolverError>(()))
            });
            assert!(!constructed.get(), "an unpolled resolver must stay lazy");
            block_on(with_options(options(), future)).unwrap();
            assert!(constructed.get());
            assert_eq!(count(&capture.take(), "resolve"), 1);
        }

        let unsampled = SpanContext::new(
            TraceId::from(43),
            SpanId::from(8),
            TraceFlags::default(),
            true,
            TraceState::default(),
        );
        let guard = Context::new().with_remote_span_context(unsampled).attach();
        let future = with_options(options(), run(&mut output, &variables));
        drop(guard);
        block_on(future);
        assert!(
            capture.take().is_empty(),
            "the provider's parent sampling decision must be respected"
        );

        block_on(with_options(
            options_with_budget(2),
            run(&mut output, &variables),
        ));
        assert_eq!(
            count(&capture.take(), "resolve"),
            if cfg!(feature = "telemetry-resolvers") {
                2
            } else {
                0
            }
        );
        block_on(with_options(
            Options::builder()
                .operations(false)
                .resolvers(true)
                .max_resolver_spans(0)
                .build(),
            run(&mut output, &variables),
        ));
        assert_eq!(capture.take(), []);

        // A validated dynamic plan exercises schema dispatch rather than registered helpers.
        let interpreter =
            gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
        block_on(with_options(options(), async {
            let plan = interpreter.prepare("query AdHoc { alias: people { name value score(multiplier: 4) } lookup(id: 8) }", None).unwrap();
            <schema::Definition as Executable<Api>>::run_dynamic_into(
                &Api,
                gqlift::BorrowedResolverContext {
                    options: gqlift::execution::ExecutionOptions::default(),
                    request: &(),
                    loaders: &(),
                },
                &plan,
                &variables,
                &mut output,
            )
            .await
            .unwrap();
        }));
        let spans = capture.take();
        for phase in ["parse", "validate", "plan", "variable_coercion"] {
            assert_eq!(
                count(&spans, phase),
                usize::from(cfg!(feature = "telemetry-phases")),
                "{phase}"
            );
        }
        assert_execution_counts(&spans, 6);
        if cfg!(feature = "telemetry-operations") {
            assert!(
                spans
                    .iter()
                    .any(|span| has(span, "graphql.operation.name", "AdHoc"))
            );
        }
        assert!(!spans.iter().any(|span| {
            span.attributes
                .iter()
                .any(|attribute| attribute.key.as_str() == "graphql.document")
        }));

        let cached = interpreter
            .prepare("query Cached { lookup(id: 8) }", None)
            .unwrap();
        block_on(with_options(
            options(),
            <schema::Definition as Executable<Api>>::run_dynamic_into(
                &Api,
                gqlift::BorrowedResolverContext {
                    options: gqlift::execution::ExecutionOptions::default(),
                    request: &(),
                    loaders: &(),
                },
                &cached,
                &variables,
                &mut output,
            ),
        ))
        .unwrap();
        let spans = capture.take();
        for phase in ["parse", "validate", "plan"] {
            assert_eq!(count(&spans, phase), 0, "cached plan must skip {phase}");
        }
        if cfg!(feature = "telemetry-operations") {
            assert!(
                spans
                    .iter()
                    .any(|span| has(span, "graphql.operation.name", "Cached"))
            );
        }

        let anonymous = interpreter.prepare("{ lookup(id: 8) }", None).unwrap();
        block_on(with_options(
            options(),
            <schema::Definition as Executable<Api>>::run_dynamic_into(
                &Api,
                gqlift::BorrowedResolverContext {
                    options: gqlift::execution::ExecutionOptions::default(),
                    request: &(),
                    loaders: &(),
                },
                &anonymous,
                &variables,
                &mut output,
            ),
        ))
        .unwrap();
        let spans = capture.take();
        assert_execution_counts(&spans, 1);
        assert!(!spans.iter().any(|span| {
            span.attributes
                .iter()
                .any(|attribute| attribute.key.as_str() == "graphql.operation.name")
        }));

        block_on(with_options(options(), async {
            assert!(interpreter.prepare("query {", None).is_err());
        }));
        let spans = capture.take();
        assert_eq!(
            count(&spans, "parse"),
            usize::from(cfg!(feature = "telemetry-phases"))
        );
        assert_eq!(count(&spans, "validate"), 0);
        assert!(
            spans
                .iter()
                .all(|span| matches!(span.status, Status::Error { .. }))
        );

        block_on(with_options(
            options(),
            schema::operations::failure::run_into(
                &Api,
                &execution_context,
                &variables,
                &mut output,
            ),
        ))
        .unwrap();
        let spans = capture.take();
        assert_execution_counts(&spans, 1);
        for span in spans.iter().filter(|span| {
            has(span, "graphql.processing.type", "execute")
                || has(span, "graphql.processing.type", "resolve")
        }) {
            std::assert_matches!(span.status, Status::Error { .. });
            assert!(!format!("{span:?}").contains("private failure"));
        }

        let mut partial = Vec::new();
        let status = block_on(with_options(
            options(),
            schema::operations::partial::run_into(
                &Api,
                &execution_context,
                &variables,
                &mut partial,
            ),
        ))
        .unwrap();
        assert_eq!(
            status.status,
            gqlift::operation::ExecutionStatus::FieldErrors
        );
        let response: serde_json::Value = serde_json::from_slice(&partial).unwrap();
        assert!(
            response["data"]["people"].is_array(),
            "partial data must be retained"
        );
        assert_eq!(response["data"]["optionalFailure"], serde_json::Value::Null);
        let spans = capture.take();
        assert_execution_counts(&spans, 2);
        if cfg!(feature = "telemetry-operations") {
            let operation = spans
                .iter()
                .find(|span| has(span, "graphql.processing.type", "execute"))
                .unwrap();
            std::assert_matches!(operation.status, Status::Error { .. });
            assert!(has(operation, "error.type", "field_errors"));
        }

        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            block_on(with_options(
                options(),
                schema::operations::panicking::run_into(
                    &Api,
                    &execution_context,
                    &variables,
                    &mut output,
                ),
            ))
        }));
        assert!(panic.is_err());
        assert!(!Context::current().span().span_context().is_valid());
        let spans = capture.take();
        assert_execution_counts(&spans, 1);
        for span in spans.iter().filter(|span| {
            has(span, "graphql.processing.type", "execute")
                || has(span, "graphql.processing.type", "resolve")
        }) {
            assert!(has(span, "error.type", "panic"));
        }

        // Pending work must restore the caller's context on each poll and end on drop.
        let mut pending = Box::pin(with_options(
            options(),
            schema::operations::pending::run_into(
                &Api,
                &execution_context,
                &variables,
                &mut output,
            ),
        ));
        let waker = futures::task::noop_waker();
        assert!(
            pending
                .as_mut()
                .poll(&mut std::task::Context::from_waker(&waker))
                .is_pending()
        );
        assert!(!Context::current().span().span_context().is_valid());
        drop(pending);
        let spans = capture.take();
        assert_execution_counts(&spans, 1);
        for span in spans.iter().filter(|span| {
            has(span, "graphql.processing.type", "execute")
                || has(span, "graphql.processing.type", "resolve")
        }) {
            assert!(has(span, "error.type", "cancelled"));
        }
        provider.shutdown().unwrap();
    }
}

#[cfg(all(
    feature = "fastrace",
    any(
        feature = "telemetry-operations",
        feature = "telemetry-phases",
        feature = "telemetry-resolvers"
    )
))]
#[path = "telemetry/fastrace.rs"]
mod fastrace_tests;
