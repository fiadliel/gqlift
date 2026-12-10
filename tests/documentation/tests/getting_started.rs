//! Compile the complete tutorial files verbatim and run both CLI examples.

#![allow(
    dead_code,
    reason = "Build scripts and the HTTP server are compile-only."
)]

mod cli_build {
    include!(concat!(env!("OUT_DIR"), "/cli-build.rs"));
}

mod registered_build {
    include!(concat!(env!("OUT_DIR"), "/registered-build.rs"));
}

mod server {
    include!(concat!(env!("OUT_DIR"), "/server-main.rs"));

    #[tokio::test]
    async fn router_serves_get_head_and_post_and_honors_layers() {
        use axum::{
            body::Body,
            extract::DefaultBodyLimit,
            http::{Request, StatusCode},
        };
        use tower::ServiceExt;

        let resolver = Resolver::<schema::Definition>::builder().build().unwrap();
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
