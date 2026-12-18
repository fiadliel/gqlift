//! Separate REST indexing costs from resolver and response work.
use std::{hint::black_box, sync::Arc};

use axum::{body::Bytes, http::StatusCode};
use criterion::{BatchSize, Criterion};
use gqlift_server::{IndexedJson, JsonVariables, validate_json};

use super::{
    send,
    transport::{Api, Transport::Rest, app},
};

fn cases() -> Vec<(String, String)> {
    let mut cases = Vec::new();
    // The root and list already account for two opening delimiters.
    for count in [125, 126, 200, 1000, 10000] {
        let rows = vec![r#"{"id":"12345","active":true}"#; count].join(",");
        cases.push((format!("rows-{count}"), format!(r#"{{"data":[{rows}]}}"#)));
    }
    // Same byte length and shape on both sides of the threshold. Only
    // characters inside string tokens change.
    for count in [125, 126] {
        let ids = (0..4096)
            .map(|i| {
                if i < count {
                    r#""[12345""#
                } else {
                    r#""a12345""#
                }
            })
            .collect::<Vec<_>>()
            .join(",");
        cases.push((format!("ids-{count}"), format!(r#"{{"ids":[{ids}]}}"#)));
    }
    for count in [126, 127] {
        let text = "[".repeat(count) + &"a".repeat(256 * 1024 - count);
        cases.push((format!("text-{count}"), format!(r#"{{"data":"{text}"}}"#)));
    }
    cases
}

pub(super) fn measure(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let api = Arc::new(Api::default());
    let router = app(&api);
    for (name, raw) in cases() {
        let mut group = c.benchmark_group(format!("rest-scale/{name}"));
        let (status, response) = runtime.block_on(send(&router, Rest.request(&raw)));
        assert_eq!(status, StatusCode::OK, "{name}");
        let result: serde_json::Value = serde_json::from_slice(&response).unwrap();
        let observed = api.0.lock().unwrap().pop().unwrap();
        assert_eq!(result["inspect"], observed);
        let bytes = Bytes::copy_from_slice(raw.as_bytes());
        group.bench_function("previous", |b| {
            b.iter(|| {
                let input = black_box(&bytes);
                validate_json(input).unwrap();
                JsonVariables::parse(std::str::from_utf8(input).unwrap()).unwrap()
            });
        });
        group.bench_function("index", |b| {
            b.iter(|| IndexedJson::parse(black_box(bytes.clone())).unwrap());
        });
        group.bench_function("request", |b| {
            b.iter_batched(
                || {
                    api.0.lock().unwrap().clear();
                    Rest.request(&raw)
                },
                |request| runtime.block_on(send(&router, request)),
                BatchSize::PerIteration,
            );
        });
        group.finish();
    }
}
