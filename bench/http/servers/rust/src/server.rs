//! JSON POST server supporting persisted IDs and dynamic query documents.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Extension, Router,
    extract::{DefaultBodyLimit, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
    routing::post,
};
use gqlift::ResolverContext;
use gqlift_axum::{GraphqlRequest, GraphqlResponse, RouteOptions};
use gqlift_loader::Loader;
use gqlift_server::{Resolver, http::Response as HttpResponse};

use crate::{Api, BatchStats, Directory, Request, schema};

/// Construct the example server runtime. `GQLIFT_SERVER_THREADS=1` uses a
/// current-thread executor; larger values select a fixed-size worker pool.
/// Without the variable, Tokio uses its normal multi-thread runtime defaults.
///
/// # Errors
/// Returns invalid thread-count or runtime initialization errors.
pub fn runtime() -> Result<tokio::runtime::Runtime, Box<dyn std::error::Error>> {
    let mut builder = match std::env::var("GQLIFT_SERVER_THREADS") {
        Err(std::env::VarError::NotPresent) => tokio::runtime::Builder::new_multi_thread(),
        Ok(value) => match value.parse::<usize>()? {
            0 => return Err("GQLIFT_SERVER_THREADS must be positive".into()),
            1 => tokio::runtime::Builder::new_current_thread(),
            count => {
                let mut builder = tokio::runtime::Builder::new_multi_thread();
                builder.worker_threads(count);
                builder
            }
        },
        Err(error) => return Err(error.into()),
    };
    let runtime = builder.enable_all().build()?;
    println!("Tokio runtime: {:?}", runtime.handle().runtime_flavor());
    Ok(runtime)
}

#[derive(Clone)]
struct Application {
    api: Api,
    resolver: Arc<Resolver<schema::Definition>>,
}

impl Application {
    fn new() -> Result<Self, gqlift_server::Error> {
        Ok(Self {
            api: Api {
                directory: Directory::demo(),
            },
            resolver: Arc::new(Resolver::builder().runtime_documents(true).build()?),
        })
    }

    fn router(self) -> Router {
        let options = RouteOptions::builder()
            .timeout(Duration::from_secs(10))
            .build();
        Router::new()
            .route("/graphql", post(graphql))
            .layer(Extension(options))
            .layer(DefaultBodyLimit::max(64 * 1024))
            .with_state(self)
    }
}

pub(super) fn response(response: HttpResponse) -> Response {
    GraphqlResponse::from(response).into_response()
}

pub(super) fn audit_stats(headers: &HeaderMap) -> Option<Arc<Mutex<BatchStats>>> {
    headers
        .get("x-benchmark-loader-stats")
        .filter(|value| *value == "1")
        .map(|_| Arc::new(Mutex::new(BatchStats::default())))
}

pub(super) fn with_stats(
    mut response: HttpResponse,
    stats: Option<Arc<Mutex<BatchStats>>>,
) -> HttpResponse {
    if let Some(stats) = stats {
        let mut body: serde_json::Value =
            serde_json::from_slice(&response.body).expect("GraphQL JSON response");
        body["extensions"]["benchmarkLoader"] = stats.lock().unwrap().json();
        response.body = serde_json::to_vec(&body).expect("GraphQL JSON value");
    }
    response
}

async fn graphql(State(application): State<Application>, request: GraphqlRequest) -> Response {
    let stats = audit_stats(&request.parts().headers);
    // Applications construct their own context from state and request metadata.
    // This example uses a fixed tenant; authorization remains in the resolvers.
    let context = Request { tenant: "demo" };
    let loaders = Loader::new(application.api.directory.with_stats(stats.clone()));
    let result = request
        .execute(
            &application.resolver,
            &application.api,
            ResolverContext::borrowed(&context, &loaders),
        )
        .await;
    response(with_stats(result.into_inner(), stats))
}

/// Serve the People application until interrupted with Ctrl-C.
///
/// # Errors
/// Returns schema initialization, listener, or server I/O failures.
pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::var("GQLIFT_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    let mut application = Application::new()?;
    application.api.directory = Directory::for_server()?;
    println!(
        "GraphQL POST endpoint: http://{}/graphql",
        listener.local_addr()?
    );
    axum::serve(listener, application.router())
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::{Body, to_bytes},
        http::{Request as HttpRequestBuilder, StatusCode, header},
    };
    use gqlift::operation::Registered;
    use gqlift_server::{OperationRequest, Resolved};
    use tower::ServiceExt;

    use super::*;

    #[tokio::test]
    async fn loader_audits_report_batched_work_outside_normal_responses() {
        let mut application = Application::new().unwrap();
        application.api.directory = Directory::benchmark(64);
        let router = application.router();
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/loader-fanout.json")).unwrap();
        let response = router
            .clone()
            .oneshot(
                HttpRequestBuilder::post("/graphql")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT, "application/graphql-response+json")
                    .header("x-benchmark-loader-stats", "1")
                    .body(Body::from(fixture["request"].to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let mut body: serde_json::Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        let stats = body.as_object_mut().unwrap().remove("extensions").unwrap();
        assert_eq!(body, fixture["expected"]);
        assert_eq!(stats["benchmarkLoader"]["unique_keys"], 64);
        assert_eq!(stats["benchmarkLoader"]["keys"], 64);
        assert_eq!(stats["benchmarkLoader"]["calls"], 1);
        let (_, normal) = send(&router, fixture["request"].clone()).await;
        assert_eq!(normal, fixture["expected"]);
    }

    async fn send(router: &Router, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        let response = router
            .clone()
            .oneshot(
                HttpRequestBuilder::post("/graphql")
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ACCEPT, "application/graphql-response+json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/graphql-response+json; charset=utf-8"
        );
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn introspection_shares_document_dispatch_cache_and_variable_binding() {
        let application = Application::new().unwrap();
        let resolver = application.resolver.clone();
        let router = application.router();
        let query = "query Inspect($name: String!) { __schema { queryType { name } mutationType { name } } __type(name: $name) { name kind fields { name } } people(ids: [\"1\"]) { name } }";
        for name in ["Person", "Missing"] {
            let (status, response) = send(
                &router,
                serde_json::json!({"query":query,"variables":{"name":name}}),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(response["data"]["__schema"]["queryType"]["name"], "Query");
            assert_eq!(
                response["data"]["__schema"]["mutationType"]["name"],
                "Mutation"
            );
            assert_eq!(response["data"]["people"][0]["name"], "Ada");
            if name == "Person" {
                assert_eq!(response["data"]["__type"]["name"], "Person");
                assert_eq!(response["data"]["__type"]["kind"], "OBJECT");
            } else {
                assert_eq!(response["data"]["__type"], serde_json::Value::Null);
            }
        }
        assert_eq!(resolver.cache_stats().entries, 1);
        assert_eq!(resolver.cache_stats().hits, 1);
        let (status, response) = send(&router, serde_json::json!({"query":query})).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(response.get("data").is_none());
    }

    #[tokio::test]
    async fn persisted_and_document_requests_share_persistent_backend_but_fresh_loaders() {
        let application = Application::new().unwrap();
        let router = application.router();
        let read = serde_json::json!({"documentId":schema::operations::people::OPERATION.document_id(),"variables":{"ids":["1"],"prefix":""}});
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../../workloads/registered.json")).unwrap();
        assert_eq!(fixture["request"]["documentId"], read["documentId"]);
        let (status, first) = send(&router, read.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["data"]["people"][0]["name"], "Ada");
        let (status, changed) = send(&router, serde_json::json!({"documentId":schema::operations::rename_person::OPERATION.document_id(),"variables":{"id":"1","name":"Augusta\n\"Ada\" 🦀"}})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            changed["data"]["renamePerson"]["name"],
            "Augusta\n\"Ada\" 🦀"
        );
        let (_, later) = send(&router, read).await;
        assert_eq!(
            later["data"]["people"][0]["name"],
            changed["data"]["renamePerson"]["name"]
        );
        let (status, dynamic) = send(&router, serde_json::json!({"query":"query Lookup($ids: [ID!]!) { people(ids: $ids) { name(prefix: \"\") } }", "variables":{"ids":["1"]}})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            dynamic["data"]["people"][0]["name"],
            later["data"]["people"][0]["name"]
        );
        assert_eq!(first["data"]["people"][0]["name"], "Ada");
    }

    #[tokio::test]
    async fn http_extensions_can_supply_context_for_resolver_record_access() {
        #[derive(Clone)]
        struct Tenant(&'static str);

        async fn endpoint(
            State(application): State<Application>,
            request: GraphqlRequest,
        ) -> GraphqlResponse {
            let tenant = request.parts().extensions.get::<Tenant>().unwrap();
            let context = Request { tenant: tenant.0 };
            let loaders = Loader::new(application.api.directory.clone());
            request
                .execute(
                    &application.resolver,
                    &application.api,
                    ResolverContext::borrowed(&context, &loaders),
                )
                .await
        }

        let application = Application::new().unwrap();
        for tenant in ["demo", "other"] {
            let router = Router::new()
                .route("/graphql", post(endpoint))
                .layer(axum::Extension(Tenant(tenant)))
                .with_state(application.clone());
            for body in [
                serde_json::json!({"query":schema::registered::Operation::by_name("People").unwrap().document(),"operationName":"People","variables":{"ids":["1"],"prefix":""}}),
                serde_json::json!({"query":"{ people(ids:[\"1\"]) { name(prefix:\"\") } }"}),
            ] {
                let (status, response) = send(&router, body).await;
                assert_eq!(status.as_u16(), if tenant == "demo" { 200 } else { 294 });
                if tenant == "demo" {
                    assert_eq!(response["data"]["people"][0]["name"], "Ada");
                    assert!(response.get("errors").is_none());
                } else {
                    assert_eq!(
                        response["errors"][0]["extensions"]["code"],
                        "missing_record"
                    );
                    assert!(response["data"].is_null());
                }
            }
        }
    }

    #[tokio::test]
    async fn formatted_documents_and_persisted_requests_execute_the_same_operation() {
        let application = Application::new().unwrap();
        let registered = schema::registered::Operation::by_name("People").unwrap();
        let document = registered.document();
        let formatted = format!("# client comment\n{}\n", document.replace(" {", "\n{ "));
        let router = application.router();
        let (_, named) = send(
            &router,
            serde_json::json!({"documentId":schema::operations::people::OPERATION.document_id(), "variables":{"ids":["1"]}}),
        )
        .await;
        let (_, document) = send(
            &router,
            serde_json::json!({"query":formatted, "variables":{"ids":["1"]}}),
        )
        .await;
        assert_eq!(named, document);
    }

    #[tokio::test]
    async fn failures_obey_request_and_field_boundaries_without_mutating_state() {
        let router = Application::new().unwrap().router();
        for (request, expected) in [
            (serde_json::json!({"query":"{"}), StatusCode::BAD_REQUEST),
            (
                serde_json::json!({"query":"{ missing }"}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                serde_json::json!({"documentId":"Missing"}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                serde_json::json!({"documentId":schema::operations::rename_person::OPERATION.document_id(), "variables":{"id":"1","name":null}}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                serde_json::json!({"query":"mutation Rename($id: ID!, $name: String!) { renamePerson(id:$id,name:$name) { name } }", "variables":{"id":"1","name":null}}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let (status, error) = send(&router, request).await;
            assert_eq!(status, expected);
            assert!(error.get("data").is_none());
            assert!(
                error["errors"][0]["message"]
                    .as_str()
                    .is_some_and(|message| !message.is_empty())
            );
        }
        let (status, error) = send(
            &router,
            serde_json::json!({"documentId":schema::operations::people::OPERATION.document_id(), "variables":{"ids":["3"]}}),
        )
        .await;
        assert_eq!(status.as_u16(), 294);
        assert!(error["data"].is_null());
        assert_eq!(error["errors"][0]["path"], serde_json::json!(["people"]));
        let (_, data) = send(
            &router,
            serde_json::json!({"documentId":schema::operations::people::OPERATION.document_id(), "variables":{"ids":["1"],"prefix":""}}),
        )
        .await;
        assert_eq!(data["data"]["people"][0]["name"], "Ada");
    }

    #[test]
    fn every_registered_source_operation_resolves_to_precompiled_entry() {
        // Use the original source rather than the generated canonical document,
        // so build-time/runtime normalization drift cannot hide behind a cache hit.
        let resolver = Resolver::<schema::Definition>::builder()
            .capacity(0)
            .runtime_documents(true)
            .build()
            .unwrap();
        let document = include_str!("../operations.graphql");
        for &expected in schema::registered::Operation::ALL {
            let name = expected.name();
            let Resolved::Registered(actual) = resolver
                .resolve(OperationRequest {
                    document: gqlift_server::Document::Text(document),
                    operation_name: Some(name),
                })
                .unwrap()
            else {
                panic!("registered source operation {name} fell back to dynamic execution")
            };
            assert_eq!(actual, expected, "wrong precompiled entry for {name}");
        }
    }

    #[tokio::test]
    async fn cached_operations_bind_variables_for_every_request() {
        let application = Application::new().unwrap();
        let resolver = Arc::clone(&application.resolver);
        let router = application.router();
        let query = "query Names($ids:[ID!]!, $prefix:String) { people(ids:$ids) { name(prefix:$prefix) } }";
        for (id, prefix, expected) in [("1", "A: ", "A: Ada"), ("2", "B: ", "B: Grace")] {
            let (status, result) = send(
                &router,
                serde_json::json!({"query":query,"variables":{"ids":[id],"prefix":prefix}}),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(result["data"]["people"][0]["name"], expected);
        }
        assert_eq!(resolver.cache_stats().hits, 1);
    }

    #[tokio::test]
    async fn raw_http_variables_bind_and_execute_generated_patch_inputs() {
        let router = Application::new().unwrap().router();
        let (status, response) = send(
            &router,
            serde_json::json!({"documentId":schema::operations::update_person::OPERATION.document_id(),"variables":{"input":{"id":"1","note":null,"name":"A\nB"}}}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(response["data"]["updatePerson"]["name"], "A\nB");
        assert!(response["data"]["updatePerson"]["note"].is_null());
        assert_eq!(response["data"]["updatePerson"]["status"], "ACTIVE");
    }

    #[tokio::test]
    async fn transport_rejects_unsupported_media_methods_and_oversized_bodies() {
        let router = Application::new().unwrap().router();
        for (method, content_type, accept, body, expected) in [
            (
                "POST",
                "text/plain",
                "*/*",
                "{}".to_owned(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                "POST",
                "application/json",
                "text/html",
                "{}".to_owned(),
                StatusCode::NOT_ACCEPTABLE,
            ),
            (
                "GET",
                "application/json",
                "*/*",
                String::new(),
                StatusCode::METHOD_NOT_ALLOWED,
            ),
            (
                "POST",
                "application/json",
                "*/*",
                " ".repeat(65537),
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
            (
                "POST",
                "application/json",
                "*/*",
                "[]".to_owned(),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                "POST",
                "application/json",
                "*/*",
                "{\"variables\":[]}".to_owned(),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let response = router
                .clone()
                .oneshot(
                    HttpRequestBuilder::builder()
                        .method(method)
                        .uri("/graphql")
                        .header(header::CONTENT_TYPE, content_type)
                        .header(header::ACCEPT, accept)
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
        }
    }
}
