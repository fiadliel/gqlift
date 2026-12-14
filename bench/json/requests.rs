//! Registered GraphQL POST through Axum, including response body collection.
use std::{hint::black_box, sync::Arc};

use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{Request, StatusCode},
    routing::post,
};
use criterion::{Criterion, criterion_group, criterion_main};
use gqlift::{ResolverContext, operation::Registered};
use gqlift_axum::GraphqlRequest;
use gqlift_server::Resolver;
use tower::ServiceExt;

mod schema {
    gqlift::include_schema!("json-requests.rs");
}

struct Api;
impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}

impl schema::objects::query::Resolvers for Api {
    #[expect(
        clippy::unused_async_trait_impl,
        reason = "Exercise the generated async resolver path."
    )]
    async fn resolve_count(
        &self,
        cx: schema::objects::query::context::Count<'_, Self>,
    ) -> gqlift::Result<i32> {
        let args = black_box(cx.args);
        let count = args.ids.len() + args.rows.len() + args.labels.len() + args.numbers.len();
        Ok(i32::try_from(count).unwrap())
    }
}

fn router() -> Router {
    let resolver = Arc::new(Resolver::<schema::Definition>::builder().build().unwrap());
    Router::new().route(
        "/graphql",
        post(move |request: GraphqlRequest| {
            let resolver = resolver.clone();
            async move {
                request
                    .execute(&resolver, &Api, &ResolverContext::new((), ()))
                    .await
            }
        }),
    )
}

async fn send(app: &Router, body: &Bytes) -> (StatusCode, Bytes) {
    let request = Request::post("/graphql")
        .header("content-type", "application/json")
        .body(Body::from(body.clone()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    (
        response.status(),
        to_bytes(response.into_body(), usize::MAX).await.unwrap(),
    )
}

fn measure(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let app = router();
    let document = schema::registered::Operation::by_name("Measure")
        .unwrap()
        .document();
    let query = serde_json::to_string(document).unwrap();
    let list = |items: Vec<String>| format!("[{}]", items.join(","));
    let ids = list((0..100).map(|i| (u64::MAX - i).to_string()).collect());
    let decimals = list((0..100).map(|i| format!("{i}.123456789e-4")).collect());
    let rows = list(
        (0..16)
            .map(|i| format!(r#"{{"name":"Ada","values":[{i},1.25,3]}}"#))
            .collect(),
    );
    let escaped = list(vec![r#""hi\nthere\uD83E\uDD80""#.into(); 64]);
    let mut group = c.benchmark_group("requests");
    for (name, variables, count) in [
        ("small", r#"{"ids":[42]}"#.to_owned(), 1),
        ("numeric_ids", format!(r#"{{"ids":{ids}}}"#), 100),
        ("decimals", format!(r#"{{"numbers":{decimals}}}"#), 100),
        ("nested", format!(r#"{{"rows":{rows}}}"#), 16),
        ("escaped", format!(r#"{{"labels":{escaped}}}"#), 64),
        (
            "unused",
            format!(r#"{{"ids":[42],"unused":{decimals}}}"#),
            1,
        ),
    ] {
        let body = Bytes::from(format!(
            r#"{{"query":{query},"operationName":"Measure","variables":{variables}}}"#
        ));
        let (status, bytes) = runtime.block_on(send(&app, &body));
        assert_eq!(status, StatusCode::OK, "{name} {bytes:?}");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({"data":{"count":count}}),
            "{name}"
        );
        group.bench_function(name, |b| {
            b.iter(|| runtime.block_on(send(&app, black_box(&body))));
        });
    }
    group.finish();
}

criterion_group!(benches, measure);
criterion_main!(benches);
