//! Cache policy, conditional requests, and validators.

use super::*;

#[tokio::test]
async fn conditional_get_and_head_preserve_validators_vary_and_cache_constraints() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_: &Arc<Api>, _: &axum::http::request::Parts| {
            Ok::<_, std::convert::Infallible>(ResolverContext::<(), ()>::default())
        },
    );
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Conditional", "1"))
        .build()
        .unwrap();
    let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[])
        .unwrap()
        .with_method(Method::Get)
        .unwrap()
        .with_vary(&["Accept-Language"])
        .unwrap()
        .with_conditional_get();
    routes.route_with(endpoint, &handler).call().unwrap();
    let mut vary = gqlift::Vary::new();
    vary.insert("X-Tenant").unwrap();
    let api = Arc::new(Api {
        vary,
        ..Api::default()
    });
    let app = routes.into_router().unwrap().with_state(Arc::clone(&api));
    let (status, first, body) = response(
        app.clone(),
        Request::get("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true}));
    assert_eq!(first[header::CACHE_CONTROL], "public, max-age=60");
    let etag = first[header::ETAG].to_str().unwrap();
    assert!(etag.starts_with("W/\""));
    for (condition, status) in [
        (etag.to_owned(), 304),
        (etag[2..].to_owned(), 304),
        (format!("\"other\", {etag}"), 304),
        ("*".into(), 304),
        ("\"other\"".into(), 200),
        (format!("{etag}, *"), 200),
    ] {
        for method in ["GET", "HEAD"] {
            let (actual, headers, body) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed")
                    .header(header::IF_NONE_MATCH, &condition)
                    .header(header::AUTHORIZATION, "Bearer tenant")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(actual.as_u16(), status, "{method} {condition}");
            assert_eq!(headers[header::ETAG], etag);
            assert_eq!(headers[header::VARY], "accept-language, x-tenant");
            assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=60");
            if status == 304 {
                assert!(body.is_null());
                assert!(!headers.contains_key(header::CONTENT_TYPE));
                assert!(!headers.contains_key(header::CONTENT_LENGTH));
            } else if method == "HEAD" {
                assert!(body.is_null());
                assert_eq!(
                    headers[header::CONTENT_LENGTH],
                    first[header::CONTENT_LENGTH]
                );
            } else {
                assert_eq!(body, json!({"ok":true}));
            }
        }
    }
    // A failed extraction is never replaced by a cache hit.
    let (status, headers, _) = response(
        app,
        Request::get("/fixed")
            .header(header::IF_NONE_MATCH, "*")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(!headers.contains_key(header::ETAG));
    assert_eq!(api.calls.load(Ordering::Relaxed), 13);
}

#[tokio::test]
async fn success_status_preserves_native_and_wrapped_query_cache_constraints() {
    async fn wrapped(
        State(api): State<Arc<Api>>,
        Extension(endpoint): Extension<Arc<Endpoint<Fixed<false>>>>,
        request: EndpointRequest,
    ) -> Result<impl IntoResponse, EndpointError> {
        let context = ResolverContext::<(), ()>::default();
        let response = request.execute(&endpoint, api.as_ref(), &context).await?;
        assert_eq!(
            response.status(),
            StatusCode::from_u16(endpoint.responses()[0].status).unwrap()
        );
        assert_eq!(
            serde_json::from_slice::<Value>(response.body()).unwrap(),
            json!({"ok":true})
        );
        let output = response.into_output();
        assert_eq!(
            output.cache_policy(),
            CachePolicy::private(Duration::from_secs(60))
        );
        let (status, headers, body, policy) = output.into_parts();
        assert_eq!(policy, CachePolicy::private(Duration::from_secs(60)));
        Ok((status, headers, Body::from(body)))
    }
    for native in [true, false] {
        let mut routes = gqlift_axum::EndpointRouter::builder()
            .document(gqlift_openapi::Document::new("Cache", "1"))
            .options(
                RouteOptions::builder()
                    .cache_policy(CachePolicy::PrivateOnly)
                    .build(),
            )
            .build()
            .unwrap();
        let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[])
            .unwrap()
            .with_method(gqlift_openapi::Method::Get)
            .unwrap()
            .with_responses(vec![gqlift_openapi::Response::json(203)])
            .unwrap();
        if native {
            let handler = gqlift_axum::EndpointHandler::new(
                |api: &Arc<Api>| api.as_ref(),
                |_: &Arc<Api>, _: &axum::http::request::Parts| {
                    Ok::<_, std::convert::Infallible>(ResolverContext::<(), ()>::default())
                },
            );
            routes.route_with(endpoint, &handler).call().unwrap();
        } else {
            routes.route(endpoint, wrapped).call().unwrap();
        }
        let app = routes
            .into_router()
            .unwrap()
            .with_state(Arc::new(Api::default()));
        for method in [axum::http::Method::GET, axum::http::Method::HEAD] {
            let (status, headers, _) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::NON_AUTHORITATIVE_INFORMATION);
            assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=60");
        }
    }
}

#[tokio::test]
async fn fixed_endpoints_use_the_private_cache_predicate() {
    #[derive(Clone)]
    struct VerifiedClaims;

    let options = RouteOptions::default().with_private_cache_when(Some(|parts| {
        parts.extensions.get::<VerifiedClaims>().is_some()
    }));
    let app = Router::new()
        .route("/fixed", any(execute::<false>))
        .with_state(Arc::new(Api::default()));
    for (claims, options, expected) in [
        (false, options.clone(), "public, max-age=60"),
        (true, options.clone(), "private, max-age=60"),
        (
            false,
            options.with_private_cache_when(None),
            "private, max-age=60",
        ),
    ] {
        let mut request = Request::get("/fixed").header(header::COOKIE, "theme=dark");
        if claims {
            request = request.extension(VerifiedClaims);
        }
        let (status, headers, _) = response(
            app.clone().layer(Extension(options)),
            request.body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], expected);
    }
}

#[tokio::test]
async fn execution_defaults_join_cache_policy_and_reject_get_mutations() {
    let api = Arc::new(Api::default());
    let app = Router::new()
        .route("/fixed", any(execute::<false>))
        .with_state(Arc::clone(&api));
    for credential in [
        None,
        Some((header::AUTHORIZATION, "Bearer private")),
        Some((header::COOKIE, "session=abc")),
    ] {
        let request = Request::get("/fixed");
        let request = if let Some((name, value)) = &credential {
            request.header(name, *value)
        } else {
            request
        };
        let (status, headers, body) =
            response(app.clone(), request.body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers[header::CACHE_CONTROL],
            if credential.is_some() {
                "private, max-age=60"
            } else {
                "public, max-age=60"
            }
        );
        assert_eq!(body, json!({"ok":true}));
    }
    let (status, headers, _) = response(
        app.clone(),
        Request::put("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers[header::ALLOW], "GET, HEAD, POST");
    let floor = RouteOptions::builder()
        .cache_policy(CachePolicy::NoStore)
        .build();
    let (_, headers, _) = response(
        app.clone().layer(Extension(floor)),
        Request::get("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let before = api.calls.load(Ordering::Relaxed);
    let (status, _, _) = response(
        app,
        Request::get("/fixed?unknown=value")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(api.calls.load(Ordering::Relaxed), before);

    let app = Router::new()
        .route("/fixed", any(execute::<true>))
        .with_state(Arc::clone(&api));
    let (status, headers, _) = response(
        app.clone(),
        Request::get("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers[header::ALLOW], "POST");
    assert_eq!(api.calls.load(Ordering::Relaxed), before);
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
        assert_eq!(headers[header::ALLOW], "POST");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body["status"], 405);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), before);
    let (status, headers, body) =
        response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body, json!({"ok":true}));
    assert_eq!(api.calls.load(Ordering::Relaxed), before + 1);
}
