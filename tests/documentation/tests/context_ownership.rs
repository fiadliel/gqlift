//! Owning and borrowed contexts share generated execution without cloning resources.

use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use futures::executor::block_on;
use gqlift::{ResolverContext as Context, Response, execution::Completed};
use gqlift_loader::{Loader, Progress, Serve, Source, SourceRows};
use hello_api::schema::{self, operations::greet};

// Neither resource implements Clone, so execution cannot silently duplicate
// request state or loader caches when sharing context between field futures.
struct Request {
    label: String,
    drops: Arc<AtomicUsize>,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            label: "default request".into(),
            drops: Arc::default(),
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Labels {
    fetches: AtomicUsize,
    pending: AtomicBool,
}

impl Source for Labels {
    type Context = Request;
    type Key = u32;
    type Value = String;
    type Error = gqlift::ResolverError;

    async fn fetch(&self, request: &Request, keys: &[u32]) -> SourceRows<u32, String, Self::Error> {
        self.fetches.fetch_add(1, Ordering::Relaxed);
        if self.pending.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        Ok(keys
            .iter()
            .map(|&key| (key, Ok(request.label.clone())))
            .collect())
    }
}

struct Loaders {
    labels: Loader<Labels>,
}

impl Default for Loaders {
    fn default() -> Self {
        Self {
            labels: Loader::new(Labels::default()),
        }
    }
}

impl Serve<Request> for Loaders {
    async fn serve(&self, request: &Request, progress: &Progress) {
        self.labels.serve(request, progress).await;
    }
}

struct Api;

impl schema::Schema for Api {
    type Request = Request;
    type Loaders = Loaders;
}

impl schema::objects::query::Resolvers for Api {
    async fn resolve_greeting<'a>(
        &'a self,
        cx: schema::objects::query::context::Greeting<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        let loaded = cx.loaders.labels.load(1).await?;
        assert_eq!(*loaded, cx.request.label);
        Ok(Cow::Borrowed(&cx.request.label))
    }
}

fn encode<'a>(response: &Response<impl Completed<'a>>) -> serde_json::Value {
    let mut output = Vec::new();
    response.encode_into(&mut output).unwrap();
    serde_json::from_slice(&output).unwrap()
}

#[test]
fn defaults_own_non_clone_resources_through_static_and_dynamic_encoding() {
    let context = Context::<Request, Loaders>::default();
    let drops = Arc::clone(&context.request.drops);
    let variables = serde_json::json!({});
    let inputs = greet::decode(&variables).unwrap();
    let mut storage = greet::Storage::default();
    let response = block_on(greet::execute(&Api, &context, &inputs, &mut storage));
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    let expected = serde_json::json!({"data":{"greeting":"default request"}});
    assert_eq!(encode(&response), expected);
    drop(response);

    let interpreter = gqlift::interpreter::Interpreter::new(&schema::dynamic::METADATA).unwrap();
    let plan = interpreter
        .prepare("{ greeting(name: \"ignored\") }", None)
        .unwrap();
    let dynamic_inputs = schema::dynamic::decode(&plan, &variables).unwrap();
    let mut dynamic_storage = schema::dynamic::Storage::default();
    let response = block_on(schema::dynamic::execute(
        &Api,
        &context,
        &dynamic_inputs,
        &mut dynamic_storage,
    ));
    assert_eq!(encode(&response), expected);
    drop(response);
    let mut output = Vec::new();
    block_on(greet::run_into(&Api, &context, &variables, &mut output)).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        expected
    );
    let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    let operation = resolver
        .resolve(gqlift_server::OperationRequest {
            document: gqlift_server::Document::Id(gqlift::operation::Registered::document_id(
                schema::operations::greet::OPERATION,
            )),
            operation_name: None,
        })
        .unwrap();
    output.clear();
    block_on(operation.run_into(&Api, &context, &variables, &mut output)).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output).unwrap(),
        expected
    );
    // All paths used the same owned cache, rather than cloned loaders.
    assert_eq!(
        context
            .loaders
            .labels
            .source
            .fetches
            .load(Ordering::Relaxed),
        1
    );
    drop(context);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[test]
fn borrowed_views_share_loader_identity_and_compose_options_in_either_order() {
    use gqlift::execution::{ErrorBehavior, ExecutionBudget, ExecutionLimits, ExecutionOptions};
    let owner = Context::<Request, Loaders>::default();
    let view = Context::borrowed(&owner.request, &owner.loaders);
    let budget = ExecutionBudget::new(ExecutionLimits::default());
    let configured = view.with_budget(&budget).with_on_error(ErrorBehavior::Null);
    let reversed = owner
        .with_on_error(ErrorBehavior::Null)
        .with_budget(&budget);
    for context in [
        configured,
        reversed,
        owner.as_borrowed().with_options(configured.options),
    ] {
        assert!(std::ptr::eq(context.request, &raw const owner.request));
        assert!(std::ptr::eq(context.loaders, &raw const owner.loaders));
        assert!(std::ptr::eq(
            context.options.budget.unwrap(),
            &raw const budget
        ));
        assert_eq!(context.options.on_error, ErrorBehavior::Null);
    }
    for context in [view, configured.with_options(ExecutionOptions::default())] {
        assert!(context.options.budget.is_none());
        assert_eq!(context.options.on_error, ErrorBehavior::default());
    }
}

#[test]
fn references_preserve_external_ownership_without_default_bounds() {
    let mut request = Request::default();
    "external request".clone_into(&mut request.label);
    let loaders = Loaders::default();
    let drops = Arc::clone(&request.drops);
    {
        let context = Context::borrowed(&request, &loaders);
        let variables = serde_json::json!({});
        let inputs = greet::decode(&variables).unwrap();
        let mut storage = greet::Storage::default();
        let response = block_on(greet::execute(&Api, context, &inputs, &mut storage));
        assert_eq!(
            encode(&response),
            serde_json::json!({"data":{"greeting":"external request"}})
        );
    }
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(request);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn http_encoding_releases_context_before_response_bytes_are_consumed() {
    use axum::{body::Body, extract::FromRequest};
    use gqlift_axum::GraphqlRequest;

    let context = Context::<Request, Loaders>::default();
    let drops = Arc::clone(&context.request.drops);
    let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    let http = axum::http::Request::post("/graphql")
        .header("content-type", "application/json")
        .header("accept", "application/graphql-response+json")
        .body(Body::from(r#"{"query":"{ greeting(name: \"Ada\") }"}"#))
        .unwrap();
    let request = GraphqlRequest::from_request(http, &()).await.unwrap();
    let response = request
        .execute(&resolver, &Api, &context)
        .await
        .into_inner();
    drop(context);
    drop(request);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    assert_eq!(response.status, axum::http::StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&response.body).unwrap(),
        serde_json::json!({"data":{"greeting":"default request"}})
    );
}

#[test]
fn cancelling_execution_leaves_resource_lifetime_with_the_owner() {
    let context = Context::<Request, Loaders>::default();
    context
        .loaders
        .labels
        .source
        .pending
        .store(true, Ordering::Relaxed);
    let drops = Arc::clone(&context.request.drops);
    let variables = serde_json::json!({});
    let inputs = greet::decode(&variables).unwrap();
    let mut storage = greet::Storage::default();
    block_on(async {
        let future = greet::execute(&Api, &context, &inputs, &mut storage);
        futures::pin_mut!(future);
        assert!(futures::poll!(future.as_mut()).is_pending());
    });
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(context);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn http_budgeted_execution_is_send_and_preserves_borrowed_context() {
    fn send<T: Send>(value: T) -> T {
        value
    }

    use axum::{body::Body, extract::FromRequest};
    use gqlift::execution::{ExecutionBudget, ExecutionLimits};
    use gqlift_axum::GraphqlRequest;
    let resolver = gqlift_server::Resolver::<schema::Definition>::builder()
        .runtime_documents(true)
        .build()
        .unwrap();
    for query in [
        r#"{ greeting(name: "Ada") }"#,
        r#"query Greet($name: String! = "Ada") { greeting(name: $name) }"#,
    ] {
        for maximum in [0, 1] {
            let context = Context::<Request, Loaders>::default();
            let budget = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_resolver_calls(maximum)
                    .build(),
            );
            let http = axum::http::Request::post("/graphql")
                .header("content-type", "application/json")
                .header("accept", "application/graphql-response+json")
                .body(Body::from(serde_json::json!({"query":query}).to_string()))
                .unwrap();
            let request = GraphqlRequest::from_request(http, &()).await.unwrap();
            let response = send(request.execute(&resolver, &Api, context.with_budget(&budget)))
                .await
                .into_inner();
            let value: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(budget.stats().resolver_calls, maximum);
            if maximum == 0 {
                assert!(value["data"].is_null());
                assert_eq!(value["errors"][0]["extensions"]["code"], "execution_limit");
            } else {
                assert_eq!(value["data"]["greeting"], "default request");
            }
        }
    }
}
