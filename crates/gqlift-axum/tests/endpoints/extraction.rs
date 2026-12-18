//! Request decoding, preflight checks, and extractor rejections.

use super::*;

#[tokio::test]
async fn extractor_preserves_decoded_pairs_and_optional_body() {
    use gqlift_openapi::Method;
    for declared in [Method::Post, Method::Put, Method::Patch, Method::Delete] {
        let method = declared.as_str();
        let app = Router::new().route(
            "/items/{id}",
            gqlift_axum::endpoint_route(declared, inspect),
        );
        let (status, _, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri(
                    "/items/a%2Fb?tag=a%2Cb&tag=&label=hello+there&label=%E2%9C%93&token=a%26b%3Dc",
                )
                .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
                .body(Body::from(r#"{"enabled":true}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"path":[["id","a/b"]],"query":[["tag","a,b"],["tag",""],["label","hello there"],["label","✓"],["token","a&b=c"]],"body":{"enabled":true},"method":method})
        );
        let (status, _, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri("/items/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["body"].is_null());
    }
}

#[tokio::test]
async fn endpoint_preflight_preserves_empty_bodies_and_checks_headers_before_buffering() {
    let app = Router::new()
        .route("/items/{id}", any(inspect))
        .layer(DefaultBodyLimit::max(1));
    let post = || Request::post("/items/1").header(header::CONTENT_TYPE, "text/plain");
    let duplicate = post()
        .header(header::HOST, "example.test")
        .header(header::HOST, "example.test")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        response(app.clone(), duplicate).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        response(app.clone(), post().body(Body::empty()).unwrap())
            .await
            .0,
        StatusCode::OK
    );
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(""), Ok("abc")]);
    for body in [Body::from("abc"), Body::from_stream(stream)] {
        assert_eq!(
            response(app.clone(), post().body(body).unwrap()).await.0,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }
}

#[tokio::test]
async fn extraction_errors_are_safe_json_and_can_be_overridden() {
    let app = Router::new()
        .route("/items/{id}", any(inspect))
        .layer(DefaultBodyLimit::max(16));
    for (method, uri, content_type, body, expected) in [
        (
            "POST",
            "/items/1",
            "application/json",
            "{",
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            "/items/1",
            "text/plain",
            "{}",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            "POST",
            "/items/1",
            "application/json",
            "{\"long\":\"1234567890\"}",
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            "POST",
            "/items/%FF",
            "application/json",
            "{}",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let malformed_json = body == "{";
        let (status, headers, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .unwrap(),
        )
        .await;
        assert_eq!(status, expected);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let mut expected = json!({"status":status.as_u16(),"type":"about:blank","title":status.canonical_reason().unwrap()});
        if malformed_json {
            let detail = "Request body must contain valid JSON: EOF while parsing an object at line 1 column 1.";
            expected["detail"] = json!(detail);
            expected["errors"] = json!([{"detail":detail, "code":"invalid_json", "path":["body"]}]);
        }
        assert_eq!(body, expected);
    }
    for path in ["/items/%", "/items/%A", "/items/%XX"] {
        let (status, _, _) = response(
            app.clone(),
            Request::post(path).body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    for query in [
        "tag=%FF",
        "%FF=value",
        "tag=%C3%28",
        "tag=%",
        "tag=%A",
        "tag=%XX",
    ] {
        let (status, _, body) = response(
            app.clone(),
            Request::post(format!("/items/1?{query}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["title"], "Bad Request");
    }
    let app = Router::new().route("/custom", post(custom));
    let (status, _, body) = response(
        app,
        Request::post("/custom")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body, json!({"original":400}));
}
