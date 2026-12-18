//! Setup, timeouts and per-event budgets across subscription transports.

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Request as HttpRequest, StatusCode},
    routing::post,
};
use gqlift_axum::{GraphqlSseRequest, RouteOptions};
use gqlift_server::Resolver;
use tower::ServiceExt;

use super::*;

fn graphql_router<F, Fut>(runtime_subscriptions: bool, resources: F) -> Router
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = gqlift::Result<(Request, Loader<Records>)>> + Send + 'static,
{
    let resolver = Arc::new(
        Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .runtime_subscriptions(runtime_subscriptions)
            .build()
            .unwrap(),
    );
    graphql_router_with_resolver(resolver, resources)
}

fn graphql_router_with_resolver<F, Fut>(
    resolver: Arc<Resolver<schema::Definition>>,
    resources: F,
) -> Router
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = gqlift::Result<(Request, Loader<Records>)>> + Send + 'static,
{
    let api = Arc::new(Api::default());
    Router::new().route(
        "/graphql/stream",
        post(move |request: GraphqlSseRequest| {
            let resolver = Arc::clone(&resolver);
            let api = Arc::clone(&api);
            let resources = resources.clone();
            async move { request.execute(resolver, api, resources) }
        }),
    )
}

async fn graphql_body(app: Router, envelope: serde_json::Value) -> String {
    let response = app
        .oneshot(
            HttpRequest::post("/graphql/stream")
                .header("accept", "text/event-stream")
                .header("content-type", "application/json")
                .body(Body::from(envelope.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn operation_selection_restricts_sse_ids_and_normalized_documents() {
    use schema::operations::{events, ticks};
    let resolver = Resolver::<schema::Definition>::builder()
        .registered_operations([ticks::OPERATION])
        .runtime_documents(true)
        .build()
        .unwrap();
    let app = graphql_router_with_resolver(Arc::new(resolver), || async {
        Ok((Request::default(), Loader::new(Records)))
    });
    for (envelope, code) in [
        (
            serde_json::json!({"documentId":events::OPERATION.document_id()}),
            "unknown_document",
        ),
        (
            serde_json::json!({"query":events::OPERATION.document()}),
            "runtime_subscriptions_disabled",
        ),
        (
            serde_json::json!({"query":format!("# comment\n{}", events::OPERATION.document())}),
            "runtime_subscriptions_disabled",
        ),
    ] {
        let body = graphql_body(app.clone(), envelope).await;
        assert!(body.contains(code), "{body}");
    }
    let app = app.layer(Extension(
        RouteOptions::builder()
            .document_policy(gqlift_axum::DocumentPolicy::TrustedOnly)
            .build(),
    ));
    let rejected = graphql_body(
        app.clone(),
        serde_json::json!({"query":ticks::OPERATION.document()}),
    )
    .await;
    assert!(rejected.contains("invalid_request"), "{rejected}");
    let body = graphql_body(
        app,
        serde_json::json!({"documentId":ticks::OPERATION.document_id()}),
    )
    .await;
    assert!(body.contains(r#""ticks":"#), "{body}");
}

#[rstest::rstest]
#[case::registered(serde_json::json!({"documentId":gqlift::operation::Registered::document_id(schema::operations::optional_labels::OPERATION)}))]
#[case::dynamic(serde_json::json!({"query":"subscription { optional { label } }"}))]
#[tokio::test]
async fn graphql_sse_recovers_after_an_oversized_event(#[case] envelope: serde_json::Value) {
    // The first event has a label. The next one fits exactly before SSE framing.
    let small = r#"{"data":{"optional":null}}"#;
    let limits = gqlift::execution::ExecutionLimits::builder()
        .max_response_bytes(small.len())
        .build();
    let app = graphql_router(true, || async {
        Ok((Request::default(), Loader::new(Records)))
    })
    .layer(Extension(RouteOptions::builder().limits(limits).build()));
    let body = graphql_body(app, envelope).await;
    let mut frames = body.split_terminator("\n\n");
    let first = frames
        .next()
        .unwrap()
        .strip_prefix("event: next\ndata: ")
        .unwrap();
    let error: serde_json::Value = serde_json::from_str(first).unwrap();
    assert_eq!(error["data"], serde_json::Value::Null);
    assert_eq!(
        error["errors"][0]["extensions"]["resource"],
        "response_bytes"
    );
    assert_eq!(
        frames.next().unwrap(),
        format!("event: next\ndata: {small}")
    );
    assert_eq!(frames.next(), Some("event: complete\ndata: null"));
    assert_eq!(frames.next(), None);
}

#[rstest::rstest]
#[case::query(false, "{ ping }")]
#[case::registered_subscription(true, "subscription Ticks { ticks }")]
#[case::dynamic_subscription(true, "subscription { alias: ticks }")]
#[tokio::test(start_paused = true)]
async fn graphql_sse_setup_timeout_emits_execution_timeout_and_completes(
    #[case] runtime_subscriptions: bool,
    #[case] query: &str,
) {
    let app = graphql_router(runtime_subscriptions, || {
        std::future::pending::<gqlift::Result<(Request, Loader<Records>)>>()
    })
    .layer(Extension(
        RouteOptions::builder()
            .timeout(std::time::Duration::from_secs(1))
            .build(),
    ));
    let body = graphql_body(app, serde_json::json!({"query":query})).await;
    let payload: serde_json::Value = serde_json::from_str(
        body.strip_prefix("event: next\ndata: ")
            .unwrap()
            .strip_suffix("\n\nevent: complete\ndata: null\n\n")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        payload["errors"][0]["extensions"]["code"],
        "execution_timeout"
    );
}

#[rstest::rstest]
#[case::default(None, true)]
#[case::disabled(Some(RouteOptions::without_limits_and_timeout()), false)]
#[tokio::test(start_paused = true)]
async fn graphql_sse_default_route_options_enforce_timeout_unless_disabled(
    #[case] options: Option<RouteOptions>,
    #[case] times_out: bool,
) {
    let mut app = graphql_router(false, || async {
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        Ok((Request::default(), Loader::new(Records)))
    });
    if let Some(options) = options {
        app = app.layer(Extension(options));
    }
    let body = graphql_body(app, serde_json::json!({"query":"{ ping }"})).await;
    // Keep-alive comments may precede the result during the 30/60-second wait.
    let (_, after_event) = body
        .split_once("event: next\ndata: ")
        .unwrap_or_else(|| panic!("expected next event in SSE body: {body:?}"));
    let (data, _) = after_event
        .split_once("\n\nevent: complete\ndata: null\n\n")
        .unwrap_or_else(|| panic!("expected complete event in SSE body: {body:?}"));
    let payload: serde_json::Value = serde_json::from_str(data).unwrap();
    if times_out {
        assert_eq!(
            payload["errors"][0]["extensions"]["code"],
            "execution_timeout"
        );
    } else {
        assert!(payload.get("errors").is_none());
        assert!(payload["data"]["ping"].is_string());
    }
}

#[tokio::test(start_paused = true)]
async fn subscription_per_event_timeout_ignores_idle_wait_and_cancels_slow_event() {
    use gqlift::{
        subscription::{SourceEvent, Timeout},
        wiring::subscription::{Executor, Runner},
    };

    struct SlowOnSecond {
        calls: Arc<AtomicUsize>,
        resets: Arc<AtomicUsize>,
    }
    impl Executor<u32> for SlowOnSecond {
        type Request = ();
        type Loaders = ();
        type Event = u32;
        fn prepare(event: u32) -> u32 {
            event
        }
        async fn execute(
            &mut self,
            _: gqlift::BorrowedResolverContext<'_, (), ()>,
            event: &gqlift::Result<u32>,
            _: Option<&gqlift::execution::ExecutionBudget>,
        ) -> Result<gqlift::subscription::EncodedResponse, gqlift::subscription::Error> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                std::future::pending::<()>().await;
            }
            let value = *event.as_ref().unwrap();
            Ok(gqlift::subscription::EncodedResponse {
                body: format!(r#"{{"data":{{"tick":{value}}}}}"#).into_bytes(),
                status: gqlift::operation::ExecutionStatus::Success,
            })
        }
        fn reset(&mut self) {
            self.resets.fetch_add(1, Ordering::SeqCst);
        }
    }

    let source_drops = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let resets = Arc::new(AtomicUsize::new(0));
    let cleanup = cleanup(Arc::clone(&source_drops));
    let source = stream::unfold((0_u32, cleanup), |(step, cleanup)| async move {
        // Sleep longer than the 1s per-event timeout between events to verify
        // idle waits are never timed out.
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        match step {
            0 | 1 => Some((SourceEvent::Event(Ok(step + 1)), (step + 1, cleanup))),
            _ => None,
        }
    });
    let mut runner = Runner::new(
        Box::pin(source),
        SlowOnSecond {
            calls: Arc::clone(&calls),
            resets: Arc::clone(&resets),
        },
        || std::future::ready(Ok(((), ()))),
    )
    .with_options(
        gqlift::subscription::Options::builder()
            .timeout(Timeout::new(|| {
                tokio::time::sleep(std::time::Duration::from_secs(1))
            }))
            .build(),
    );

    // First event succeeds despite 5s idle wait before it.
    let first = runner.next().await.unwrap().unwrap();
    assert_eq!(first.body, br#"{"data":{"tick":1}}"#);
    assert_eq!(resets.load(Ordering::SeqCst), 1);

    // Second event stalls during execution and times out after 1s, dropping the source.
    std::assert_matches!(
        runner.next().await,
        Err(gqlift::subscription::Error::Timeout)
    );
    assert_eq!(resets.load(Ordering::SeqCst), 2);
    assert_eq!(source_drops.load(Ordering::SeqCst), 1);
    assert!(runner.next().await.unwrap().is_none());
}

#[tokio::test(start_paused = true)]
async fn fixed_sse_per_event_timeout_emits_problem_event_and_terminates() {
    use axum::response::IntoResponse;
    use gqlift_axum::{EndpointRequest, EndpointRouter};
    use gqlift_openapi::{Document, Endpoint};

    async fn stalled_event(
        Extension(api): Extension<Arc<Api>>,
        Extension(endpoint): Extension<Arc<Endpoint<schema::operations::events::Op>>>,
        request: EndpointRequest,
    ) -> impl IntoResponse {
        let count = Arc::new(AtomicUsize::new(0));
        let held_gates = Arc::new(Mutex::new(Vec::new()));
        request
            .execute_stream(endpoint, api, move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                let held_gates = Arc::clone(&held_gates);
                async move {
                    if n == 0 {
                        // Setup resources succeed immediately.
                        Ok((Request::default(), Loader::new(Records)))
                    } else {
                        // Event execution stalls on read_gate until the per-event timeout fires.
                        let (tx, rx) = oneshot::channel();
                        held_gates.lock().unwrap().push(tx);
                        Ok((
                            Request {
                                read_gate: Mutex::new(Some(rx)),
                                ..Request::default()
                            },
                            Loader::new(Records),
                        ))
                    }
                }
            })
            .await
    }

    let api = Arc::new(Api::default());
    let options = RouteOptions::builder()
        .timeout(std::time::Duration::from_secs(1))
        .build();
    let mut routes = EndpointRouter::builder()
        .document(Document::new("PerEventTimeout", "1"))
        .options(options)
        .build()
        .unwrap();
    routes
        .route(
            schema::operations::events::endpoints::stream().unwrap(),
            stalled_event,
        )
        .call()
        .unwrap();
    let app = routes
        .into_router()
        .unwrap()
        .layer(Extension(Arc::clone(&api)));
    let response = app
        .oneshot(
            axum::http::Request::get("/events/1")
                .header("accept", "text/event-stream")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    let payload: serde_json::Value = serde_json::from_str(
        body.strip_prefix("event: problem\ndata: ")
            .unwrap()
            .strip_suffix("\n\n")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(payload["status"], 504);
    assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
}
