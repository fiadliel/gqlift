//! Fastrace parity for generated operations, dynamic plans, and request lifetimes.

use std::sync::{Arc, Mutex};

use fastrace::{
    Span,
    collector::{Config, Reporter, SpanContext, SpanRecord},
    future::FutureExt,
};
use gqlift::{
    input::VariableValues,
    schema::Executable,
    telemetry::{Options, with_options},
};

use super::*;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<SpanRecord>>>);

impl Reporter for Capture {
    fn report(&mut self, spans: Vec<SpanRecord>) {
        self.0.lock().unwrap().extend(spans);
    }
}

impl Capture {
    fn take(&self) -> Vec<SpanRecord> {
        fastrace::flush();
        std::mem::take(&mut *self.0.lock().unwrap())
    }

    fn collect<F: Future>(&self, future: F) -> (F::Output, SpanRecord, Vec<SpanRecord>) {
        let result = block_on(future.in_span(Span::root("request", SpanContext::random())));
        assert!(SpanContext::current_local_parent().is_none());
        let mut spans = self.take();
        let root = spans.remove(
            spans
                .iter()
                .position(|span| span.name == "request")
                .unwrap(),
        );
        (result, root, spans)
    }
}

fn has(span: &SpanRecord, key: &str, value: &str) -> bool {
    span.properties.iter().any(|(k, v)| k == key && v == value)
}

fn count(spans: &[SpanRecord], processing: &str) -> usize {
    spans
        .iter()
        .filter(|span| has(span, "graphql.processing.type", processing))
        .count()
}

fn assert_counts(spans: &[SpanRecord], resolvers: usize) {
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

fn options() -> Options {
    Options {
        operations: true,
        phases: true,
        resolvers: true,
        max_resolver_spans: 100,
    }
}

async fn run(output: &mut Vec<u8>, variables: &(impl VariableValues + ?Sized)) {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    schema::operations::observed::run_into(&Api, &execution_context, variables, output)
        .await
        .unwrap();
}

fn endpoint_execution_traces_binding_through_encoding(capture: &Capture) {
    let endpoint =
        gqlift_openapi::Endpoint::<schema::operations::observed::Op>::new("/observed", &[])
            .unwrap()
            .project("lookup")
            .unwrap();
    let context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    let mut output = Vec::new();
    let (result, root, spans) = capture.collect(with_options(
        options(),
        endpoint.run_into(&Api, &context, &mut output).call(),
    ));
    result.unwrap();
    assert_eq!(output, b"7");
    assert_counts(&spans, 6);
    assert_eq!(
        count(&spans, "variable_coercion"),
        usize::from(cfg!(feature = "telemetry-phases"))
    );
    let parent = spans
        .iter()
        .find(|span| has(span, "graphql.processing.type", "execute"))
        .map_or(root.span_id, |span| {
            assert_eq!(span.parent_id, root.span_id);
            assert!(has(span, "graphql.operation.name", "Observed"));
            assert!(has(span, "graphql.operation.type", "query"));
            span.span_id
        });
    for span in &spans {
        assert_eq!(span.trace_id, root.trace_id);
        if !has(span, "graphql.processing.type", "execute") {
            assert_eq!(span.parent_id, parent);
        }
        assert!(!span.properties.iter().any(|(key, _)| key == "error.type"));
    }

    let before = output.clone();
    let query = [("unexpected", "private value")];
    let (result, root, spans) = capture.collect(with_options(
        options(),
        endpoint
            .run_into(&Api, &context, &mut output)
            .query(&query)
            .call(),
    ));
    std::assert_matches!(result, Err(gqlift_openapi::ExecutionError::Input { .. }));
    assert_eq!(output, before);
    assert_counts(&spans, 0);
    // Binding rejects the name before the generated coercion phase or any resolver.
    assert_eq!(count(&spans, "variable_coercion"), 0);
    if cfg!(feature = "telemetry-operations") {
        let span = spans
            .iter()
            .find(|span| has(span, "graphql.processing.type", "execute"))
            .unwrap();
        assert_eq!(span.parent_id, root.span_id);
        assert!(has(span, "error.type", "variable_coercion"));
        assert!(has(span, "span.status_code", "error"));
        assert!(has(span, "graphql.operation.name", "Observed"));
    }
    assert!(!spans.iter().any(|span| {
        span.properties
            .iter()
            .any(|(_, value)| value.contains("private value"))
    }));
}

fn poll_pending<F: Future>(future: std::pin::Pin<&mut F>) {
    assert!(
        future
            .poll(&mut std::task::Context::from_waker(
                &futures::task::noop_waker()
            ))
            .is_pending()
    );
    assert!(SpanContext::current_local_parent().is_none());
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "One process-wide reporter isolates all fastrace scenarios."
)]
fn fastrace_scopes_preserve_conventions_context_and_budgets() {
    let execution_context: gqlift::ResolverContext = gqlift::ResolverContext::default();
    #[cfg(feature = "opentelemetry")]
    let _lock = super::OTEL_LOCK.lock().unwrap();
    let capture = Capture::default();
    fastrace::set_reporter(capture.clone(), Config::default());
    let variables = serde_json::json!({});
    let mut output = Vec::new();

    let ((), _, spans) = capture.collect(run(&mut output, &variables));
    assert!(
        spans.is_empty(),
        "a parent alone must not enable instrumentation"
    );
    block_on(with_options(
        Options {
            max_resolver_spans: 1,
            ..options()
        },
        async {
            run(&mut output, &variables).await;
            assert!(
                capture.take().is_empty(),
                "fastrace needs an application parent span"
            );
            // Work without a parent must leave the budget available for later
            // work with a parent inside this same request scope.
            run(&mut output, &variables)
                .in_span(Span::root("request", SpanContext::random()))
                .await;
        },
    ));
    assert_counts(&capture.take(), 1);

    let ((), root, spans) = capture.collect(with_options(options(), run(&mut output, &variables)));
    assert_counts(&spans, 6);
    assert_eq!(
        count(&spans, "variable_coercion"),
        usize::from(cfg!(feature = "telemetry-phases"))
    );
    assert!(spans.iter().all(|span| span.trace_id == root.trace_id));
    let parent_id = spans
        .iter()
        .find(|span| has(span, "graphql.processing.type", "execute"))
        .map_or(root.span_id, |span| {
            assert_eq!(span.name, "GraphQL Operation Execution");
            assert!(has(span, "graphql.operation.type", "query"));
            assert!(has(span, "graphql.operation.name", "Observed"));
            assert_eq!(span.parent_id, root.span_id);
            span.span_id
        });
    for span in &spans {
        if !has(span, "graphql.processing.type", "execute") {
            assert_eq!(span.parent_id, parent_id);
        }
        if has(span, "graphql.processing.type", "resolve") {
            assert_eq!(span.name, "GraphQL Field Execution");
            let property = |key| {
                span.properties
                    .iter()
                    .find(|(k, _)| k == key)
                    .unwrap()
                    .1
                    .as_ref()
            };
            assert_eq!(
                property("graphql.field.schema_coordinate"),
                format!(
                    "{}.{}",
                    property("graphql.field.parent_type"),
                    property("graphql.field.name")
                )
            );
            assert_ne!(
                property("graphql.field.name"),
                "name",
                "unselected mappings have no spans"
            );
        }
        assert!(
            !span
                .properties
                .iter()
                .any(|(key, _)| key == "span.status_code" || key == "error.type")
        );
    }

    endpoint_execution_traces_binding_through_encoding(&capture);

    for budget in [0, 2] {
        let ((), _, spans) = capture.collect(with_options(
            Options {
                max_resolver_spans: budget,
                ..options()
            },
            run(&mut output, &variables),
        ));
        assert_eq!(
            count(&spans, "resolve"),
            if cfg!(feature = "telemetry-resolvers") {
                budget
            } else {
                0
            }
        );
    }
    let ((), _, spans) = capture.collect(with_options(
        Options {
            operations: false,
            phases: false,
            resolvers: false,
            ..options()
        },
        run(&mut output, &variables),
    ));
    assert_eq!(spans, []);

    #[cfg(feature = "telemetry-resolvers")]
    {
        let constructed = std::cell::Cell::new(false);
        let flag = &constructed;
        let future = gqlift::__gqlift_resolver!("Query", "lookup", "Query.lookup", {
            flag.set(true);
            assert!(SpanContext::current_local_parent().is_some());
            std::future::ready(Ok::<_, ResolverError>(()))
        });
        assert!(!constructed.get());
        let (_, _, spans) = capture.collect(with_options(options(), future));
        assert!(constructed.get());
        assert_eq!(count(&spans, "resolve"), 1);

        // The outer request's exhausted budget survives an independent nested scope.
        let ((), _, spans) = capture.collect(with_options(
            Options {
                max_resolver_spans: 1,
                ..options()
            },
            async {
                run(&mut output, &variables).await;
                with_options(
                    Options {
                        max_resolver_spans: 2,
                        ..options()
                    },
                    run(&mut output, &variables),
                )
                .await;
                run(&mut output, &variables).await;
            },
        ));
        assert_eq!(count(&spans, "resolve"), 3);
    }

    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let ((), _, spans) = capture.collect(with_options(options(), async {
        let plan = interpreter
            .prepare(
                "query AdHoc { alias: people { name value score(multiplier: 4) } lookup(id: 8) }",
                None,
            )
            .unwrap();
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
    assert_counts(&spans, 6);
    for phase in ["parse", "validate", "plan", "variable_coercion"] {
        assert_eq!(
            count(&spans, phase),
            usize::from(cfg!(feature = "telemetry-phases"))
        );
    }
    if cfg!(feature = "telemetry-operations") {
        assert!(
            spans
                .iter()
                .any(|span| has(span, "graphql.operation.name", "AdHoc"))
        );
    }
    assert!(!spans.iter().any(|span| {
        span.properties
            .iter()
            .any(|(key, _)| key == "graphql.document")
    }));
    for (document, name) in [
        ("query Cached { lookup(id: 8) }", Some("Cached")),
        ("{ lookup(id: 8) }", None),
    ] {
        let plan = interpreter.prepare(document, None).unwrap();
        let (_, _, spans) = capture.collect(with_options(
            options(),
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
            ),
        ));
        assert_counts(&spans, 1);
        for phase in ["parse", "validate", "plan"] {
            assert_eq!(count(&spans, phase), 0);
        }
        if cfg!(feature = "telemetry-operations") {
            assert_eq!(
                spans
                    .iter()
                    .find(|span| has(span, "graphql.processing.type", "execute"))
                    .unwrap()
                    .properties
                    .iter()
                    .find(|(key, _)| key == "graphql.operation.name")
                    .map(|(_, value)| value.as_ref()),
                name
            );
        }
    }
    let ((), _, spans) = capture.collect(with_options(options(), async {
        assert!(interpreter.prepare("query {", None).is_err());
    }));
    assert_eq!(
        count(&spans, "parse"),
        usize::from(cfg!(feature = "telemetry-phases"))
    );
    assert_eq!(count(&spans, "validate"), 0);
    assert!(
        spans
            .iter()
            .all(|span| has(span, "span.status_code", "error") && has(span, "error.type", "parse"))
    );

    for partial in [false, true] {
        let (status, _, spans) = capture.collect(with_options(options(), async {
            if partial {
                schema::operations::partial::run_into(
                    &Api,
                    &execution_context,
                    &variables,
                    &mut output,
                )
                .await
            } else {
                schema::operations::failure::run_into(
                    &Api,
                    &execution_context,
                    &variables,
                    &mut output,
                )
                .await
            }
        }));
        assert_eq!(
            status.unwrap().status,
            gqlift::operation::ExecutionStatus::FieldErrors
        );
        assert_counts(&spans, if partial { 2 } else { 1 });
        for span in spans.iter().filter(|span| {
            has(span, "graphql.processing.type", "execute")
                || has(span, "error.type", "resolver_error")
        }) {
            assert!(has(span, "span.status_code", "error"));
            assert!(has(
                span,
                "error.type",
                if has(span, "graphql.processing.type", "execute") {
                    "field_errors"
                } else {
                    "resolver_error"
                }
            ));
        }
        assert!(!format!("{spans:?}").contains("private failure"));
    }

    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        capture.collect(with_options(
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
    assert!(SpanContext::current_local_parent().is_none());
    let spans = capture.take();
    assert_counts(&spans, 1);
    for span in spans.iter().filter(|span| {
        has(span, "graphql.processing.type", "execute")
            || has(span, "graphql.processing.type", "resolve")
    }) {
        assert!(has(span, "error.type", "panic") && has(span, "span.status_code", "error"));
    }

    // Move a suspended request to another thread, then cancel it. Poll-local
    // scope and parent guards must restore both threads' ambient state.
    let mut pending_output = Vec::new();
    let mut pending = Box::pin(
        with_options(
            options(),
            schema::operations::pending::run_into(
                &Api,
                &execution_context,
                &variables,
                &mut pending_output,
            ),
        )
        .in_span(Span::root("request", SpanContext::random())),
    );
    poll_pending(pending.as_mut());
    pending = std::thread::scope(|scope| {
        scope
            .spawn(move || {
                poll_pending(pending.as_mut());
                pending
            })
            .join()
            .unwrap()
    });
    // An unrelated sibling under its own parent must inherit neither scope nor budget.
    let ((), _, sibling) = capture.collect(run(&mut output, &variables));
    assert_eq!(sibling, []);
    drop(pending);
    let spans = capture.take();
    assert_counts(&spans, 1);
    for span in spans.iter().filter(|span| {
        has(span, "graphql.processing.type", "execute")
            || has(span, "graphql.processing.type", "resolve")
    }) {
        assert!(has(span, "error.type", "cancelled") && has(span, "span.status_code", "error"));
    }

    let ((), _, spans) = capture.collect(run(&mut output, &variables));
    assert!(
        spans.is_empty(),
        "scope must also restore after panic and cancellation"
    );

    #[cfg(feature = "opentelemetry")]
    both_backends(&capture, &variables, &mut output);
}

#[cfg(feature = "opentelemetry")]
fn both_backends(capture: &Capture, variables: &impl VariableValues, output: &mut Vec<u8>) {
    let otel = super::enabled::Capture::default();
    let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder()
        .with_span_processor(otel.clone())
        .build();
    opentelemetry::global::set_tracer_provider(provider.clone());
    let ((), _, spans) = capture.collect(with_options(options(), run(output, variables)));
    let otel_spans = otel.take();
    assert_eq!(spans.len(), otel_spans.len());
    for span in spans {
        let matches: Vec<_> = otel_spans
            .iter()
            .filter(|other| {
                other.name == span.name
                    && other
                        .attributes
                        .iter()
                        .all(|attr| has(&span, attr.key.as_str(), &attr.value.to_string()))
            })
            .collect();
        assert!(
            !matches.is_empty(),
            "both backends must emit the same names and attributes: {span:?}"
        );
    }
    provider.shutdown().unwrap();
}
