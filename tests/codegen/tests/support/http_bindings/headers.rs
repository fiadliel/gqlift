//! Header extraction, documentation, and cache dependencies.

use super::*;

#[tokio::test]
async fn header_binding_drives_axum_openapi_and_vary() {
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
        routing::get,
    };
    use gqlift_axum::EndpointRequest;
    use tower::ServiceExt;

    let endpoint = schema::operations::skip_parent::endpoints::by_header().unwrap();
    let doc = openapi::document("Headers", Method::Get, "ByHeader", &endpoint);
    let route = &doc["paths"]["/by-header"]["get"];
    let parameter = route["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "X-Skip")
        .unwrap();
    assert_eq!(parameter["in"], "header");
    assert_eq!(parameter["style"], "simple");
    assert_eq!(parameter["explode"], false);
    assert_eq!(parameter["required"], true);
    assert_eq!(parameter["schema"]["type"], "boolean");
    assert!(route.get("requestBody").is_none());

    let router = Router::new().route(
        "/by-header",
        get(|request: EndpointRequest| async move {
            let endpoint = schema::operations::skip_parent::endpoints::by_header().unwrap();
            request
                .execute(
                    &endpoint,
                    &Api,
                    &ResolverContext::new(AtomicUsize::new(0), ()),
                )
                .await
        }),
    );
    for (values, expected) in [
        (vec!["true"], Some(json!({}))),
        (vec!["false"], Some(json!({"people":[{"name":"Ada"}]}))),
        (vec![], None),
        (vec!["no"], None),
        (vec!["false", "true"], None),
    ] {
        let mut request = Request::get("/by-header").header("X-Other", "ignored");
        for &value in &values {
            request = request.header("x-sKip", value);
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        if let Some(expected) = expected {
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()["vary"], "x-skip");
            let revalidate = Request::get("/by-header")
                .header("X-Skip", values[0])
                .header("If-None-Match", &response.headers()["etag"])
                .body(Body::empty())
                .unwrap();
            let hit = router.clone().oneshot(revalidate).await.unwrap();
            assert_eq!(hit.status(), 304);
            assert_eq!(hit.headers()["vary"], "x-skip");
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
        } else {
            assert_eq!(response.status(), 422);
        }
    }
}

#[test]
fn header_binding_defaults_diagnostics_and_conflicts() {
    use axum::http::{HeaderMap, HeaderValue};
    type Skip = Endpoint<schema::operations::skip_parent::Op>;
    type People = Endpoint<schema::operations::people::Op>;
    let header = |name| Binding::Header {
        variable: "skip",
        name,
    };
    for name in [
        "bad name",
        "*",
        "Accept",
        "Cookie",
        "AUTHORIZATION",
        "Content-Type",
        "Content-Length",
    ] {
        assert!(Skip::new("/", &[header(name)]).is_err());
    }
    assert!(
        Skip::new("/", &[header("If-None-Match")])
            .unwrap()
            .with_method(Method::Get)
            .unwrap()
            .with_conditional_get()
            .validate_http()
            .is_err()
    );
    assert!(
        Skip::new("/", &[header("X-Skip")])
            .unwrap()
            .with_request_headers(serde_json::Map::from_iter([(
                "x-skip".into(),
                json!({"schema":{"type":"boolean"}})
            )]))
            .is_err()
    );
    let limit = Binding::Header {
        variable: "limit",
        name: "X-Limit",
    };
    assert!(
        People::new(
            "/",
            &[
                limit,
                Binding::Header {
                    variable: "details",
                    name: "x-limit"
                }
            ]
        )
        .is_err()
    );
    let endpoint = People::new("/", &[limit]).unwrap();
    endpoint.bind(&[], &[], None).unwrap().decode().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("X-Limit", HeaderValue::from_bytes(&[0xff]).unwrap());
    let error = endpoint
        .bind_with_headers(&[], &[], Some(&headers), None)
        .err()
        .unwrap();
    let diagnostic = endpoint.input_diagnostic(&error);
    assert_eq!(diagnostic.code, "input_type");
    assert_eq!(json!(diagnostic.path), json!(["header", "X-Limit"]));
}

#[test]
fn header_binding_preserves_path_inference_and_direct_vary() {
    use axum::http::HeaderMap;
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    for name in ["id", "ID"] {
        let endpoint = Endpoint::<schema::operations::transport::Op>::new(
            "/people/{id}",
            &[
                Binding::Header {
                    variable: "score",
                    name,
                },
                Binding::Query {
                    variable: "limit",
                    name: "limit",
                },
            ],
        )
        .unwrap()
        .project("chosen")
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("id", "7".parse().unwrap());
        let mut bytes = Vec::new();
        let output = block_on(
            endpoint
                .run_into(&Api, &context, &mut bytes)
                .path(&[("id", "007")])
                .query(&[("limit", "3")])
                .headers(&headers)
                .body(&json!({"flag":false}))
                .call(),
        )
        .unwrap();
        assert_eq!(bytes, br#"["007"]"#);
        assert_eq!(
            output.vary.iter().collect::<Vec<_>>(),
            ["accept-language", "id"]
        );
        headers.insert("id", "11".parse().unwrap());
        assert!(
            endpoint
                .bind_with_headers(&[("id", "007")], &[], Some(&headers), None)
                .unwrap()
                .decode()
                .is_err()
        );
    }
}

#[test]
fn header_binding_conditional_get_merges_execution_and_response_dependencies() {
    use axum::http::HeaderMap;
    let endpoint = Endpoint::<schema::operations::find::Op>::new(
        "/find",
        &[Binding::Header {
            variable: "state",
            name: "X-State",
        }],
    )
    .unwrap()
    .with_method(Method::Get)
    .unwrap()
    .with_vary(&["X-STATE", "X-Tenant"])
    .unwrap()
    .with_conditional_get();
    let context = ResolverContext::new(AtomicUsize::new(0), ());
    let mut headers = HeaderMap::new();
    for state in [None, Some("ACTIVE")] {
        if let Some(value) = state {
            headers.insert("x-state", value.parse().unwrap());
        }
        let output = block_on(endpoint.run(&Api, &context).headers(&headers).call()).unwrap();
        assert_eq!(
            output.vary.iter().collect::<Vec<_>>(),
            ["x-missing", "x-state"]
        );
        assert_eq!(
            endpoint
                .representation_vary(&output.vary)
                .iter()
                .collect::<Vec<_>>(),
            ["x-missing", "x-state", "x-tenant"]
        );
        let first = endpoint.respond(output.clone()).call().unwrap();
        assert_eq!(first.headers()["vary"], "x-missing, x-state, x-tenant");
        headers.insert("if-none-match", first.headers()["etag"].clone());
        let hit = endpoint
            .respond(output)
            .request_headers(&headers)
            .call()
            .unwrap();
        assert_eq!(hit.status(), 304);
        assert_eq!(hit.headers()["vary"], first.headers()["vary"]);
    }
    headers.insert("x-state", "UNKNOWN".parse().unwrap());
    assert!(
        endpoint
            .bind_with_headers(&[], &[], Some(&headers), None)
            .unwrap()
            .decode()
            .is_err()
    );
}

#[test]
fn header_binding_invalid_text_respects_unknown_fields_and_declaration_order() {
    use axum::http::{HeaderMap, HeaderValue};
    let endpoint = Endpoint::<schema::operations::transport::Op>::new(
        "/people/{id}",
        &[
            Binding::Header {
                variable: "score",
                name: "X-Score",
            },
            Binding::Query {
                variable: "limit",
                name: "limit",
            },
        ],
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-score",
        HeaderValue::from_bytes("café".as_bytes()).unwrap(),
    );
    let error = |query: &[(&str, &str)], body: &Value| {
        endpoint
            .bind_with_headers(&[("id", "7")], query, Some(&headers), Some(body))
            .err()
            .unwrap()
    };
    let duplicate = [("limit", "1"), ("limit", "2")];
    diagnostic(
        &error(&duplicate, &json!({"extra":1})),
        "input_unknown_parameter",
        &json!(["body", "extra"]),
    );
    diagnostic(
        &error(&duplicate, &json!({})),
        "input_duplicate_parameter",
        &json!(["limit"]),
    );
    diagnostic(&error(&[], &json!({})), "input_type", &json!(["score"]));
}
