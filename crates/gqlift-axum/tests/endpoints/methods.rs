//! HTTP method routing and rejection before execution.

use super::*;

#[tokio::test]
async fn declared_get_and_post_work_without_helper_markers_and_reject_other_methods() {
    use gqlift_openapi::Method;
    for (declared, mutation) in [
        (Method::Get, false),
        (Method::Post, false),
        (Method::Post, true),
    ] {
        let state = Arc::new((Api::default(), declared));
        let route = if mutation {
            any(execute_declared::<true>)
        } else {
            any(execute_declared::<false>)
        };
        let app = Router::new()
            .route("/fixed", route)
            .with_state(Arc::clone(&state));
        for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "QUERY"] {
            let accepted = match declared {
                Method::Get => matches!(method, "GET" | "HEAD"),
                _ => method == "POST",
            };
            let (status, headers, _) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(
                status,
                if accepted {
                    StatusCode::OK
                } else {
                    StatusCode::METHOD_NOT_ALLOWED
                }
            );
            if !accepted {
                assert_eq!(
                    headers[header::ALLOW],
                    if declared == Method::Get {
                        "GET, HEAD"
                    } else {
                        "POST"
                    }
                );
            }
        }
        assert_eq!(
            state.0.calls.load(Ordering::Relaxed),
            if declared == Method::Get { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn declared_write_methods_still_require_helper_registration() {
    use gqlift_openapi::Method;
    for declared in [Method::Put, Method::Patch, Method::Delete] {
        let state = Arc::new((Api::default(), declared));
        let app = Router::new()
            .route("/fixed", any(execute_declared::<true>))
            .with_state(Arc::clone(&state));
        let (status, headers, body) = response(
            app,
            Request::builder()
                .method(declared.as_str())
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!headers.contains_key(header::ALLOW));
        assert_eq!(body["status"], 500);
        assert_eq!(state.0.calls.load(Ordering::Relaxed), 0);
    }
}

#[tokio::test]
async fn declared_write_methods_execute_only_the_selected_mutation() {
    use gqlift_axum::EndpointRouter;
    use gqlift_openapi::{Document, Method};
    for registered in [false, true] {
        for declared in [Method::Put, Method::Patch, Method::Delete] {
            let api = Arc::new(Api::default());
            let app = if registered {
                let mut routes = EndpointRouter::builder()
                    .document(Document::new("Writes", "1"))
                    .build()
                    .unwrap();
                routes
                    .route(
                        Endpoint::<Fixed<true>>::new("/fixed", &[]).unwrap(),
                        execute::<true>,
                    )
                    .method(declared)
                    .call()
                    .unwrap();
                routes.into_router().unwrap()
            } else {
                Router::new().route(
                    "/fixed",
                    gqlift_axum::endpoint_route(declared, execute::<true>),
                )
            }
            .with_state(Arc::clone(&api));
            for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "QUERY"] {
                let (status, headers, _) = response(
                    app.clone(),
                    Request::builder()
                        .method(method)
                        .uri("/fixed")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
                assert_eq!(headers[header::CACHE_CONTROL], "no-store");
                if method == declared.as_str() {
                    assert_eq!(status, StatusCode::OK);
                } else {
                    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
                    assert_eq!(headers[header::ALLOW], declared.as_str());
                }
            }
            assert_eq!(api.calls.load(Ordering::Relaxed), 1);
        }
    }
}

#[tokio::test]
async fn write_methods_reject_queries_before_execution() {
    let api = Arc::new(Api::default());
    let app = Router::new()
        .route("/fixed", any(execute::<false>))
        .with_state(Arc::clone(&api));
    for method in ["PUT", "PATCH", "DELETE"] {
        let (status, headers, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(headers[header::ALLOW], "GET, HEAD, POST");
        assert_eq!(body["status"], 405);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn write_methods_validate_inputs_and_enforce_body_limits() {
    use gqlift_openapi::Method;
    let api = Arc::new(Api::default());
    for declared in [Method::Put, Method::Patch, Method::Delete] {
        let method = declared.as_str();
        let app = Router::new()
            .route(
                "/fixed",
                gqlift_axum::endpoint_route(declared, execute::<true>),
            )
            .with_state(Arc::clone(&api))
            .layer(DefaultBodyLimit::max(16));
        for (uri, content_type, body, expected) in [
            ("/fixed", "application/json", "{", StatusCode::BAD_REQUEST),
            (
                "/fixed",
                "text/plain",
                "{}",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                "/fixed",
                "application/json",
                "{\"long\":\"1234567890\"}",
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
            (
                "/fixed",
                "application/json",
                "{\"unknown\":1}",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                "/fixed?unknown=1",
                "application/json",
                "",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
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
            assert_eq!(status, expected, "{method} {uri}");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(body["status"], expected.as_u16());
        }
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn unsupported_methods_skip_payload_and_parameter_extraction() {
    use http_body_util::BodyExt;
    for mutation in [false, true] {
        let api = Arc::new(Api::default());
        let route = if mutation {
            any(execute::<true>)
        } else {
            any(execute::<false>)
        };
        let app = Router::new()
            .route("/fixed", route)
            .with_state(Arc::clone(&api))
            .layer(DefaultBodyLimit::max(1));
        for method in ["PUT", "PATCH", "DELETE", "OPTIONS", "TRACE", "QUERY"] {
            let reads = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&reads);
            let body = http_body_util::Full::new(axum::body::Bytes::from_static(
                b"invalid JSON, over limit",
            ))
            .map_frame(move |frame| {
                counter.fetch_add(1, Ordering::Relaxed);
                frame
            });
            let (status, headers, body) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed?invalid=%FF")
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::new(body))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(
                headers[header::ALLOW],
                if mutation { "POST" } else { "GET, HEAD, POST" }
            );
            assert_eq!(body["status"], 405);
            assert_eq!(reads.load(Ordering::Relaxed), 0);
            assert_eq!(api.calls.load(Ordering::Relaxed), 0);
        }
    }
}

#[tokio::test]
async fn endpoint_route_derives_filter_and_json_fallback_from_one_method() {
    use gqlift_openapi::Method;
    for (method, accepted, rejected, allowed) in [
        (Method::Get, "GET", "POST", "GET, HEAD"),
        (Method::Post, "POST", "GET", "POST"),
        (Method::Put, "PUT", "POST", "PUT"),
        (Method::Patch, "PATCH", "POST", "PATCH"),
        (Method::Delete, "DELETE", "POST", "DELETE"),
    ] {
        let app = Router::new().route("/items/{id}", gqlift_axum::endpoint_route(method, inspect));
        let (status, _, body) = response(
            app.clone(),
            Request::builder()
                .method(accepted)
                .uri("/items/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["method"], accepted);
        let (status, headers, body) = response(
            app.clone().layer(DefaultBodyLimit::max(1)),
            Request::builder()
                .method(rejected)
                .uri("/items/1?invalid=%FF")
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from("invalid JSON, over limit"))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(headers[header::ALLOW], allowed);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            body,
            json!({"status":405,"type":"about:blank","title":"Method Not Allowed"})
        );
        if accepted == "GET" {
            let response = app
                .oneshot(
                    Request::builder()
                        .method("HEAD")
                        .uri("/items/1")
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
        }
    }
}

#[tokio::test]
async fn invalid_allow_header_values_assert_in_debug_and_are_omitted_in_release() {
    for format in [
        EndpointErrorFormat::ProblemDetails,
        EndpointErrorFormat::StatusOnly,
    ] {
        let policy = EndpointErrorPolicy::builder()
            .format(format)
            .build()
            .unwrap();
        let error = policy.error(EndpointErrorKind::MethodNotAllowed {
            allow: String::from("POST\r\nx-injected: value").into(),
        });
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| error.into_response()));
        if cfg!(debug_assertions) {
            assert!(result.is_err());
            continue;
        }
        let response = result.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!response.headers().contains_key(header::ALLOW));
        assert!(!response.headers().contains_key("x-injected"));
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        if format == EndpointErrorFormat::StatusOnly {
            assert_eq!(body, "");
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()["status"],
                405
            );
        }
    }
}

#[tokio::test]
async fn manual_method_configuration_errors_return_500_without_execution() {
    use gqlift_openapi::Method;
    let api = Arc::new(Api::default());
    for method in [Method::Put, Method::Patch, Method::Delete] {
        let app = Router::new()
            .route(
                "/fixed",
                gqlift_axum::endpoint_route(method, execute::<false>),
            )
            .with_state(Arc::clone(&api));
        let (status, headers, body) = response(
            app,
            Request::builder()
                .method(method.as_str())
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!headers.contains_key(header::ALLOW));
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            body,
            json!({"status":500,"type":"about:blank","title":"Internal Server Error"})
        );
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}
