//! Shared request context, limits, and cancellation.

use super::*;

#[tokio::test]
async fn shared_handler_uses_injected_context_for_queries_and_mutations() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, EndpointMetadata, Method};
    #[derive(Clone)]
    struct Application {
        api: Arc<Api>,
        contexts: Arc<AtomicUsize>,
    }
    #[derive(Clone)]
    struct Identity;
    let state = Application {
        api: Arc::new(Api::default()),
        contexts: Arc::default(),
    };
    let handler = EndpointHandler::new(
        |app: &Application| app.api.as_ref(),
        |app: &Application, parts: &axum::http::request::Parts| {
            if parts.extensions.get::<Identity>().is_none() {
                return Err(StatusCode::UNAUTHORIZED);
            }
            app.contexts.fetch_add(1, Ordering::Relaxed);
            Ok(ResolverContext::<(), ()>::default())
        },
    );
    let mut routes: EndpointRouter<Application> = EndpointRouter::builder()
        .document(Document::new("Shared", "1"))
        .options(
            RouteOptions::builder()
                .limits(ExecutionLimits::builder().max_list_items(1).build())
                .build(),
        )
        .build()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<false>>::new("/read", &[])
                .unwrap()
                .with_method(Method::Get)
                .unwrap(),
            &handler,
        )
        .id("Read")
        .metadata(EndpointMetadata {
            responses: serde_json::Map::from_iter([(
                "401".into(),
                json!({"description":"Identity missing"}),
            )]),
            ..Default::default()
        })
        .call()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<true>>::new("/write", &[])
                .unwrap()
                .with_method(Method::Patch)
                .unwrap(),
            &handler,
        )
        .id("Write")
        .call()
        .unwrap();
    let app = routes.into_router().unwrap().with_state(state.clone());
    let (status, headers, body) = response(
        app.clone(),
        Request::get("/read").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!headers.contains_key(header::CONTENT_TYPE));
    assert_eq!(body, Value::Null);
    assert_eq!(state.api.calls.load(Ordering::Relaxed), 0);
    assert_eq!(state.contexts.load(Ordering::Relaxed), 0);
    for (method, path) in [("GET", "/read"), ("PATCH", "/write"), ("GET", "/read")] {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(Identity);
        let (status, _, body) = response(app.clone(), request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok":true}));
    }
    assert_eq!(state.api.calls.load(Ordering::Relaxed), 3);
    let (_, headers, _) = response(
        app.clone(),
        Request::post("/write").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(headers[header::ALLOW], "PATCH");
    assert_eq!(state.contexts.load(Ordering::Relaxed), 3);
    let (_, _, document) = response(
        app,
        Request::get("/openapi.json").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(
        document["paths"]["/read"]["get"]["responses"]["401"]["description"],
        "Identity missing"
    );
}

#[tokio::test]
async fn shared_context_can_explicitly_return_policy_formatted_problems() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("identity_missing", problem(StatusCode::UNAUTHORIZED))
        .build()
        .unwrap();
    let options = RouteOptions::builder()
        .endpoint_errors(policy.clone())
        .build();
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        move |_: &Arc<Api>, _: &axum::http::request::Parts| {
            Err::<ResolverContext, _>(policy.error(EndpointErrorKind::Execution(
                ExecutionError::Request {
                    source: gqlift::ResolverError::from_code("identity_missing"),
                },
            )))
        },
    );
    let mut routes: EndpointRouter<Arc<Api>> = EndpointRouter::builder()
        .document(Document::new("Context rejection", "1"))
        .options(options)
        .build()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<false>>::new("/read", &[])
                .unwrap()
                .with_method(Method::Get)
                .unwrap(),
            &handler,
        )
        .call()
        .unwrap();
    let api = Arc::new(Api::default());
    let (status, headers, body) = response(
        routes.into_router().unwrap().with_state(Arc::clone(&api)),
        Request::get("/read").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body["status"], 401);
    assert_eq!(body["errors"][0]["code"], "identity_missing");
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test(start_paused = true)]
async fn shared_handler_preserves_execution_timeouts() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};
    let api = Arc::new(Api {
        pending: true,
        ..Default::default()
    });
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_: &Arc<Api>, _: &axum::http::request::Parts| {
            Ok::<_, std::convert::Infallible>(ResolverContext::<(), ()>::default())
        },
    );
    let mut routes: EndpointRouter<Arc<Api>> = EndpointRouter::builder()
        .document(Document::new("Timeout", "1"))
        .options(
            RouteOptions::builder()
                .timeout(Duration::from_secs(1))
                .build(),
        )
        .build()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<true>>::new("/write", &[])
                .unwrap()
                .with_responses(vec![gqlift_openapi::Response::json(202)])
                .unwrap(),
            &handler,
        )
        .method(Method::Patch)
        .call()
        .unwrap();
    let app = routes.into_router().unwrap().with_state(Arc::clone(&api));
    let (status, headers, _) =
        response(app, Request::patch("/write").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(api.calls.load(Ordering::Relaxed), 1);
    assert_eq!(api.dropped.load(Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn route_options_apply_fresh_limits_and_cancel_on_timeout() {
    let app = Router::new()
        .route("/fixed", post(execute::<false>))
        .with_state(Arc::new(Api::default()));
    let options = RouteOptions::builder()
        .limits(ExecutionLimits::builder().max_list_items(1).build())
        .build();
    for _ in 0..2 {
        let (status, _, _) = response(
            app.clone().layer(Extension(options.clone())),
            Request::post("/fixed").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let options = RouteOptions::builder()
        .limits(ExecutionLimits::builder().max_list_items(0).build())
        .build();
    let (status, headers, _) = response(
        app.layer(Extension(options)),
        Request::post("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");

    let api = Arc::new(Api {
        pending: true,
        ..Api::default()
    });
    let app = Router::new()
        .route("/fixed", post(execute::<false>))
        .with_state(Arc::clone(&api))
        .layer(Extension(
            RouteOptions::builder()
                .timeout(Duration::from_secs(1))
                .build(),
        ));
    let (status, headers, _) =
        response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(api.dropped.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn explicit_budget_overrides_limits_and_head_preserves_headers() {
    async fn explicit(
        State(state): State<Arc<(Api, ExecutionBudget)>>,
        request: EndpointRequest,
    ) -> Result<EndpointResponse, EndpointError> {
        let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[]).unwrap();
        let context: ResolverContext = ResolverContext::default();
        request
            .execute(&endpoint, &state.0, context.with_budget(&state.1))
            .await
    }
    let state = Arc::new((
        Api::default(),
        ExecutionBudget::new(ExecutionLimits::builder().max_list_items(1).build()),
    ));
    let app = Router::new()
        .route("/fixed", any(explicit))
        .with_state(Arc::clone(&state))
        .layer(Extension(
            RouteOptions::builder()
                .limits(ExecutionLimits::builder().max_list_items(0).build())
                .build(),
        ));
    let result = app
        .clone()
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    assert_eq!(
        result.headers()[header::CACHE_CONTROL],
        "public, max-age=60"
    );
    assert!(
        to_bytes(result.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(state.1.stats().list_items, 1);
    let (status, _, _) = response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}
