//! Time the transport allocation workloads with the normal allocator.
use std::sync::Arc;

use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode},
};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use serde_json::Value;
use tower::ServiceExt;

#[path = "../../tests/codegen/tests/support/transport.rs"]
mod transport;
use transport::{
    Api,
    Transport::{Graphql, Mcp, Rest},
    app,
};

async fn send(router: &Router, request: Request<Body>) -> (StatusCode, Bytes) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, bytes)
}

fn measure(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let api = Arc::new(Api::default());
    let router = app(&api);
    let ids = transport::string_ids();
    let extra = [
        (
            "four",
            r#"{"number":42,"ids":["x","y"],"data":{"x":"ok"},"weight":1.5}"#.to_owned(),
        ),
        (
            "mixed",
            format!(r#"{{"number":42,"weight":1.5,"data":null,"ids":[{ids}]}}"#),
        ),
        (
            "escaped",
            format!(r#"{{"ids":[{}]}}"#, ids.replace("id-", r"id\u002d")),
        ),
    ];
    for (name, raw) in transport::cases().into_iter().chain(extra) {
        let mut group = c.benchmark_group(format!("transport/{name}"));
        let mut expected = None;
        for transport in [Graphql, Rest, Mcp] {
            let (status, bytes) = runtime.block_on(send(&router, transport.request(&raw)));
            assert_eq!(status, StatusCode::OK, "{transport:?} {bytes:?}");
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let result = match transport {
                Graphql => &body["data"],
                Rest => &body,
                Mcp => &body["result"]["structuredContent"],
            };
            let observed = api.0.lock().unwrap().pop().unwrap();
            assert_eq!(result["inspect"], observed);
            assert_eq!(&observed, expected.get_or_insert_with(|| observed.clone()));
            group.bench_function(format!("{transport:?}"), |b| {
                b.iter_batched(
                    || {
                        api.0.lock().unwrap().clear();
                        transport.request(&raw)
                    },
                    |request| runtime.block_on(send(&router, request)),
                    BatchSize::PerIteration,
                );
            });
            api.0.lock().unwrap().clear();
        }
        group.finish();
    }
}

mod mcp_width;
mod rest_scaling;
mod rest_width;
criterion_group!(
    benches,
    measure,
    parameters,
    rest_scaling::measure,
    rest_width::measure,
    mcp_width::measure
);
criterion_main!(benches);

fn parameters(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let api = Arc::new(Api::default());
    let router = transport::parameters_app(&api);
    for (count, uri) in transport::PARAMETER_CASES {
        let (status, body) = runtime.block_on(send(&router, transport::parameters_request(uri)));
        assert_eq!(status, StatusCode::OK, "{body:?}");
        c.bench_function(&format!("rest-parameters/{count}"), |b| {
            b.iter_batched(
                || {
                    api.0.lock().unwrap().clear();
                    transport::parameters_request(uri)
                },
                |request| runtime.block_on(send(&router, request)),
                BatchSize::PerIteration,
            );
        });
    }
}
