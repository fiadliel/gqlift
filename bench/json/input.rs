//! Compare parser-only decoding and the complete variable-binding paths.
//! Run with `cargo bench -p gqlift-server --bench json-input --offline`.

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use gqlift::wiring::input::{self, Expr, Scalar, Type, Variable};
use gqlift_server::http::{MediaType, Request, RequestOptions};
use serde::Deserialize;

const VARIABLES: &[Variable] = &[
    Variable {
        name: "ids",
        ty: Type::List(&Type::Scalar(Scalar::Id)),
        default: Expr::Missing,
    },
    Variable {
        name: "prefix",
        ty: Type::Nullable(&Type::Scalar(Scalar::String)),
        default: Expr::Text("Hello, "),
    },
    Variable {
        name: "withNote",
        ty: Type::Scalar(Scalar::Boolean),
        default: Expr::Boolean(false),
    },
];

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TypedRequest {
    query: Option<String>,
    operation_name: Option<String>,
    variables: TypedVariables,
}
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TypedVariables {
    ids: Vec<String>,
    prefix: Option<String>,
    #[serde(default)]
    with_note: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BasicRequest {
    query: Option<String>,
    operation_name: Option<String>,
    variables: serde_json::Value,
}

fn serde_raw_binding(bytes: &[u8]) {
    let request = Request::decode_with_options(
        bytes,
        MediaType::Graphql,
        RequestOptions {
            allow_registered_names: true,
            ..Default::default()
        },
    )
    .unwrap();
    black_box(input::decode_variables(VARIABLES, &request.variables).unwrap());
    black_box(request);
}

fn sonic_typed(bytes: &[u8]) {
    black_box(sonic_rs::from_slice::<TypedRequest>(bytes).unwrap());
}
fn serde_typed(bytes: &[u8]) {
    black_box(serde_json::from_slice::<TypedRequest>(bytes).unwrap());
}
fn serde_binding(bytes: &[u8]) {
    let request: BasicRequest = serde_json::from_slice(bytes).unwrap();
    assert!(request.query.is_some() || request.operation_name.is_some());
    black_box(input::decode_variables(VARIABLES, &request.variables).unwrap());
    black_box(request);
}

fn benchmarks(c: &mut Criterion) {
    let query = "query People($ids: [ID!]!, $prefix: String, $withNote: Boolean! = false) { people(ids: $ids) { id name(prefix: $prefix) note @include(if: $withNote) } }";
    let named = serde_json::json!({"operationName":"People","variables":{"ids":["1"]}}).to_string();
    let typical =
        serde_json::json!({"query":query,"variables":{"ids":["1","2","3","4"],"prefix":"Hi, "}})
            .to_string();
    let escaped =
        serde_json::json!({"query":query,"variables":{"ids":["1","2"],"prefix":"A\n\"B\" 🦀"}})
            .to_string();
    let large = serde_json::json!({"query":query,"variables":{"ids":(0..100).map(|id| id.to_string()).collect::<Vec<_>>(),"prefix":""}}).to_string();
    let unused = serde_json::json!({"query":query,"variables":{"ids":["1"],"unused":(0..100).map(|id| serde_json::json!({"id":id,"name":"unused record"})).collect::<Vec<_>>()}}).to_string();
    for (name, text) in [
        ("named", named),
        ("typical", typical),
        ("escaped", escaped),
        ("100 IDs", large),
        ("unused variable", unused),
    ] {
        let bytes = text.as_bytes();
        assert_eq!(
            sonic_rs::from_slice::<TypedRequest>(bytes).unwrap(),
            serde_json::from_slice::<TypedRequest>(bytes).unwrap()
        );
        let basic: BasicRequest = serde_json::from_slice(bytes).unwrap();
        let raw = Request::decode_with_options(
            bytes,
            MediaType::Graphql,
            RequestOptions {
                allow_registered_names: true,
                ..Default::default()
            },
        )
        .unwrap();
        let expected = format!(
            "{:?}",
            input::decode_variables(VARIABLES, &basic.variables).unwrap()
        );
        assert_eq!(
            format!(
                "{:?}",
                input::decode_variables(VARIABLES, &raw.variables).unwrap()
            ),
            expected
        );
        let mut group = c.benchmark_group(format!("json-input/{name}"));
        group.throughput(Throughput::Bytes(bytes.len() as u64));
        for (phase, implementation, run) in [
            ("typed", "sonic", sonic_typed as fn(&[u8])),
            ("typed", "serde_json", serde_typed),
            ("bind", "serde_json_value", serde_binding),
            ("bind", "serde_json_raw", serde_raw_binding),
        ] {
            group.bench_function(BenchmarkId::new(phase, implementation), |b| {
                b.iter(|| run(black_box(bytes)));
            });
        }
        group.finish();
    }
}

criterion_group!(benches, benchmarks);
criterion_main!(benches);
