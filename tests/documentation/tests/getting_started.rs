//! Compile the complete tutorial files verbatim and run both CLI examples.

#![allow(
    dead_code,
    reason = "Build scripts and the HTTP server are compile-only."
)]

mod http_build {
    include!(concat!(env!("OUT_DIR"), "/http-build.rs"));
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "The quickstart uses an in-memory resolver."
)]
mod http_quickstart {
    include!(concat!(env!("OUT_DIR"), "/http-main.rs"));

    include!(concat!(env!("OUT_DIR"), "/cors-layer.rs"));

    #[tokio::test]
    async fn cors_preflight_only_allows_the_configured_origin() {
        use axum::{
            body::Body,
            http::{Request, header},
        };
        use tower::ServiceExt;

        let router = app().unwrap().layer(cors());
        for origin in ["http://localhost:5173", "http://localhost:5174"] {
            let request = Request::options("/graphql")
                .header(header::ORIGIN, origin)
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
                .body(Body::empty())
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert!(response.status().is_success());
            let headers = response.headers();
            if origin == "http://localhost:5173" {
                assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], origin);
                assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_METHODS], "POST");
                assert_eq!(
                    headers[header::ACCESS_CONTROL_ALLOW_HEADERS],
                    "content-type"
                );
            } else {
                assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
            }
        }
    }

    #[tokio::test]
    async fn cors_preserves_graphql_vary_and_covers_errors() {
        use axum::{
            body::Body,
            http::{Request, header},
        };
        use tower::ServiceExt;

        let router = app().unwrap().layer(cors());
        let origin = "http://localhost:5173";
        for (body, success) in [
            (
                include_str!(concat!(env!("OUT_DIR"), "/http-query.json")),
                true,
            ),
            ("{", false),
        ] {
            let request = Request::post("/graphql")
                .header(header::ORIGIN, origin)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status().is_success(), success);
            let headers = response.headers();
            assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], origin);
            if success {
                for name in ["accept", "origin"] {
                    assert!(
                        headers.get_all(header::VARY).iter().any(|value| value
                            .to_str()
                            .unwrap()
                            .split(',')
                            .any(|v| v.trim().eq_ignore_ascii_case(name))),
                        "missing Vary: {name}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn returns_only_the_selected_person_fields() {
        let router = app().unwrap();
        super::check_original_query(&router).await;
        super::check_response(
            &router,
            r#"{"query":"{ people { name } }"}"#,
            r#"{"data":{"people":[{"name":"Ada"},{"name":"Grace"}]}}"#,
        )
        .await;
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "The extended quickstart uses in-memory resolvers."
)]
mod extended {
    include!(concat!(env!("OUT_DIR"), "/extended-main.rs"));

    #[tokio::test]
    async fn filters_people_and_computes_greetings() {
        let router = app().unwrap();
        super::check_response(
            &router,
            include_str!(concat!(env!("OUT_DIR"), "/extended-query.json")),
            include_str!(concat!(env!("OUT_DIR"), "/extended-response.json")),
        )
        .await;
        super::check_original_query(&router).await;
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "The search tutorial uses in-memory resolvers."
)]
mod search {
    include!(concat!(env!("OUT_DIR"), "/search-main.rs"));

    #[tokio::test]
    async fn filters_union_members() {
        let router = app().unwrap();
        let request = include_str!(concat!(env!("OUT_DIR"), "/search-query.json"));
        super::check_response(
            &router,
            request,
            include_str!(concat!(env!("OUT_DIR"), "/search-response.json")),
        )
        .await;
        super::check_response(
            &router,
            &request.replace("Ada", "Lab"),
            r#"{"data":{"search":[{"__typename":"Team","title":"Ada Lab"}]}}"#,
        )
        .await;
    }
}

#[allow(
    clippy::unused_async_trait_impl,
    reason = "The rename tutorial uses in-memory resolvers."
)]
mod rename {
    include!(concat!(env!("OUT_DIR"), "/rename-main.rs"));

    #[tokio::test]
    async fn rename_persists_and_blank_name_preserves_the_previous_value() {
        let router = app().unwrap();
        super::check_response(
            &router,
            include_str!(concat!(env!("OUT_DIR"), "/rename-query.json")),
            include_str!(concat!(env!("OUT_DIR"), "/rename-response.json")),
        )
        .await;
        let read = include_str!(concat!(env!("OUT_DIR"), "/read-query.json"));
        let expected = include_str!(concat!(env!("OUT_DIR"), "/read-response.json"));
        super::check_response(&router, read, expected).await;
        let response = super::post(
            router.clone(),
            include_str!(concat!(env!("OUT_DIR"), "/blank-query.json")),
            axum::http::StatusCode::from_u16(294).unwrap(),
        )
        .await;
        assert_eq!(response["errors"][0]["message"], "Enter a name.");
        assert_eq!(response["errors"][0]["extensions"]["code"], "name_required");
        super::check_response(&router, read, expected).await;
    }
}

async fn check_original_query(router: &axum::Router) {
    check_response(
        router,
        include_str!(concat!(env!("OUT_DIR"), "/http-query.json")),
        include_str!(concat!(env!("OUT_DIR"), "/http-response.json")),
    )
    .await;
}

async fn check_response(router: &axum::Router, payload: &str, expected: &str) {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let request = Request::post("/graphql")
        .header("Content-Type", "application/json")
        .body(Body::from(payload.to_owned()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(body.as_ref(), expected.trim().as_bytes());
}

mod cli_build {
    include!(concat!(env!("OUT_DIR"), "/cli-build.rs"));
}

mod registered_build {
    include!(concat!(env!("OUT_DIR"), "/registered-build.rs"));
}

mod server {
    include!(concat!(env!("OUT_DIR"), "/server-main.rs"));

    #[tokio::test]
    async fn router_keeps_default_resolver_registered_only() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
        };
        use gqlift::operation::Registered as _;
        use tower::ServiceExt;

        let resolver = Resolver::<schema::Definition>::builder().build().unwrap();
        let router = gqlift_axum::router(Api, resolver);
        let operation = schema::registered::Operation::by_name("Greet").unwrap();
        for (text, expected) in [
            (
                "{ greeting(name: \"Ada\") }",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (operation.document(), StatusCode::OK),
        ] {
            let request = Request::post("/graphql")
                .header("Content-Type", "application/json")
                .header("Accept", "application/graphql-response+json")
                .body(Body::from(serde_json::json!({"query":text}).to_string()))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            if expected == StatusCode::OK {
                assert_eq!(
                    body,
                    serde_json::json!({"data":{"greeting":"Hello, World!"}})
                );
            } else {
                assert_eq!(
                    body["errors"][0]["extensions"]["code"],
                    "documents_disabled"
                );
            }
        }
    }

    #[tokio::test]
    async fn router_serves_get_head_and_post_and_honors_layers() {
        use axum::{
            body::Body,
            extract::DefaultBodyLimit,
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;

        let resolver = Resolver::<schema::Definition>::builder()
            .runtime_documents(true)
            .build()
            .unwrap();
        let router = gqlift_axum::router(Api, resolver).layer(DefaultBodyLimit::max(256));
        let expected: &[u8] = br#"{"data":{"greeting":"Hello, Ada!"}}"#;
        for (method, uri, body) in [
            (
                "POST",
                "/graphql",
                r#"{"query":"{ greeting(name: \"Ada\") }"}"#,
            ),
            ("GET", "/graphql?query=%7Bgreeting(name:%22Ada%22)%7D", ""),
            ("HEAD", "/graphql?query=%7Bgreeting(name:%22Ada%22)%7D", ""),
        ] {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header("Content-Type", "application/json")
                .header("Accept", "application/graphql-response+json")
                .body(Body::from(body))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{method}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(body.as_ref(), if method == "HEAD" { b"" } else { expected });
        }
        let request = Request::post("/graphql")
            .header("Content-Type", "application/json")
            .body(Body::from(" ".repeat(257)))
            .unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
}

mod cli {
    include!(concat!(env!("OUT_DIR"), "/cli-main.rs"));

    #[test]
    fn runs_published_example() {
        assert_eq!(
            std::process::Termination::report(main()),
            std::process::ExitCode::SUCCESS,
        );
    }
}

mod static_cli {
    include!(concat!(env!("OUT_DIR"), "/static-main.rs"));

    #[test]
    fn runs_published_example() {
        assert_eq!(
            std::process::Termination::report(main()),
            std::process::ExitCode::SUCCESS,
        );
    }
}

mod typed_static_cli {
    include!(concat!(env!("OUT_DIR"), "/typed-static-main.rs"));

    #[test]
    fn runs_published_example() {
        assert_eq!(
            std::process::Termination::report(main()),
            std::process::ExitCode::SUCCESS,
        );
    }
}

async fn post(
    router: axum::Router,
    payload: &str,
    status: axum::http::StatusCode,
) -> serde_json::Value {
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    let request = Request::post("/graphql")
        .header("Content-Type", "application/json")
        .header("Accept", "application/graphql-response+json")
        .body(Body::from(payload.to_owned()))
        .unwrap();
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), status);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

mod server_guides {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use serde_json::json;
    use tower::ServiceExt;

    use super::post;

    include!(concat!(env!("OUT_DIR"), "/protected-router.rs"));
    include!(concat!(env!("OUT_DIR"), "/websocket-handler.rs"));

    mod one_call {
        include!(concat!(env!("OUT_DIR"), "/one-call-router.rs"));

        pub(super) fn router() -> axum::Router {
            protected_router().unwrap()
        }
    }

    #[tokio::test]
    async fn preparation_and_execution_limits_apply_at_different_stages() {
        let payload = include_str!(concat!(env!("OUT_DIR"), "/limit-check.json"));
        let router = protected_router().unwrap();
        let error = post(router.clone(), payload, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(error["errors"][0]["extensions"]["code"], "query_limit");

        let pair = r#"{"query":"{ a: greeting(name: \"Ada\") b: greeting(name: \"Grace\") }"}"#;
        assert_eq!(
            post(router, pair, StatusCode::OK).await,
            json!({"data":{"a":"Hello, Ada!","b":"Hello, Grace!"}})
        );
        let field_error = StatusCode::from_u16(294).unwrap();
        let error = post(one_call::router(), pair, field_error).await;
        assert_eq!(error["errors"][0]["extensions"]["code"], "execution_limit");
    }

    #[tokio::test]
    async fn websocket_router_keeps_http_and_requires_an_upgrade() {
        let resolver = gqlift_server::Resolver::<hello_api::schema::Definition>::builder()
            .runtime_documents(true)
            .build()
            .unwrap();
        let router = routes(hello_api::Api, resolver);
        let payload = r#"{"query":"{ greeting(name: \"Ada\") }"}"#;
        assert_eq!(
            post(router.clone(), payload, StatusCode::OK).await,
            json!({"data":{"greeting":"Hello, Ada!"}})
        );
        let request = Request::get("/graphql/ws").body(Body::empty()).unwrap();
        let response = router.oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
