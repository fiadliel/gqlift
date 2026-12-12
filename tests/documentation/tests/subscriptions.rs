//! Compile the published broadcast resolver and SSE handler and exercise their output.

#![allow(dead_code, reason = "The route builder is compile-only.")]

include!(concat!(env!("OUT_DIR"), "/subscription-handler.rs"));

mod published_build {
    include!(concat!(env!("OUT_DIR"), "/subscription-build.rs"));

    #[test]
    fn generates_the_schema_used_by_the_server() {
        main();
        let generated =
            std::fs::read_to_string(concat!(env!("OUT_DIR"), "/subscription-checked-schema.rs"))
                .unwrap();
        assert_eq!(
            generated.replace(
                "subscription-checked-schema.rs.parts",
                "subscription-schema.rs.parts"
            ),
            include_str!(concat!(env!("OUT_DIR"), "/subscription-schema.rs")),
            "The test schema must use the published build configuration.",
        );
        assert_eq!(
            std::fs::read_to_string(concat!(
                env!("OUT_DIR"),
                "/subscription-checked-schema.rs.parts/objects.rs"
            ))
            .unwrap(),
            include_str!(concat!(
                env!("OUT_DIR"),
                "/subscription-schema.rs.parts/objects.rs"
            )),
        );
    }
}

#[tokio::test]
async fn broadcasts_greetings_and_releases_the_receiver_on_drop() {
    let (greetings, _) = tokio::sync::broadcast::channel(16);
    let api = Api { greetings };
    let mut subscription =
        schema::operations::greetings::run(&api, &(), &(), || async { Ok(((), ())) })
            .await
            .unwrap();
    for greeting in ["Hello, Ada!", "Hello, Grace!"] {
        api.greetings.send(greeting.to_owned()).unwrap();
        let response = subscription.next().await.unwrap().unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
            serde_json::json!({"data": {"greeted": greeting}}),
        );
    }
    drop(subscription);
    assert_eq!(api.greetings.receiver_count(), 0);
}

#[tokio::test]
async fn sse_reports_request_errors_in_next_events_with_http_200() {
    use axum::{
        body::{Body, to_bytes},
        extract::FromRequest,
        response::IntoResponse,
    };

    let (greetings, _) = tokio::sync::broadcast::channel(16);
    let app = Application {
        api: Arc::new(Api { greetings }),
        resolver: Arc::new(
            Resolver::builder()
                .runtime_documents(true)
                .runtime_subscriptions(true)
                .build()
                .unwrap(),
        ),
    };
    for body in ["{", r#"{"query":"subscription Greetings { missing }"}"#] {
        let http = axum::http::Request::post("/graphql/stream")
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .body(Body::from(body))
            .unwrap();
        let request = GraphqlSseRequest::from_request(http, &()).await.unwrap();
        let response = graphql_stream(State(app.clone()), request)
            .await
            .into_response();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        let (next, complete) = body.split_once("\n\n").unwrap();
        assert!(next.starts_with("event: next\ndata: "), "{body}");
        let result: serde_json::Value =
            serde_json::from_str(next.strip_prefix("event: next\ndata: ").unwrap()).unwrap();
        assert!(result["errors"].is_array(), "{body}");
        assert_eq!(complete, "event: complete\ndata: null\n\n");
    }
}
