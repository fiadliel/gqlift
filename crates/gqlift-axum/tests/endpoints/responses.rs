//! Response selection, status codes, headers, and custom wrapping.

use super::*;

#[tokio::test]
async fn declared_success_statuses_reach_shared_handlers_and_preserve_error_mapping() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};

    for status in [200, 201, 202, 203, 299] {
        let handler = EndpointHandler::empty().api(|api: &Arc<Api>| api.as_ref());
        let mut routes = EndpointRouter::builder()
            .document(Document::new("Statuses", "1"))
            .build()
            .unwrap();
        let endpoint = Endpoint::<Fixed<true>>::builder("/fixed", &[])
            .method(Method::Post)
            .responses([gqlift_openapi::Response::json(status)])
            .build()
            .unwrap();
        routes.route_with(endpoint, &handler).call().unwrap();
        let app = routes
            .into_router()
            .unwrap()
            .with_state(Arc::new(Api::default()));
        let (actual, headers, body) = response(
            app.clone(),
            Request::post("/fixed").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(actual.as_u16(), status);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body, json!({"ok":true}));
        let (_, _, document) = response(
            app.clone(),
            Request::get("/openapi.json").body(Body::empty()).unwrap(),
        )
        .await;
        assert!(document["paths"]["/fixed"]["post"]["responses"][status.to_string()].is_object());
        if status != 200 {
            assert!(
                document["paths"]["/fixed"]["post"]["responses"]
                    .get("200")
                    .is_none()
            );
        }
        let (actual, _, body) = response(
            app,
            Request::post("/fixed")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{"))
                .unwrap(),
        )
        .await;
        assert_eq!(actual, StatusCode::BAD_REQUEST);
        assert_eq!(body["status"], 400);
    }
}

#[tokio::test]
async fn response_alternatives_select_status_and_headers_after_execution() {
    use gqlift_openapi::{Document, Method, Response as DeclaredResponse};
    async fn upsert(
        State(api): State<Arc<Api>>,
        Extension(endpoint): Extension<Arc<Endpoint<Fixed<true>>>>,
        request: EndpointRequest,
    ) -> Result<EndpointResponse, EndpointError> {
        let output = request
            .run(&endpoint, api.as_ref(), &ResolverContext::empty())
            .await?;
        let status = request.parts().headers["outcome"]
            .to_str()
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut headers = axum::http::HeaderMap::new();
        if status == 201 {
            headers.insert(header::LOCATION, "/fixed/1".parse().unwrap());
        }
        request
            .respond(&endpoint, output)
            .status(status)
            .headers(headers)
            .call()
    }
    let api = Arc::new(Api::default());
    let mut routes = gqlift_axum::EndpointRouter::builder()
        .document(Document::new("Outcomes", "1"))
        .build()
        .unwrap();
    let endpoint = Endpoint::<Fixed<true>>::builder("/fixed", &[])
        .method(Method::Put)
        .responses([
            DeclaredResponse::json(200),
            DeclaredResponse::json(201).header(
                "Location",
                json!({"required":true,"schema":{"type":"string"}}),
            ),
            DeclaredResponse::empty(204),
        ])
        .build()
        .unwrap();
    routes.route(endpoint, upsert).call().unwrap();
    let app = routes.into_router().unwrap().with_state(Arc::clone(&api));
    for status in [200, 201, 204, 202] {
        let (actual, headers, body) = response(
            app.clone(),
            Request::put("/fixed")
                .header("outcome", status.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(actual.as_u16(), if status == 202 { 500 } else { status });
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers.contains_key(header::LOCATION), status == 201);
        if status == 204 {
            assert_eq!(body, Value::Null);
            assert!(!headers.contains_key(header::CONTENT_TYPE));
        } else if status == 202 {
            assert_eq!(body["status"], 500);
        } else {
            assert_eq!(body, json!({"ok":true}));
        }
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 4);
    let (_, _, document) = response(
        app,
        Request::get("/openapi.json").body(Body::empty()).unwrap(),
    )
    .await;
    let responses = &document["paths"]["/fixed"]["put"]["responses"];
    assert_eq!(responses["200"]["content"], responses["201"]["content"]);
    assert_eq!(responses["201"]["headers"]["Location"]["required"], true);
    assert!(responses["204"].get("content").is_none());
    assert!(responses.get("202").is_none());
}

#[tokio::test]
async fn bodyless_statuses_omit_content_length_on_the_http1_wire() {
    use gqlift_openapi::Method;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    async fn handler(request: EndpointRequest) -> Result<EndpointResponse, EndpointError> {
        let path = request.parts().uri.path();
        let builder = Endpoint::<Fixed<false>>::builder(path, &[]).method(Method::Get);
        let endpoint = if path == "/empty" {
            builder
                .response(gqlift_openapi::Response::empty(204))
                .build()
        } else {
            builder.conditional_get(true).build()
        }
        .unwrap();
        request
            .execute(&endpoint, &Api::default(), &ResolverContext::empty())
            .await
    }

    let app = Router::new()
        .route("/empty", any(handler))
        .route("/fixed", any(handler));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for method in ["GET", "HEAD"] {
        for (path, condition, status) in
            [("/empty", "", 204), ("/fixed", "If-None-Match: *\r\n", 304)]
        {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            let request = format!(
                "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{condition}Connection: close\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut response))
                .await
                .unwrap()
                .unwrap();
            let (head, body) = response.split_once("\r\n\r\n").unwrap();
            assert!(
                head.starts_with(&format!("HTTP/1.1 {status} ")),
                "{response}"
            );
            assert_eq!(body, "");
            let headers = head.to_ascii_lowercase();
            assert!(!headers.contains("\r\ncontent-length:"), "{method} {head}");
            assert!(
                !headers.contains("\r\ntransfer-encoding:"),
                "{method} {head}"
            );
        }
    }
    server.abort();
}

#[test]
fn http_validation_checks_the_complete_endpoint_before_use() {
    use gqlift_openapi::{Method, Response};
    let builder = || Endpoint::<Fixed<false>>::builder("/fixed", &[]).conditional_get(true);
    assert!(builder().build().is_err());
    let endpoint = builder().method(Method::Get).build().unwrap();
    assert!(endpoint.has_automatic_response());
    assert!(
        builder()
            .method(Method::Get)
            .response(Response::empty(204))
            .build()
            .is_err()
    );
}

#[tokio::test]
async fn automatic_execution_rejects_ambiguous_responses_before_mutation() {
    async fn ambiguous(
        State(api): State<Arc<Api>>,
        request: EndpointRequest,
    ) -> Result<EndpointResponse, EndpointError> {
        let endpoint = Endpoint::<Fixed<true>>::builder("/fixed", &[])
            .response(gqlift_openapi::Response::json(200))
            .responses([gqlift_openapi::Response::json(201)])
            .build()
            .unwrap();
        assert!(!endpoint.has_automatic_response());
        request
            .execute(&endpoint, api.as_ref(), &ResolverContext::empty())
            .await
    }
    let api = Arc::new(Api::default());
    let app = Router::new()
        .route("/fixed", post(ambiguous))
        .with_state(Arc::clone(&api));
    let (status, _, _) = response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn fixed_response_supports_existing_custom_http_wrapping() {
    async fn wrapped(
        State(api): State<Arc<Api>>,
        request: EndpointRequest,
    ) -> Result<impl IntoResponse, EndpointError> {
        let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[]).unwrap();
        let context = ResolverContext::empty();
        let response = request.execute(&endpoint, api.as_ref(), &context).await?;
        Ok(([("x-application", "wrapped")], response.into_inner()))
    }
    let app = Router::new()
        .route("/fixed", any(wrapped))
        .layer(Extension(
            RouteOptions::builder()
                .cache_policy(CachePolicy::private(Duration::from_secs(30)))
                .build(),
        ))
        .with_state(Arc::new(Api::default()));
    let (status, headers, body) =
        response(app, Request::get("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-application"], "wrapped");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=30");
    assert!(!headers.contains_key(header::ALLOW));
    assert_eq!(body, json!({"ok":true}));
}
