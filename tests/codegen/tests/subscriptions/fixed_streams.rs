//! Fixed-endpoint SSE transport and OpenAPI contracts.

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    http::{Request as HttpRequest, StatusCode},
    response::IntoResponse,
};
use gqlift_axum::{EndpointRequest, EndpointRouter, RouteOptions};
use gqlift_openapi::{
    Document, Endpoint, EndpointErrorDetails, EndpointErrorFormat, EndpointErrorPolicy,
    EndpointProblem, Method, Response, StreamFormat,
};
use tower::ServiceExt;

use super::*;

async fn ticks(
    Extension(endpoint): Extension<Arc<Endpoint<schema::operations::ticks::Op>>>,
    request: EndpointRequest,
) -> impl IntoResponse {
    request
        .execute_stream(endpoint, Arc::new(Api::default()), || async {
            Ok((Request::default(), Loader::new(Records)))
        })
        .await
}

async fn events(
    Extension(api): Extension<Arc<Api>>,
    Extension(endpoint): Extension<Arc<Endpoint<schema::operations::events::Op>>>,
    request: EndpointRequest,
) -> impl IntoResponse {
    request
        .execute_stream(endpoint, api, || async {
            Ok((Request::default(), Loader::new(Records)))
        })
        .await
}

async fn stalled_setup(
    Extension(endpoint): Extension<Arc<Endpoint<schema::operations::ticks::Op>>>,
    request: EndpointRequest,
) -> impl IntoResponse {
    request
        .execute_stream(endpoint, Arc::new(Api::default()), || {
            std::future::pending::<gqlift::Result<(Request, Loader<Records>)>>()
        })
        .await
}

async fn shutdown(
    Extension(api): Extension<Arc<Api>>,
    Extension(endpoint): Extension<Arc<Endpoint<schema::operations::events::Op>>>,
    request: EndpointRequest,
) -> impl IntoResponse {
    request
        .execute_stream(endpoint, api, || async {
            Ok((Request::default(), Loader::new(Records)))
        })
        .await
        .map(|response| response.with_shutdown(std::future::ready(())))
}

fn router(api: Arc<Api>) -> Router {
    router_with_options(api, RouteOptions::default())
}

fn router_with_options(api: Arc<Api>, options: RouteOptions) -> Router {
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Streaming", "1"))
        .options(options)
        .build()
        .unwrap();
    routes
        .route(
            schema::operations::ticks::endpoints::stream().unwrap(),
            ticks,
        )
        .call()
        .unwrap();
    routes
        .route(
            schema::operations::events::endpoints::stream().unwrap(),
            events,
        )
        .call()
        .unwrap();
    let posted = Endpoint::<schema::operations::events::Op>::new("/posted", &[])
        .unwrap()
        .project("changed")
        .unwrap()
        .with_method(Method::Post)
        .unwrap()
        .with_responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
        .unwrap();
    routes
        .route(posted, events)
        .id("PostedEvents")
        .call()
        .unwrap();
    routes.into_router().unwrap().layer(Extension(api))
}

async fn get(app: Router, uri: &str, accept: &str) -> axum::response::Response {
    app.oneshot(
        HttpRequest::builder()
            .uri(uri)
            .header("accept", accept)
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn fixed_sse_input_errors_use_http_field_names_and_locations() {
    let response = get(
        router(Arc::new(Api::default())),
        "/events/1?show=not-a-boolean",
        "text/event-stream",
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(
        body["detail"],
        "Query parameter \"show\" must be true or false."
    );
    assert_eq!(
        body["errors"][0]["path"],
        serde_json::json!(["query", "show"])
    );
}

#[tokio::test]
async fn fixed_sse_projects_results_and_documents_sse_envelopes() {
    let app = router(Arc::new(Api::default()));
    let response = get(app.clone(), "/ticks", "text/event-stream").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["vary"], "accept");
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert!(
        std::str::from_utf8(&body)
            .unwrap()
            .ends_with("event: complete\ndata: null\n\n")
    );
    assert!(!std::str::from_utf8(&body).unwrap().contains("\"data\""));
    let response = get(app, "/openapi.json", "application/json").await;
    let document: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(document["openapi"], "3.2.0");
    assert_eq!(
        document["paths"]["/ticks"]["get"]["responses"]["406"],
        serde_json::json!({"$ref": "#/components/responses/EndpointNotAcceptable"})
    );
    assert_eq!(
        document["components"]["responses"]["EndpointNotAcceptable"]["description"],
        "Not Acceptable"
    );
    let schema = &document["paths"]["/ticks"]["get"]["responses"]["200"]["content"]["text/event-stream"]
        ["itemSchema"];
    assert_eq!(schema["oneOf"][0]["properties"]["data"]["type"], "string");
    assert_eq!(
        schema["oneOf"][1]["properties"]["event"]["const"],
        "problem"
    );
    assert_eq!(
        schema["oneOf"][0]["properties"]["data"]["contentSchema"]["$ref"],
        "#/components/schemas/Ticks.ResponseBody"
    );
}

#[tokio::test]
async fn fixed_sse_rejects_inputs_setup_and_negotiation_before_http_success() {
    for (uri, accept, status) in [
        (
            "/events/not-an-int",
            "text/event-stream",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/events/-1",
            "text/event-stream",
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            "/events/1?unexpected=true",
            "text/event-stream",
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            "/events/1",
            "text/event-stream;q=0, */*;q=1",
            StatusCode::NOT_ACCEPTABLE,
        ),
    ] {
        let api = Arc::new(Api::default());
        let response = get(router(Arc::clone(&api)), uri, accept).await;
        assert_eq!(response.status(), status, "{uri}");
        assert_eq!(
            response.headers()["content-type"],
            "application/problem+json"
        );
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn fixed_sse_is_lazy_and_cancels_the_established_source_on_disconnect() {
    let api = Arc::new(Api::default());
    let response = get(router(Arc::clone(&api)), "/events/1?show=false", "*/*").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
    drop(response);
    assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
    assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn fixed_sse_field_errors_are_terminal_and_do_not_emit_partial_data() {
    let api = Arc::new(Api::default());
    let response = get(
        router(Arc::clone(&api)),
        "/events/1?show=false",
        "text/event-stream",
    )
    .await;
    let body = String::from_utf8(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(
        body.starts_with("event: next\ndata: {\"label\":\"Hi first\""),
        "{body}"
    );
    assert_eq!(body.matches("event: next").count(), 1, "{body}");
    assert!(body.contains("event: problem\ndata: {"), "{body}");
    assert!(
        !body.contains("Source item failed"),
        "private 500 detail leaked: {body}"
    );
    assert!(!body.contains("event: complete"));
    assert_eq!(api.source_polls.load(Ordering::SeqCst), 2);
    assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn fixed_sse_head_does_not_subscribe() {
    let api = Arc::new(Api::default());
    let response = router(Arc::clone(&api))
        .oneshot(
            HttpRequest::builder()
                .method("HEAD")
                .uri("/events/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(api.setups.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn fixed_sse_head_validates_the_same_inputs_as_get_without_subscribing() {
    for uri in [
        "/events/not-an-int",
        "/events/1?show=invalid",
        "/events/1?unexpected=true",
    ] {
        let api = Arc::new(Api::default());
        let app = router(Arc::clone(&api));
        let get_response = get(app.clone(), uri, "text/event-stream").await;
        let expected = StatusCode::UNPROCESSABLE_ENTITY;
        assert_eq!(get_response.status(), expected, "GET {uri}");
        let head_response = app
            .oneshot(
                HttpRequest::builder()
                    .method("HEAD")
                    .uri(uri)
                    .header("accept", "text/event-stream")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(head_response.status(), get_response.status(), "HEAD {uri}");
        assert_eq!(
            head_response.headers()["content-type"],
            get_response.headers()["content-type"]
        );
        assert!(
            to_bytes(head_response.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(api.setups.load(Ordering::SeqCst), 0);
        assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
    }
}

fn event_error_policy(
    format: EndpointErrorFormat,
) -> (EndpointErrorPolicy, EndpointProblem, EndpointProblem) {
    let mapped = EndpointProblem::builder()
        .status(StatusCode::UNPROCESSABLE_ENTITY)
        .type_uri("https://example.com/problems/event")
        .title("Event rejected")
        .detail("The source rejected this event.")
        .build()
        .unwrap();
    let batch = EndpointProblem::builder()
        .status(StatusCode::INTERNAL_SERVER_ERROR)
        .type_uri("https://example.com/problems/child")
        .title("Child failed")
        .detail("A child resolver rejected the event.")
        .errors(EndpointErrorDetails::Public)
        .build()
        .unwrap();
    let policy = EndpointErrorPolicy::builder()
        .format(format)
        .resolver_errors(["event_failed", "other_event_failed"], mapped.clone())
        .match_errors(batch.clone(), |errors| {
            errors
                .iter()
                .any(|error| error.error.code() == Some("child_failed"))
        })
        .build()
        .unwrap();
    (policy, mapped, batch)
}

#[tokio::test]
async fn fixed_sse_problem_events_and_schemas_use_the_execution_policy_in_both_http_formats() {
    fn includes_schema(schema: &serde_json::Value, expected: &serde_json::Value) -> bool {
        schema == expected
            || schema["anyOf"].as_array().is_some_and(|alternatives| {
                alternatives
                    .iter()
                    .any(|schema| includes_schema(schema, expected))
            })
    }
    for format in [
        EndpointErrorFormat::ProblemDetails,
        EndpointErrorFormat::StatusOnly,
    ] {
        let (policy, mapped, batch) = event_error_policy(format);
        let options = RouteOptions::builder().endpoint_errors(policy).build();
        let app = router_with_options(Arc::new(Api::default()), options);
        let response = get(app.clone(), "/openapi.json", "application/json").await;
        let document: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let problem_event = &document["paths"]["/events/{id}"]["get"]["responses"]["200"]["content"]
            ["text/event-stream"]["itemSchema"]["oneOf"][1];
        assert_eq!(problem_event["properties"]["event"]["const"], "problem");
        assert_eq!(
            problem_event["properties"]["data"]["contentSchema"],
            serde_json::json!({"$ref": "#/components/schemas/EndpointStreamProblem"})
        );
        // Shared across all unscoped streaming routes without inlining.
        assert_eq!(
            document["paths"]["/ticks"]["get"]["responses"]["200"]["content"]["text/event-stream"]
                ["itemSchema"]["oneOf"][1]["properties"]["data"]["contentSchema"],
            serde_json::json!({"$ref": "#/components/schemas/EndpointStreamProblem"})
        );
        let problem_schema = &document["components"]["schemas"]["EndpointStreamProblem"];
        assert!(includes_schema(
            problem_schema,
            &mapped.schema_with_codes(Some(&["event_failed", "other_event_failed"]))
        ));
        assert!(includes_schema(
            problem_schema,
            &batch.schema_with_codes(None)
        ));
        // Preflight-only statuses (400, 405, 406, 413, 415, 504) are omitted from stream problems.
        let schema_text = problem_schema.to_string();
        for preflight in [400, 405, 406, 413, 415, 504] {
            assert!(
                !schema_text.contains(&format!("\"const\":{preflight}")),
                "preflight status {preflight} leaked into stream problem schema: {schema_text}"
            );
        }
        for post_setup in [403, 500] {
            assert!(
                schema_text.contains(&format!("\"const\":{post_setup}")),
                "post-setup status {post_setup} missing from stream problem schema: {schema_text}"
            );
        }
        assert_eq!(
            document["paths"]["/events/{id}"]["get"]["responses"]["422"],
            serde_json::json!({"$ref": "#/components/responses/EndpointError422"})
        );
        assert_eq!(
            document["components"]["responses"]["EndpointError422"]
                .get("content")
                .is_some(),
            format == EndpointErrorFormat::ProblemDetails
        );
        for (uri, problem, code) in [
            ("/events/1?show=false", &mapped, "event_failed"),
            ("/events/1?show=true", &batch, "child_failed"),
        ] {
            let response = get(app.clone(), uri, "text/event-stream").await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = String::from_utf8(
                to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .to_vec(),
            )
            .unwrap();
            assert!(!body.contains("event: error"), "{body}");
            let payload: serde_json::Value = serde_json::from_str(
                body.split("event: problem\ndata: ")
                    .nth(1)
                    .unwrap()
                    .lines()
                    .next()
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(payload["type"], problem.type_uri());
            assert_eq!(payload["title"], problem.title());
            assert_eq!(payload["status"], problem.status().as_u16());
            assert_eq!(payload["detail"], problem.detail().unwrap());
            assert_eq!(payload["errors"][0]["code"], code);
            assert!(!body.contains("event: complete"));
        }
    }
}

#[tokio::test]
async fn fixed_sse_post_binds_json_and_applies_backpressure_between_events() {
    let api = Arc::new(Api::default());
    let response = router(Arc::clone(&api))
        .oneshot(
            HttpRequest::builder()
                .method("POST")
                .uri("/posted")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"id":1,"prefix":"Post ","show":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
    let mut body = response.into_body().into_data_stream();
    let first = String::from_utf8(body.next().await.unwrap().unwrap().to_vec()).unwrap();
    assert!(first.contains("Post first"), "{first}");
    assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
    drop(body);
    assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
    assert_eq!(api.source_polls.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn fixed_sse_setup_timeout_is_an_http_error() {
    let options = RouteOptions::builder()
        .timeout(std::time::Duration::from_secs(1))
        .build();
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Timeout", "1"))
        .options(options)
        .build()
        .unwrap();
    routes
        .route(
            schema::operations::ticks::endpoints::stream().unwrap(),
            stalled_setup,
        )
        .call()
        .unwrap();
    let response = get(routes.into_router().unwrap(), "/ticks", "text/event-stream").await;
    assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
}

#[tokio::test]
async fn fixed_sse_shutdown_drops_the_source_without_executing_an_event() {
    let api = Arc::new(Api::default());
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Shutdown", "1"))
        .build()
        .unwrap();
    routes
        .route(
            schema::operations::events::endpoints::stream().unwrap(),
            shutdown,
        )
        .call()
        .unwrap();
    let app = routes
        .into_router()
        .unwrap()
        .layer(Extension(Arc::clone(&api)));
    let response = get(app, "/events/1", "text/event-stream").await;
    assert_eq!(
        to_bytes(response.into_body(), usize::MAX).await.unwrap(),
        "event: complete\ndata: null\n\n"
    );
    assert_eq!(api.source_polls.load(Ordering::SeqCst), 0);
    assert_eq!(api.source_drops.load(Ordering::SeqCst), 1);
}

#[test]
fn fixed_sse_encodes_null_events_with_fresh_resources_and_budgets() {
    block_on(async {
        let api = Api::default();
        let factories = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&factories);
        let resources = move || {
            calls.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok((Request::default(), Loader::new(Records))))
        };
        let endpoint = Endpoint::<schema::operations::optional_labels::Op>::new("/optional", &[])
            .unwrap()
            .project("optional")
            .unwrap()
            .with_responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
            .unwrap();
        let data = Arc::new(Mutex::new(Vec::new()));
        let sent = Arc::clone(&data);
        endpoint
            .stream(&api, resources, move |event| {
                if let gqlift::contract::SubscriptionEvent::Data(body) = event {
                    sent.lock()
                        .unwrap()
                        .push(serde_json::from_slice::<serde_json::Value>(&body).unwrap());
                }
                std::future::ready(std::ops::ControlFlow::Continue(()))
            })
            .limits(
                gqlift::execution::ExecutionLimits::builder()
                    .max_resolver_calls(2)
                    .build(),
            )
            .call()
            .await
            .unwrap();
        assert_eq!(
            *data.lock().unwrap(),
            vec![
                serde_json::json!({"label":"optional"}),
                serde_json::Value::Null
            ]
        );
        assert_eq!(factories.load(Ordering::SeqCst), 3);
    });
}

#[test]
fn fixed_sse_rejects_incompatible_policies_before_opening_a_source() {
    for endpoint in [
        Endpoint::<schema::operations::ticks::Op>::new("/ticks", &[]).unwrap(),
        schema::operations::ticks::endpoints::stream()
            .unwrap()
            .with_conditional_get(),
        schema::operations::ticks::endpoints::stream()
            .unwrap()
            .with_responses(vec![
                Response::stream(StreamFormat::ServerSentEvents),
                Response::json(201),
            ])
            .unwrap(),
    ] {
        block_on(async {
            let api = Api::default();
            let result = endpoint
                .stream(
                    &api,
                    || async { panic!("invalid declaration opened a source") },
                    |_| std::future::ready(std::ops::ControlFlow::Continue(())),
                )
                .call()
                .await;
            let error = result.unwrap_err();
            assert_eq!(error.to_string(), "Invalid subscription endpoint");
            assert!(
                std::error::Error::source(&error)
                    .unwrap()
                    .is::<gqlift_openapi::Error>()
            );
            assert!(matches!(
                error,
                gqlift_openapi::StreamError::Contract { .. }
            ));
        });
    }
}

#[test]
fn fixed_sse_no_variable_bridge_still_rejects_unknown_variables() {
    block_on(async {
        let api = Api::default();
        let variables = serde_json::json!({"unexpected":true});
        let result = <schema::operations::ticks::Op as gqlift::contract::Subscribe<Api>>::stream(
            &api,
            &variables,
            None,
            gqlift::subscription::Options::default(),
            || async { panic!("invalid variables opened a source") },
            |_| std::future::ready(std::ops::ControlFlow::Continue(())),
        )
        .await;
        assert!(matches!(
            result,
            Err(gqlift::subscription::Error::Input { .. })
        ));
    });
}

#[tokio::test]
async fn fixed_sse_error_codes_scope_stream_problem_schema_and_share_406_component() {
    let mapped = EndpointProblem::builder()
        .status(StatusCode::UNPROCESSABLE_ENTITY)
        .type_uri("https://example.com/problems/event")
        .title("Event rejected")
        .build()
        .unwrap();
    let other = EndpointProblem::builder()
        .status(StatusCode::NOT_FOUND)
        .type_uri("https://example.com/problems/missing")
        .title("Missing")
        .build()
        .unwrap();
    let custom_406 = EndpointProblem::builder()
        .status(StatusCode::NOT_ACCEPTABLE)
        .type_uri("https://example.com/problems/custom-406")
        .title("Custom not acceptable")
        .build()
        .unwrap();
    let policy = EndpointErrorPolicy::builder()
        .resolver_errors(["event_failed", "other_event_failed"], mapped.clone())
        .resolver_error("missing_item", other)
        .resolver_error("custom_406", custom_406)
        .build()
        .unwrap();
    let options = RouteOptions::builder().endpoint_errors(policy).build();
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Scoped", "1"))
        .default_error_codes(&["event_failed"])
        .options(options)
        .build()
        .unwrap();
    routes
        .route(
            schema::operations::events::endpoints::stream().unwrap(),
            events,
        )
        .call()
        .unwrap();
    routes
        .route(
            schema::operations::ticks::endpoints::stream().unwrap(),
            ticks,
        )
        .error_codes(&["custom_406"])
        .call()
        .unwrap();
    let app = routes
        .into_router()
        .unwrap()
        .layer(Extension(Arc::new(Api::default())));
    let response = get(app, "/openapi.json", "application/json").await;
    let document: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();

    // /events/{id} is scoped to event_failed via a named component $ref.
    assert_eq!(
        document["paths"]["/events/{id}"]["get"]["responses"]["200"]["content"]["text/event-stream"]
            ["itemSchema"]["oneOf"][1]["properties"]["data"]["contentSchema"],
        serde_json::json!({"$ref": "#/components/schemas/Events.StreamProblem"})
    );
    let problem_schema = &document["components"]["schemas"]["Events.StreamProblem"];
    let text = problem_schema.to_string();
    assert!(text.contains("event_failed"), "{text}");
    assert!(!text.contains("other_event_failed"), "{text}");
    assert!(
        !text.contains("https://example.com/problems/missing"),
        "{text}"
    );
    assert!(
        !text.contains("https://example.com/problems/custom-406"),
        "{text}"
    );

    // The scoped route references the reusable negotiation error response.
    assert_eq!(
        document["paths"]["/events/{id}"]["get"]["responses"]["406"],
        serde_json::json!({"$ref": "#/components/responses/EndpointNotAcceptable"})
    );
    assert_eq!(
        document["components"]["responses"]["EndpointNotAcceptable"]["content"]["application/problem+json"]
            ["schema"],
        serde_json::json!({"$ref": "#/components/schemas/EndpointNotAcceptable"})
    );
    // The route overriding the router default combines the custom and negotiation error schemas.
    assert_eq!(
        document["paths"]["/ticks"]["get"]["responses"]["406"],
        serde_json::json!({"$ref": "#/components/responses/EndpointError406NotAcceptable"})
    );
    assert_eq!(
        document["components"]["responses"]["EndpointError406NotAcceptable"]["content"]["application/problem+json"]
            ["schema"],
        serde_json::json!({"anyOf": [
            {"$ref": "#/components/schemas/EndpointError406"},
            {"$ref": "#/components/schemas/EndpointNotAcceptable"}
        ]})
    );
    assert!(document["components"]["schemas"]["EndpointNotAcceptable"].is_object());
}

#[test]
fn direct_document_requires_route_stream_with_explicit_stream_problem_schema() {
    let endpoint = schema::operations::ticks::endpoints::stream().unwrap();
    let mut document = Document::new("Direct", "1");
    assert!(
        document
            .route(
                Method::Get,
                "Ticks",
                &endpoint,
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    // route_stream rejects non-schema JSON (matching Document::component).
    assert!(
        document
            .route_stream(
                Method::Get,
                "Ticks",
                &endpoint,
                &serde_json::json!(42),
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    // route_stream rejects a non-streaming endpoint declaration.
    let finite = Endpoint::<schema::operations::ticks::Op>::new("/finite", &[]).unwrap();
    let policy = EndpointErrorPolicy::default();
    let problem_schema = policy.stream_problem_schema(&mut document).unwrap();
    assert!(
        document
            .route_stream(
                Method::Get,
                "Finite",
                &finite,
                &problem_schema,
                gqlift_openapi::EndpointMetadata::default(),
            )
            .is_err()
    );
    document
        .route_stream(
            Method::Get,
            "Ticks",
            &endpoint,
            &problem_schema,
            gqlift_openapi::EndpointMetadata::default(),
        )
        .unwrap();
    let json = document.into_json().unwrap();
    assert_eq!(json["openapi"], "3.2.0");
    assert_eq!(
        json["paths"]["/ticks"]["get"]["responses"]["200"]["content"]["text/event-stream"]["itemSchema"]
            ["oneOf"][1]["properties"]["data"]["contentSchema"],
        serde_json::json!({"$ref": "#/components/schemas/EndpointStreamProblem"})
    );
}

#[test]
fn failed_stream_registration_is_atomic_and_leaves_no_components_behind() {
    let mapped = EndpointProblem::builder()
        .status(StatusCode::UNPROCESSABLE_ENTITY)
        .type_uri("https://example.com/problems/event")
        .title("Event rejected")
        .build()
        .unwrap();
    let other = EndpointProblem::builder()
        .status(StatusCode::NOT_FOUND)
        .type_uri("https://example.com/problems/missing")
        .title("Missing")
        .build()
        .unwrap();
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("event_failed", mapped)
        .resolver_error("missing_item", other)
        .build()
        .unwrap();
    let mut routes: EndpointRouter<()> = EndpointRouter::builder()
        .document(Document::new("Atomic", "1"))
        .options(RouteOptions::builder().endpoint_errors(policy).build())
        .build()
        .unwrap();
    // Conflicting 500 response causes registration to fail after building stream components.
    let mut conflicting = gqlift_openapi::EndpointMetadata::default();
    conflicting
        .responses
        .insert("500".into(), serde_json::json!({"description": "Custom"}));
    assert!(
        routes
            .route(
                schema::operations::ticks::endpoints::stream().unwrap(),
                ticks,
            )
            .error_codes(&["event_failed"])
            .metadata(conflicting)
            .call()
            .is_err()
    );
    // Retrying the same endpoint ID with different error_codes succeeds without conflict.
    routes
        .route(
            schema::operations::ticks::endpoints::stream().unwrap(),
            ticks,
        )
        .error_codes(&["missing_item"])
        .call()
        .unwrap();
}

#[tokio::test]
async fn fixed_sse_manual_put_route_reports_subscription_configuration_error() {
    let endpoint = Arc::new(
        Endpoint::<schema::operations::ticks::Op>::new("/ticks", &[])
            .unwrap()
            .with_responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
            .unwrap(),
    );
    let app = Router::new().route(
        "/ticks",
        gqlift_axum::endpoint_route(Method::Put, move |request: EndpointRequest| {
            let endpoint = Arc::clone(&endpoint);
            async move {
                let error = request
                    .execute_stream(endpoint, Arc::new(Api::default()), || async {
                        Ok((Request::default(), Loader::new(Records)))
                    })
                    .await
                    .unwrap_err();
                assert!(matches!(
                    error.kind(),
                    gqlift_axum::EndpointErrorKind::Configuration {
                        source: gqlift_axum::EndpointConfigurationError::Operation {
                            method: Some(Method::Put),
                            kind: gqlift::operation::Kind::Subscription,
                        }
                    }
                ));
                error
            }
        }),
    );
    let response = app
        .oneshot(
            HttpRequest::builder()
                .method("PUT")
                .uri("/ticks")
                .header("accept", "text/event-stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}

#[tokio::test]
async fn header_binding_validates_get_and_head_before_stream_setup() {
    use gqlift_openapi::Binding;
    let endpoint = Endpoint::<schema::operations::events::Op>::new(
        "/by-header",
        &[
            Binding::Header {
                variable: "id",
                name: "X-Id",
            },
            Binding::Query {
                variable: "prefix",
                name: "prefix",
            },
            Binding::Query {
                variable: "show",
                name: "show",
            },
        ],
    )
    .unwrap()
    .with_method(Method::Get)
    .unwrap()
    .with_responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
    .unwrap();
    let api = Arc::new(Api::default());
    let app = Router::new()
        .route("/by-header", axum::routing::get(events))
        .layer(Extension(Arc::new(endpoint)))
        .layer(Extension(api.clone()));
    for method in ["HEAD", "GET"] {
        for (value, status) in [("bad", 422), ("1", 200)] {
            let response = app
                .clone()
                .oneshot(
                    HttpRequest::builder()
                        .method(method)
                        .uri("/by-header")
                        .header("Accept", "text/event-stream")
                        .header("x-id", value)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), status);
            if status == 200 {
                assert_eq!(response.headers()["vary"], "accept, x-id");
            }
        }
        assert_eq!(
            api.source_drops.load(Ordering::SeqCst),
            usize::from(method == "GET")
        );
    }
}
