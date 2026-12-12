//! Exercise the same generated resolver through each transport's route policy.
use super::transport::{
    Api,
    Transport::{self, Graphql, Mcp, Rest},
    app_with_options,
};
use axum::{
    body::to_bytes,
    http::{StatusCode, header},
};
use gqlift::execution::ExecutionLimits;
use gqlift_axum::RouteOptions;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

const RAW: &str = r#"{"ids":["a\"\\b\n🦀"],"number":42}"#;

async fn send(
    transport: Transport,
    limits: ExecutionLimits,
    expected_calls: usize,
) -> (StatusCode, Value, usize) {
    let api = Arc::new(Api::default());
    let router = app_with_options(&api, Some(RouteOptions::builder().limits(limits).build()));
    let response = router.oneshot(transport.request(RAW)).await.unwrap();
    let status = response.status();
    let cache = response.headers().get(header::CACHE_CONTROL).cloned();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        api.0.lock().unwrap().len(),
        expected_calls,
        "{transport:?} {body}"
    );
    if !status.is_success() || body.get("errors").is_some() || body["result"]["isError"] == true {
        assert_eq!(cache.unwrap(), "no-store");
    }
    (status, body, bytes.len())
}

fn check_limit(transport: Transport, status: StatusCode, body: &Value, resource: &str) {
    match transport {
        Graphql => {
            assert_eq!(status.as_u16(), 294);
            assert!(body["data"].is_null());
            assert_eq!(body["errors"][0]["extensions"]["resource"], resource);
        }
        Rest => {
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert!(body.get("inspect").is_none());
        }
        Mcp => {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(body["id"], 1);
            let result = &body["result"];
            assert_eq!(result["isError"], true, "{body}");
            assert!(result.get("structuredContent").is_none());
            let error: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(error["errors"][0]["extensions"]["resource"], resource);
        }
    }
}

#[tokio::test]
async fn response_budget_includes_the_encoded_result() {
    for transport in [Graphql, Rest, Mcp] {
        let baseline = send(transport, ExecutionLimits::default(), 1).await;
        assert_eq!(baseline.0, StatusCode::OK);
        let limit = |n| ExecutionLimits::builder().max_response_bytes(n).build();
        assert_eq!(send(transport, limit(baseline.2), 1).await, baseline);
        for size in [baseline.2 - 1, 0] {
            let (status, body, _) = send(transport, limit(size), 1).await;
            check_limit(transport, status, &body, "response_bytes");
        }
    }
}

#[tokio::test]
async fn zero_calls_stops_before_entering_resolver() {
    for transport in [Graphql, Rest, Mcp] {
        let limits = ExecutionLimits::builder().max_resolver_calls(0).build();
        let (status, body, _) = send(transport, limits, 0).await;
        check_limit(transport, status, &body, "resolver_calls");
    }
}
