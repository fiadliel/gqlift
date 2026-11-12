// Exercise the published HTTP handler with each model/loader checkpoint.
#[tokio::test]
async fn serves_people() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let app = Application {
        api: Arc::new(Api {
            store: Arc::new(super::store::Store::demo()),
        }),
        resolver: Arc::new(Resolver::builder().runtime_documents(true).build().unwrap()),
    };
    let router = Router::new()
        .route("/graphql", post(graphql))
        .with_state(app);
    let request = Request::post("/graphql")
        .header("Content-Type", "application/json")
        .header("Accept", "application/graphql-response+json")
        .body(Body::from(
            r#"{"query":"{ people(ids: [\"1\", \"2\"]) { name team { name } } }"}"#,
        ))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"data":{"people":[
            {"name":"Ada","team":{"name":"Research"}},
            {"name":"Grace","team":{"name":"Research"}}
        ]}}),
    );
}
