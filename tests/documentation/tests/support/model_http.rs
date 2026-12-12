// Exercise the published router with each model/loader checkpoint.
#[tokio::test]
async fn serves_people() {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let router = app().unwrap();
    let get_uri =
        "/graphql?query=%7Bpeople(ids:%5B%221%22,%222%22%5D)%7Bname%20team%7Bname%7D%7D%7D";
    for (method, uri, body) in [
        (
            "POST",
            "/graphql",
            r#"{"query":"{ people(ids: [\"1\", \"2\"]) { name team { name } } }"}"#,
        ),
        ("GET", get_uri, ""),
        ("HEAD", get_uri, ""),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("Content-Type", "application/json")
            .header("Accept", "application/graphql-response+json")
            .body(Body::from(body))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK, "{method}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        if method == "HEAD" {
            assert!(body.is_empty());
        } else {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                serde_json::json!({"data":{"people":[
                    {"name":"Ada","team":{"name":"Research"}},
                    {"name":"Grace","team":{"name":"Research"}}
                ]}}),
            );
        }
    }
}
