//! Compare registered and interpreted GraphQL with REST and MCP on identical wire inputs.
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

// Success records the resolver observation. Failure records the complete input path.
type Expected<'a> = Result<&'a str, &'a Value>;

// Run both plans explicitly so a change to HTTP dispatch cannot hide a divergence.
async fn check_graphql(raw: &str, expected: Expected<'_>) {
    use gqlift::{ResolverContext, schema::Executable};
    use transport::schema;

    static PLAN: std::sync::LazyLock<gqlift::dynamic::Plan> = std::sync::LazyLock::new(|| {
        gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA)
            .unwrap()
            .prepare(
                include_str!("../transport-input-operations.graphql"),
                Some("Inspect"),
            )
            .unwrap()
    });

    let variables = gqlift_server::JsonVariables::parse(raw).unwrap();
    let mut registered_error = None;
    for dynamic in [false, true] {
        let api = Api::default();
        let context = ResolverContext::borrowed(&(), &());
        let mut output = Vec::new();
        let result = if dynamic {
            schema::Definition::run_dynamic_into(&api, context, &PLAN, &variables, &mut output)
                .await
        } else {
            schema::Definition::run_registered_into(
                schema::registered::Operation::by_name("Inspect").unwrap(),
                &api,
                context,
                &variables,
                &mut output,
            )
            .await
        };
        let calls = api.0.into_inner().unwrap();
        let case = format!("dynamic={dynamic} {raw}");
        match expected {
            Ok(value) => {
                result.unwrap();
                assert_eq!(calls, [value], "{case}");
                assert_eq!(
                    serde_json::from_slice::<Value>(&output).unwrap(),
                    json!({"data":{"inspect":value}}),
                    "{case}"
                );
            }
            Err(path) => {
                let Err(gqlift::operation::Error::Input { source }) = result else {
                    panic!("expected input rejection for {case}");
                };
                assert!(calls.is_empty() && output.is_empty(), "{case}");
                assert_eq!(&json!(source.path()), path, "{case}");
                if dynamic {
                    assert_eq!(registered_error, Some(source.code()), "{case}");
                } else {
                    registered_error = Some(source.code());
                }
            }
        }
    }
}

async fn check(raw: &str, graphql: Expected<'_>, endpoint: Expected<'_>) {
    check_graphql(raw, graphql).await;
    let api = Arc::new(Api::default());
    let router = app(&api);
    for (transport, expected) in [(Graphql, graphql), (Rest, endpoint), (Mcp, endpoint)] {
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
            Err(path) => {
                assert_eq!(calls.len(), 0, "{context}");
                match transport {
                    Graphql => {
                        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{context}");
                        assert_eq!(
                            &body["errors"][0]["extensions"]["inputPath"], path,
                            "{context}"
                        );
                    }
                    Rest => {
                        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{context}");
                        let mut external = path.as_array().unwrap().clone();
                        external.insert(0, json!("body"));
                        assert_eq!(body["errors"][0]["path"], json!(external), "{context}");
                    }
                    Mcp => {
                        assert_eq!(status, StatusCode::OK, "{context}");
                        assert_eq!(body["result"]["isError"], true, "{context}");
                        let text = body["result"]["content"][0]["text"].as_str().unwrap();
                        let error: Value = serde_json::from_str(text).unwrap();
                        assert_eq!(error["error"], "invalid_input", "{context}");
                        let diagnostic = &error["errors"][0];
                        assert_eq!(&diagnostic["extensions"]["inputPath"], path, "{context}");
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
        check(raw, Ok(observed), Ok(observed)).await;
    }
}

#[tokio::test]
async fn rejected_before_execution() {
    for (raw, path) in [
        (r#"{"number":2147483648}"#, json!(["number"])),
        (r#"{"number":1.00000000000000000001}"#, json!(["number"])),
        (r#"{"number":null}"#, json!(["number"])),
        (r#"{"ids":["1",null]}"#, json!(["ids", 1])),
        (r#"{"ids":[9007199254740992.0]}"#, json!(["ids", 0])),
        (r#"{"ids":[18446744073709551616]}"#, json!(["ids", 0])),
        (r#"{"weight":1e999}"#, json!(["weight"])),
        (
            r#"{"data":{"n":18446744073709551616}}"#,
            json!(["data", "n"]),
        ),
        (
            r#"{"data":{"rows":[{},{"id":18446744073709551616}]}}"#,
            json!(["data", "rows", 1, "id"]),
        ),
        (
            r#"{"ids":["ok",1.00000000000000000001]}"#,
            json!(["ids", 1]),
        ),
    ] {
        check(raw, Err(&path), Err(&path)).await;
    }
}

#[tokio::test]
async fn endpoint_policy() {
    check(
        r#"{"ids":"7"}"#,
        Ok(r#"["7"]|0|1|missing"#),
        Err(&json!(["ids"])),
    )
    .await;
    check(
        r#"{"ids":[9007199254740993,18446744073709551615,-9223372036854775808]}"#,
        Ok(r#"["9007199254740993","18446744073709551615","-9223372036854775808"]|0|1|missing"#),
        Err(&json!(["ids", 0])),
    )
    .await;
    check(
        r#"{"extra":true}"#,
        Ok("[]|0|1|missing"),
        Err(&json!(["extra"])),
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
            r#"{"data":{"\u0024serde_json::private::RawValue":null,"x":1}}"#,
            r#"[]|0|1|{"$serde_json::private::RawValue":null,"x":1}"#,
        ),
        (
            r#"{"data":[{"\u0024serde_json::private::Number":"not a number","x":1},{"$serde_json::private::RawValue":null}]}"#,
            r#"[]|0|1|[{"$serde_json::private::Number":"not a number","x":1},{"$serde_json::private::RawValue":null}]"#,
        ),
    ] {
        check(raw, Ok(observed), Ok(observed)).await;
    }
}

#[tokio::test]
async fn private_keys_cannot_supply_an_int() {
    for raw in [
        r#"{"number":{"$serde_json::private::Number":"42"}}"#,
        r#"{"number":{"$serde_json::private::RawValue":"42"}}"#,
    ] {
        let path = json!(["number"]);
        check(raw, Err(&path), Err(&path)).await;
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
                    .execute(&endpoint, &*api, &ResolverContext::empty())
                    .await
            }
        }
    };
    let plain = post(handler.clone());
    let method = endpoint_route(Method::Post, handler);
    let registered = method.clone().layer::<_, !>(Extension(endpoint));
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
