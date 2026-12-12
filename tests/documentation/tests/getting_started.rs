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

    #[tokio::test]
    async fn returns_only_the_selected_person_fields() {
        use axum::{body::Body, http::Request};
        use tower::ServiceExt;

        let router = app().unwrap();
        let expected = include_str!(concat!(env!("OUT_DIR"), "/http-response.json"));
        for (query, expected) in [
            ("{ people { id name } }", expected.trim()),
            (
                "{ people { name } }",
                r#"{"data":{"people":[{"name":"Ada"},{"name":"Grace"}]}}"#,
            ),
        ] {
            let request = Request::post("/graphql")
                .header("Content-Type", "application/json")
                .body(Body::from(serde_json::json!({"query":query}).to_string()))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), axum::http::StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(body.as_ref(), expected.as_bytes());
        }
    }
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
