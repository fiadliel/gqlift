//! Exercise one operation through the public GraphQL, REST and MCP HTTP paths.
use std::sync::Arc;

use axum::{body::to_bytes, http::StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

#[path = "support/graphql_fuzz.rs"]
mod graphql_fuzz;
#[path = "support/mcp_fuzz.rs"]
mod mcp_fuzz;
#[path = "support/rest_fuzz.rs"]
mod rest_fuzz;
#[path = "support/transport.rs"]
mod transport;
#[path = "support/transport_limits.rs"]
mod transport_limits;
use transport::{
    Api,
    Transport::{Graphql, Mcp, Rest},
    app,
};

// Columns are GraphQL, REST and MCP. Ok contains the resolver observation,
// Err the variable that should fail before execution.
async fn check(raw: &str, expected: [Result<&str, &str>; 3]) {
    let api = Arc::new(Api::default());
    let router = app(&api);
    for (transport, expected) in [Graphql, Rest, Mcp].into_iter().zip(expected) {
        let response = router
            .clone()
            .oneshot(transport.request(raw))
            .await
            .unwrap();
        let status = response.status();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let calls = std::mem::take(&mut *api.0.lock().unwrap());
        let context = format!("{transport:?} {raw} -> {status} {body}");
        match expected {
            Ok(value) => {
                assert_eq!(calls, [value], "{context}");
                assert_eq!(status, StatusCode::OK, "{context}");
                let result = json!({"inspect": value});
                match transport {
                    Graphql => assert_eq!(body, json!({"data":result}), "{context}"),
                    Rest => assert_eq!(body, result, "{context}"),
                    Mcp => {
                        assert_eq!(body["result"]["structuredContent"], result, "{context}");
                        assert!(body["result"].get("isError").is_none(), "{context}");
                    }
                }
            }
            Err(field) => {
                assert_eq!(calls.len(), 0, "{context}");
                match transport {
                    Graphql => {
                        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{context}");
                        assert_eq!(
                            body["errors"][0]["extensions"]["inputPath"][0], field,
                            "{context}"
                        );
                    }
                    Rest => {
                        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{context}");
                        assert_eq!(body["errors"][0]["path"][0], "body", "{context}");
                        assert_eq!(body["errors"][0]["path"][1], field, "{context}");
                    }
                    Mcp => {
                        assert_eq!(status, StatusCode::OK, "{context}");
                        assert_eq!(body["result"]["isError"], true, "{context}");
                        let text = body["result"]["content"][0]["text"].as_str().unwrap();
                        let error: Value = serde_json::from_str(text).unwrap();
                        assert_eq!(error["error"], "invalid_input", "{context}");
                        let diagnostic = &error["errors"][0];
                        assert_eq!(diagnostic["extensions"]["inputPath"][0], field, "{context}");
                        assert!(diagnostic["extensions"]["code"].is_string(), "{context}");
                        assert!(diagnostic["message"].is_string(), "{context}");
                    }
                }
            }
        }
    }
}

#[tokio::test]
async fn shared_inputs() {
    for (raw, observed) in [
        ("{}", "[]|0|1|missing"),
        (r#"{"data":null}"#, "[]|0|1|null"),
        (
            r#"{"number":-2147483648,"weight":1.25e-2}"#,
            "[]|-2147483648|0.0125|missing",
        ),
        (
            r#"{"ids":["9007199254740993","18446744073709551615","-9223372036854775808"]}"#,
            r#"["9007199254740993","18446744073709551615","-9223372036854775808"]|0|1|missing"#,
        ),
        (
            r#"{"ids":["\ud83e\udd80","1"],"data":{"list":[null,18446744073709551615]}}"#,
            r#"["🦀","1"]|0|1|{"list":[null,18446744073709551615]}"#,
        ),
        (
            r#"{"number":1,"\u006eumber":2,"data":{"x":1,"\u0078":false}}"#,
            r#"[]|2|1|{"x":false}"#,
        ),
    ] {
        check(raw, [Ok(observed); 3]).await;
    }
}

#[tokio::test]
async fn rejected_before_execution() {
    for (raw, field) in [
        (r#"{"number":2147483648}"#, "number"),
        (r#"{"number":1.00000000000000000001}"#, "number"),
        (r#"{"number":null}"#, "number"),
        (r#"{"ids":["1",null]}"#, "ids"),
        (r#"{"ids":[9007199254740992.0]}"#, "ids"),
        (r#"{"ids":[18446744073709551616]}"#, "ids"),
        (r#"{"weight":1e999}"#, "weight"),
        (r#"{"data":{"n":18446744073709551616}}"#, "data"),
    ] {
        check(raw, [Err(field); 3]).await;
    }
}

#[tokio::test]
async fn endpoint_policy() {
    let singleton = Ok(r#"["7"]|0|1|missing"#);
    check(r#"{"ids":"7"}"#, [singleton, Err("ids"), Err("ids")]).await;
    check(
        r#"{"ids":[9007199254740993,18446744073709551615,-9223372036854775808]}"#,
        [
            Ok(r#"["9007199254740993","18446744073709551615","-9223372036854775808"]|0|1|missing"#),
            Err("ids"),
            Err("ids"),
        ],
    )
    .await;
    check(
        r#"{"extra":true}"#,
        [Ok("[]|0|1|missing"), Err("extra"), Err("extra")],
    )
    .await;
}

#[tokio::test]
async fn rest_distinguishes_empty_non_object_and_malformed_bodies() {
    let api = Arc::new(Api::default());
    let router = app(&api);
    for raw in ["null", "false", "42", "[]", r#""text""#] {
        let response = router.clone().oneshot(Rest.request(raw)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["errors"][0]["path"], json!(["body"]));
    }
    for raw in [" \r\n", r#"{"number":42,}"#, r#"{"number":1}{}"#] {
        let response = router.clone().oneshot(Rest.request(raw)).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    assert!(api.0.lock().unwrap().is_empty());
    let response = router.oneshot(Rest.request("")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(*api.0.lock().unwrap(), ["[]|0|1|missing"]);
}

#[tokio::test]
async fn malformed_documents_fail_before_binding() {
    let api = Arc::new(Api::default());
    let router = app(&api);
    let deep = format!(r#"{{"data":{}0{}}}"#, "[".repeat(128), "]".repeat(128));
    for raw in [
        r#"{"data":"\ud800","data":1}"#,
        r#"{"unused":["\udc00"]}"#,
        r#"{"weight":1e-}"#,
        &deep,
    ] {
        for transport in [Graphql, Rest, Mcp] {
            let response = router
                .clone()
                .oneshot(transport.request(raw))
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::BAD_REQUEST,
                "{transport:?} {raw}"
            );
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            match transport {
                Rest => assert_eq!(body["errors"][0]["code"], "invalid_json"),
                Mcp => assert_eq!(body["error"]["code"], -32700),
                Graphql => assert_eq!(body["errors"][0]["extensions"]["code"], "invalid_request"),
            }
        }
    }
    assert_eq!(api.0.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn private_keys_preserve_json_shape() {
    for (raw, observed) in [
        (
            r#"{"data":{"$serde_json::private::Number":"42"}}"#,
            r#"[]|0|1|{"$serde_json::private::Number":"42"}"#,
        ),
        (
            r#"{"data":{"$serde_json::private::RawValue":"false"}}"#,
            r#"[]|0|1|{"$serde_json::private::RawValue":"false"}"#,
        ),
        (
            r#"{"data":[{"\u0024serde_json::private::Number":"not a number","x":1},{"$serde_json::private::RawValue":null}]}"#,
            r#"[]|0|1|[{"$serde_json::private::Number":"not a number","x":1},{"$serde_json::private::RawValue":null}]"#,
        ),
    ] {
        check(raw, [Ok(observed); 3]).await;
    }
}

#[tokio::test]
async fn private_keys_cannot_supply_an_int() {
    for raw in [
        r#"{"number":{"$serde_json::private::Number":"42"}}"#,
        r#"{"number":{"$serde_json::private::RawValue":"42"}}"#,
    ] {
        check(raw, [Err("number"); 3]).await;
    }
}

#[global_allocator]
static ALLOCATOR: &stats_alloc::StatsAlloc<std::alloc::System> = &stats_alloc::INSTRUMENTED_SYSTEM;

#[tokio::test]
#[ignore = "Run alone because allocation counts are process-wide"]
async fn transport_allocations() {
    let api = Arc::new(Api::default());
    let router = app(&api);
    for (name, raw) in transport::cases() {
        for transport in [Graphql, Rest, Mcp] {
            for i in 0..=1 {
                let request = transport.request(&raw);
                let region = stats_alloc::Region::new(ALLOCATOR);
                let response = router.clone().oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
                let stats = region.change();
                assert!(!body.is_empty());
                assert!(api.0.lock().unwrap().pop().is_some());
                if i == 1 {
                    println!(
                        "{transport:?} {name} alloc={} realloc={} bytes={}",
                        stats.allocations, stats.reallocations, stats.bytes_allocated
                    );
                }
            }
        }
    }
}

#[tokio::test]
#[ignore = "Run alone because allocation counts are process-wide"]
async fn rest_parameter_allocations() {
    let api = Arc::new(Api::default());
    let router = transport::parameters_app(&api);
    for (count, uri) in transport::PARAMETER_CASES {
        for pass in 0..2 {
            let request = transport::parameters_request(uri);
            let region = stats_alloc::Region::new(ALLOCATOR);
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let stats = region.change();
            assert!(!body.is_empty());
            api.0.lock().unwrap().clear();
            if pass == 1 {
                println!("{count} pairs: {stats:?}");
            }
        }
    }
}

// Hold the operation, body and resolver constant while adding the same Axum
// layers as the original EndpointRouter::route_with, one at a time.
#[tokio::test]
#[ignore = "Run alone because allocation counts are process-wide"]
async fn rest_route_allocations() {
    use axum::{Extension, Router, extract::State, routing::post};
    use gqlift::ResolverContext;
    use gqlift_axum::{EndpointRequest, RouteOptions, endpoint_route};
    use gqlift_openapi::{Endpoint, Method};

    let api = Arc::new(Api::default());
    let endpoint = Arc::new(
        Endpoint::<transport::Op>::new("/rest", &[])
            .unwrap()
            .with_method(Method::Post)
            .unwrap(),
    );
    let handler = {
        let endpoint = endpoint.clone();
        move |State(api): State<Arc<Api>>, request: EndpointRequest| {
            let endpoint = endpoint.clone();
            async move {
                request
                    .execute(&endpoint, &*api, &ResolverContext::new((), ()))
                    .await
            }
        }
    };
    let plain = post(handler.clone());
    let method = endpoint_route(Method::Post, handler);
    let registered = method
        .clone()
        .layer::<_, std::convert::Infallible>(Extension(endpoint));
    let options = registered.clone().layer(Extension(RouteOptions::default()));
    let mount = |route| Router::new().route("/rest", route).with_state(api.clone());
    let mut expected = None;
    for (name, router) in [
        ("plain", mount(plain)),
        ("method", mount(method)),
        ("endpoint", mount(registered)),
        ("options", mount(options)),
        ("route_with", app(&api)),
    ] {
        for pass in 0..2 {
            let request = Rest.request(r#"{"number":42}"#);
            let region = stats_alloc::Region::new(ALLOCATOR);
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let stats = region.change();
            assert_eq!(&body, expected.get_or_insert_with(|| body.clone()));
            assert!(api.0.lock().unwrap().pop().is_some());
            if pass == 1 {
                println!(
                    "{name} alloc={} realloc={} bytes={}",
                    stats.allocations, stats.reallocations, stats.bytes_allocated
                );
            }
        }
    }
}
