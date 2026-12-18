//! One application serving GraphQL JSON, subscriptions, and fixed JSON endpoints.

mod endpoints;
mod transactions;

use std::{sync::Arc, time::Duration};

use axum::{
    Extension, Router,
    extract::{DefaultBodyLimit, State},
    http::{StatusCode, request::Parts},
    routing::{any, post},
};
use gqlift::{CachePolicy, ResolverContext, execution::ExecutionLimits};
use gqlift_axum::{
    EndpointErrorPolicy, EndpointProblem, GraphqlRequest, GraphqlResponse, GraphqlSseRequest,
    GraphqlSseResponse, GraphqlWebSocket, RouteOptions,
};
use gqlift_loader::Loader;
use gqlift_server::{ErrorDisclosure, Resolver};

use crate::{Api, Directory, Request, schema};

#[derive(Clone)]
struct Application {
    api: Arc<Api>,
    resolver: Arc<Resolver<schema::Definition>>,
    options: RouteOptions,
    shutdown: tokio::sync::watch::Sender<bool>,
}

impl Application {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let missing = EndpointProblem::builder()
            .status(StatusCode::NOT_FOUND)
            .type_uri("https://example.com/problems/person-not-found")
            .title("Person not found")
            .detail("The person does not exist or is inaccessible.")
            .build()?;
        let invalid_page = EndpointProblem::builder()
            .status(StatusCode::UNPROCESSABLE_ENTITY)
            .type_uri("https://example.com/problems/invalid-page")
            .title("Invalid page size")
            .detail("Page size must be between 1 and 100.")
            .build()?;
        let invalid_person = EndpointProblem::builder()
            .status(StatusCode::UNPROCESSABLE_ENTITY)
            .type_uri("https://example.com/problems/invalid-person")
            .title("Invalid person")
            .build()?;
        let conflict = EndpointProblem::builder()
            .status(StatusCode::CONFLICT)
            .type_uri("https://example.com/problems/person-exists")
            .title("Person already exists")
            .build()?;
        let transaction_conflict = EndpointProblem::builder()
            .status(StatusCode::CONFLICT)
            .type_uri("https://example.com/problems/directory-changed")
            .title("Directory changed")
            .detail("The directory changed during the transaction. Read it again before retrying.")
            .build()?;
        Ok(Self {
            shutdown: tokio::sync::watch::channel(false).0,
            api: Arc::new(Api {
                directory: Directory::demo(),
            }),
            resolver: Arc::new(
                Resolver::builder()
                    .runtime_documents(true)
                    .error_disclosure(ErrorDisclosure::Detailed)
                    .runtime_subscriptions(true)
                    .build()?,
            ),
            options: RouteOptions::builder()
                .endpoint_errors(
                    EndpointErrorPolicy::builder()
                        .resolver_error("missing_record", missing)
                        .resolver_error("directory_page_size", invalid_page)
                        .resolver_error("person_exists", conflict)
                        .resolver_error("directory_changed", transaction_conflict)
                        .resolver_error("person_id_required", invalid_person.clone())
                        .resolver_error("person_name_required", invalid_person.clone())
                        .resolver_error("person_status_required", invalid_person)
                        .build()?,
                )
                .cache_policy(CachePolicy::PrivateOnly)
                .timeout(Duration::from_secs(10))
                .limits(
                    ExecutionLimits::builder()
                        .max_resolver_calls(10_000)
                        .max_list_items(100_000)
                        .build(),
                )
                .build(),
        })
    }

    fn router(self) -> Result<Router, Box<dyn std::error::Error>> {
        let options = self.options.clone();
        Ok(Router::new()
            .route("/graphql", post(graphql).get(graphql))
            .route("/graphql/stream", post(graphql_stream))
            .route("/graphql/ws", any(graphql_ws))
            .merge(endpoints::routes(&options)?)
            .layer(Extension(options))
            .layer(DefaultBodyLimit::max(64 * 1024))
            .with_state(self))
    }

    fn context(&self, parts: &Parts) -> ResolverContext<Request, Loader<Directory>> {
        ResolverContext::new(
            Request {
                tenant: Tenant::from_parts(parts).0,
            },
            Loader::new(self.api.directory.clone()),
        )
    }
}

// Trusted authentication middleware can supply this extension. The demo defaults
// to a fixed identity; it never treats client-supplied headers as authentication.
#[derive(Clone, Copy)]
struct Tenant(&'static str);

impl Tenant {
    fn from_parts(parts: &Parts) -> Self {
        parts
            .extensions
            .get::<Self>()
            .copied()
            .unwrap_or(Self("demo"))
    }
}

async fn graphql(
    State(application): State<Application>,
    request: GraphqlRequest,
) -> GraphqlResponse {
    let context = application.context(request.parts());
    request
        .execute(&application.resolver, &*application.api, &context)
        .await
}

async fn graphql_stream(
    State(application): State<Application>,
    request: GraphqlSseRequest,
) -> GraphqlSseResponse {
    let directory = application.api.directory.clone();
    let tenant = Tenant::from_parts(request.parts());
    let mut shutdown = application.shutdown.subscribe();
    request
        .execute(application.resolver, application.api, move || {
            std::future::ready(Ok((
                Request { tenant: tenant.0 },
                Loader::new(directory.clone()),
            )))
        })
        .with_shutdown(async move {
            let _ = shutdown.wait_for(|shutdown| *shutdown).await;
        })
}

// Production applications validate Origin and authenticate the handshake with
// middleware. This demo uses the same fixed/trusted-extension tenant as HTTP;
// connection parameters are deliberately not treated as verified credentials.
async fn graphql_ws(
    State(application): State<Application>,
    request: GraphqlWebSocket,
) -> axum::response::Response {
    let directory = application.api.directory.clone();
    let tenant = Tenant::from_parts(request.parts());
    let mut shutdown = application.shutdown.subscribe();
    request
        .with_shutdown(async move {
            let _ = shutdown.wait_for(|shutdown| *shutdown).await;
        })
        .execute(
            application.resolver,
            application.api,
            move |_parameters| std::future::ready(Ok(tenant)),
            move |tenant, _operation| {
                std::future::ready(Ok((
                    Request { tenant: tenant.0 },
                    Loader::new(directory.clone()),
                )))
            },
        )
}

/// Serve the People application until interrupted with Ctrl-C.
///
/// # Errors
/// Returns schema/endpoint registration, listener, or server I/O failures.
pub async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::var("GQLIFT_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    let listener = tokio::net::TcpListener::bind(&address).await?;
    let application = Application::new()?;
    let shutdown = application.shutdown.clone();
    println!(
        "GraphQL POST endpoint: http://{}/graphql",
        listener.local_addr()?
    );
    axum::serve(listener, application.router()?)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            shutdown.send_replace(true);
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        extract::FromRequest,
        http::{Request as HttpRequest, StatusCode, header},
        response::{IntoResponse, Response},
    };
    use futures::poll;
    use gqlift::operation::Registered as _;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    fn application() -> Application {
        Application::new().unwrap()
    }

    async fn json_request(
        router: &Router,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let response = router
            .clone()
            .oneshot(post("/graphql", "application/graphql-response+json", &body))
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn get_selects_queries_and_rejects_selected_mutations_without_writes() {
        let router = application().router().unwrap();
        let query = "query+Read%28%24id%3AID%21%29%7Bpeople%28ids%3A%5B%24id%5D%29%7Bid%7D%7D+mutation+Write%7BrenamePerson%28id%3A%221%22%2Cname%3A%22Unexpected%22%29%7Bid%7D%7D";
        for (name, expected) in [
            ("Read", StatusCode::OK),
            ("Write", StatusCode::METHOD_NOT_ALLOWED),
        ] {
            let url = format!(
                "/graphql?query={query}&variables=%7B%22id%22%3A%221%22%7D&operationName={name}"
            );
            let response = router
                .clone()
                .oneshot(HttpRequest::get(url.as_str()).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            if name == "Write" {
                assert_eq!(response.headers()[header::ALLOW], "POST");
            }
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            if name == "Read" {
                assert_eq!(value, serde_json::json!({"data":{"people":[{"id":"1"}]}}));
            }
        }
        let (_, value) = json_request(
            &router,
            serde_json::json!({"query":"{ people(ids: [\"1\"]) { name } }"}),
        )
        .await;
        assert_ne!(value["data"]["people"][0]["name"], "Unexpected");
    }

    #[tokio::test]
    async fn directory_http_pages_match_registered_and_dynamic_execution() {
        let router = application().router().unwrap();
        // The extra alias makes this selection different from every registered document.
        let query = "query Browse($first: Int! = 20, $after: ID, $search: String, $status: PersonStatus) { directory(first: $first, after: $after, search: $search, status: $status) { nodes { id name status } endCursor hasNextPage more: hasNextPage } }";
        for variables in [
            serde_json::json!({}),
            serde_json::json!({"first":1}),
            serde_json::json!({"first":1,"after":"1"}),
            serde_json::json!({"after":"2"}),
            serde_json::json!({"search":"AD","status":"ACTIVE"}),
            serde_json::json!({"search":"lin"}),
            serde_json::json!({"status":"ARCHIVED"}),
            serde_json::json!({"search":null,"status":null,"after":null}),
        ] {
            let registered = json_request(
                &router,
                serde_json::json!({"documentId":schema::operations::people_directory::OPERATION.document_id(),"variables":variables}),
            )
            .await;
            let mut dynamic = json_request(
                &router,
                serde_json::json!({"query":query,"variables":variables}),
            )
            .await;
            assert_eq!(registered.0, StatusCode::OK);
            let page = dynamic.1["data"]["directory"].as_object_mut().unwrap();
            assert_eq!(page.remove("more"), page.get("hasNextPage").cloned());
            assert_eq!(dynamic, registered);
        }
        for body in [
            serde_json::json!({"documentId":schema::operations::people_directory::OPERATION.document_id(),"variables":{"first":0}}),
            serde_json::json!({"query":query,"variables":{"first":0}}),
        ] {
            let (status, response) = json_request(&router, body).await;
            assert_eq!(status.as_u16(), 294);
            assert_eq!(
                response["errors"][0]["extensions"]["code"],
                "directory_page_size"
            );
        }
    }

    #[tokio::test]
    async fn directory_http_filters_see_writes_with_fresh_request_loaders() {
        let router = application().router().unwrap();
        let before = json_request(
            &router,
            serde_json::json!({"documentId":schema::operations::people_directory::OPERATION.document_id()}),
        )
        .await;
        assert_eq!(before.1["data"]["directory"]["nodes"][0]["name"], "Ada");
        let mutation = json_request(&router, serde_json::json!({"documentId":schema::operations::update_person::OPERATION.document_id(),"variables":{"input":{"id":"1","name":"Augusta","status":"ARCHIVED"}}})).await;
        assert_eq!(mutation.0, StatusCode::OK);
        for request in [
            serde_json::json!({"documentId":schema::operations::people_directory::OPERATION.document_id(),"variables":{"search":"AUG","status":"ARCHIVED"}}),
            serde_json::json!({"query":"{ directory(search: \"AUG\", status: ARCHIVED) { nodes { id name status note } endCursor hasNextPage } }"}),
        ] {
            let (status, mut response) = json_request(&router, request).await;
            assert_eq!(status, StatusCode::OK);
            // The dynamic selection includes note, keeping it distinct from the registered query.
            response["data"]["directory"]["nodes"][0]
                .as_object_mut()
                .unwrap()
                .remove("note");
            assert_eq!(
                response,
                serde_json::json!({"data":{"directory":{
                    "nodes":[{"id":"1","name":"Augusta","status":"ARCHIVED"}], "endCursor":"1", "hasNextPage":false
                }}})
            );
        }
    }

    #[tokio::test]
    async fn json_route_limits_apply_to_generated_dispatch_and_reset_per_request() {
        use gqlift::execution::ExecutionLimits;
        let application = application();
        let unrestricted = application.clone().router().unwrap();
        for maximum in [0, 4] {
            let router = Router::new()
                .route("/graphql", axum::routing::post(graphql).get(graphql))
                .layer(Extension(
                    RouteOptions::builder()
                        .limits(
                            ExecutionLimits::builder()
                                .max_resolver_calls(maximum)
                                .max_list_items(1)
                                .build(),
                        )
                        .build(),
                ))
                .with_state(application.clone());
            for _ in 0..2 {
                for body in [
                    serde_json::json!({"documentId":schema::operations::people::OPERATION.document_id(), "variables":{"ids":["1"]}}),
                    serde_json::json!({"query":"{ people(ids:[\"1\"]) { id name status } }"}),
                ] {
                    let (status, body) = json_request(&router, body).await;
                    if maximum == 0 {
                        assert_eq!(status.as_u16(), 294);
                        assert_eq!(body["errors"][0]["extensions"]["code"], "execution_limit");
                    } else {
                        assert_eq!(status, StatusCode::OK, "{body}");
                        assert_eq!(body["data"]["people"][0]["id"], "1");
                    }
                }
            }
            if maximum == 0 {
                for body in [
                    serde_json::json!({"documentId":schema::operations::rename_person::OPERATION.document_id(), "variables":{"id":"1", "name":"Unexpected"}}),
                    serde_json::json!({"query":"mutation { renamePerson(id:\"1\",name:\"Unexpected\") { id } }"}),
                ] {
                    let (status, body) = json_request(&router, body).await;
                    assert_eq!(status.as_u16(), 294);
                    assert_eq!(body["errors"][0]["extensions"]["code"], "execution_limit");
                }
            }
        }
        let (_, body) = json_request(
            &unrestricted,
            serde_json::json!({
                "query":"{ people(ids:[\"1\"]) { name } }"
            }),
        )
        .await;
        assert_eq!(body["data"]["people"][0]["name"], "Ada");
    }

    fn post(path: &str, accept: &str, body: &serde_json::Value) -> HttpRequest<Body> {
        HttpRequest::post(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, accept)
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn stream(router: &Router, body: serde_json::Value) -> Response {
        router
            .clone()
            .oneshot(post("/graphql/stream", "text/event-stream", &body))
            .await
            .unwrap()
    }

    async fn frame(body: &mut Body) -> String {
        let frame = tokio::time::timeout(Duration::from_secs(1), body.frame())
            .await
            .expect("stream made progress")
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        String::from_utf8(frame.to_vec()).unwrap()
    }

    fn result(frame: &str) -> serde_json::Value {
        assert!(frame.starts_with("event: next\n"), "{frame}");
        serde_json::from_str(frame.strip_prefix("event: next\ndata: ").unwrap().trim()).unwrap()
    }

    async fn complete(body: &mut Body) {
        let completion = frame(body).await;
        assert_eq!(completion, "event: complete\ndata: null\n\n");
        // graphql-sse parses every nonempty data value as JSON, even completion.
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(
                completion
                    .strip_prefix("event: complete\ndata: ")
                    .unwrap()
                    .trim()
            )
            .unwrap(),
            serde_json::Value::Null
        );
        assert!(body.frame().await.is_none());
    }

    async fn assert_subscription_refreshes_and_unregisters(
        request: serde_json::Value,
        name_path: &str,
    ) {
        let app = application();
        let directory = app.api.directory.clone();
        let router = app.router().unwrap();
        let response = stream(&router, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(response.headers()[header::VARY], "accept");
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        let mut body = response.into_body();
        for name in ["Augusta", "Ada Lovelace"] {
            let mut waiting = Box::pin(body.frame());
            assert!(poll!(waiting.as_mut()).is_pending());
            assert_eq!(directory.1.lock().unwrap().len(), 1);
            let mutation = router.clone().oneshot(post("/graphql", "application/graphql-response+json",
                &serde_json::json!({"documentId":schema::operations::rename_person::OPERATION.document_id(),"variables":{"id":"1","name":name}}),
            )).await.unwrap();
            assert_eq!(mutation.status(), StatusCode::OK);
            let _ = mutation.into_body().collect().await.unwrap();
            let event = waiting.await.unwrap().unwrap().into_data().unwrap();
            let value = result(std::str::from_utf8(&event).unwrap());
            assert_eq!(value.pointer(name_path).unwrap(), name);
        }
        drop(body);
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn sse_mutations_deliver_fresh_events_and_disconnect_unregisters() {
        assert_subscription_refreshes_and_unregisters(
            serde_json::json!({"documentId":schema::operations::person_changed::OPERATION.document_id(),"variables":{"id":"1"}}),
            "/data/personChanged/person/name",
        )
        .await;
    }

    #[tokio::test]
    async fn sse_runtime_selections_deliver_fresh_events_and_disconnect_unregisters() {
        assert_subscription_refreshes_and_unregisters(
            serde_json::json!({"query":"subscription Custom($id: ID!) { changed: personChanged(id: $id) { person { renamed: name } } }","variables":{"id":"1"}}),
            "/data/changed/person/renamed",
        )
        .await;
    }

    #[tokio::test]
    async fn sse_errors_are_next_then_complete_without_leaking_listeners() {
        let app = application();
        let directory = app.api.directory.clone();
        let router = app.router().unwrap();
        for (request, code) in [
            (
                serde_json::json!({"documentId":schema::operations::person_changed::OPERATION.document_id()}),
                "input_required",
            ),
            (
                serde_json::json!({"documentId":schema::operations::person_changed::OPERATION.document_id(),"variables":{"id":"3"}}),
                "missing_record",
            ),
            (
                serde_json::json!({"documentId":"Unknown"}),
                "unknown_document",
            ),
            (
                serde_json::json!({"query":"subscription {"}),
                "document_parse",
            ),
            (
                serde_json::json!({"query":"subscription Different { personChanged(id: \"1\") { person { nonexistent } } }"}),
                "invalid_operation",
            ),
        ] {
            let response = stream(&router, request).await;
            assert_eq!(response.status(), StatusCode::OK);
            let mut body = response.into_body();
            let value = result(&frame(&mut body).await);
            assert_eq!(value["errors"][0]["extensions"]["code"], code, "{value}");
            assert!(value.get("data").is_none());
            complete(&mut body).await;
            assert_eq!(directory.1.lock().unwrap().len(), 0);
        }
    }

    #[tokio::test]
    async fn sse_single_results_and_normalized_registered_subscriptions() {
        let app = application();
        let directory = app.api.directory.clone();
        let router = app.router().unwrap();
        let mut body = stream(&router, serde_json::json!({"documentId":schema::operations::rename_person::OPERATION.document_id(),"variables":{"id":"1","name":"SSE write"}})).await.into_body();
        assert_eq!(
            result(&frame(&mut body).await)["data"]["renamePerson"]["name"],
            "SSE write"
        );
        complete(&mut body).await;
        let mut body = stream(
            &router,
            serde_json::json!({"query":"query { people(ids: [\"1\"]) { id } }"}),
        )
        .await
        .into_body();
        assert_eq!(
            result(&frame(&mut body).await)["data"]["people"][0]["id"],
            "1"
        );
        complete(&mut body).await;

        let operation = schema::registered::Operation::by_name("PersonChanged").unwrap();
        let document = format!(
            "# Formatting differs from the registry\n{}",
            operation.document()
        );
        let mut body = stream(
            &router,
            serde_json::json!({"query":document,"variables":{"id":"1"}}),
        )
        .await
        .into_body();
        let mut waiting = Box::pin(body.frame());
        assert!(poll!(waiting.as_mut()).is_pending());
        directory.rename("demo", "1", "Matched registry").unwrap();
        let event = waiting.await.unwrap().unwrap().into_data().unwrap();
        assert_eq!(
            result(std::str::from_utf8(&event).unwrap())["data"]["personChanged"]["person"]["name"],
            "Matched registry"
        );
        drop(body);
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn sse_slow_consumer_drains_then_receives_terminal_lag_error() {
        let app = application();
        let directory = app.api.directory.clone();
        let router = app.router().unwrap();
        let mut body = stream(
            &router,
            serde_json::json!({"documentId":schema::operations::person_changed::OPERATION.document_id(),"variables":{"id":"1"}}),
        )
        .await
        .into_body();
        let mut waiting = Box::pin(body.frame());
        assert!(poll!(waiting.as_mut()).is_pending());
        drop(waiting);
        for _ in 0..32 {
            directory.rename("demo", "1", "Burst").unwrap();
        }
        let mut events = 0;
        loop {
            let value = result(&frame(&mut body).await);
            if value.get("errors").is_some() {
                assert_eq!(
                    value["errors"][0]["extensions"]["code"],
                    "subscription_lagged"
                );
                break;
            }
            events += 1;
        }
        assert!(events > 0 && events < 32);
        complete(&mut body).await;
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn sse_limits_cover_single_result_queries_and_mutations() {
        let app = application();
        let router = app.clone().router().unwrap();
        for document in [
            "query { people(ids: [\"1\"]) { name } }",
            "mutation { renamePerson(id: \"1\", name: \"Unexpected\") { name } }",
        ] {
            let request = GraphqlSseRequest::from_request(
                post(
                    "/graphql/stream",
                    "text/event-stream",
                    &serde_json::json!({"query": document}),
                ),
                &(),
            )
            .await
            .unwrap();
            let source = app.api.directory.clone();
            let mut body = request
                .with_limits(
                    gqlift::execution::ExecutionLimits::builder()
                        .max_resolver_calls(0)
                        .build(),
                )
                .execute(app.resolver.clone(), app.api.clone(), move || {
                    std::future::ready(Ok((
                        Request { tenant: "demo" },
                        Loader::new(source.clone()),
                    )))
                })
                .into_response()
                .into_body();
            let response = result(&frame(&mut body).await);
            assert_eq!(
                response["errors"][0]["extensions"]["code"], "execution_limit",
                "{response}"
            );
            assert!(response["data"].is_null());
            complete(&mut body).await;
        }
        // Denied mutation admission must not perform the write.
        let response = router
            .oneshot(post(
                "/graphql",
                "application/graphql-response+json",
                &serde_json::json!({"query":"{ people(ids: [\"1\"]) { name } }"}),
            ))
            .await
            .unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(value["data"]["people"][0]["name"], "Ada");
    }

    #[tokio::test]
    async fn sse_disabled_runtime_subscriptions_reject_before_resources() {
        let app = application();
        let resolver = Arc::new(
            Resolver::<schema::Definition>::builder()
                .runtime_documents(true)
                .build()
                .unwrap(),
        );
        let request = GraphqlSseRequest::from_request(post("/graphql/stream", "text/event-stream",
            &serde_json::json!({"query":"subscription { personChanged(id: \"1\") { person { name } } }"})), &()).await.unwrap();
        let mut body = request
            .execute(resolver, app.api, || {
                panic!("disabled runtime subscription must not construct resources");
                #[allow(unreachable_code)]
                std::future::ready(Ok((
                    Request { tenant: "demo" },
                    Loader::new(Directory::demo()),
                )))
            })
            .into_response()
            .into_body();
        let response = result(&frame(&mut body).await);
        assert_eq!(
            response["errors"][0]["extensions"]["code"],
            "runtime_subscriptions_disabled"
        );
        complete(&mut body).await;
    }

    #[tokio::test]
    async fn route_options_apply_to_sse_and_explicit_limits_override_them() {
        use gqlift::{CachePolicy, execution::ExecutionLimits};
        for override_limits in [false, true] {
            let app = application();
            let mut raw = post(
                "/graphql/stream",
                "text/event-stream",
                &serde_json::json!({"documentId":schema::operations::people::OPERATION.document_id(),"variables":{"ids":["1"],"prefix":""}}),
            );
            raw.extensions_mut().insert(
                RouteOptions::builder()
                    .cache_policy(CachePolicy::public(Duration::from_secs(60)))
                    .timeout(Duration::ZERO)
                    .limits(ExecutionLimits::builder().max_resolver_calls(0).build())
                    .build(),
            );
            let request = GraphqlSseRequest::from_request(raw, &()).await.unwrap();
            let request = if override_limits {
                request.with_limits(ExecutionLimits::default())
            } else {
                request
            };
            let source = app.api.directory.clone();
            let response = request
                .execute(app.resolver, app.api, move || {
                    std::future::ready(Ok((
                        Request { tenant: "demo" },
                        Loader::new(source.clone()),
                    )))
                })
                .into_response();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let mut body = response.into_body();
            let value = result(&frame(&mut body).await);
            if override_limits {
                assert_eq!(value["data"]["people"][0]["name"], "Ada");
            } else {
                assert_eq!(value["errors"][0]["extensions"]["code"], "execution_limit");
            }
            complete(&mut body).await;
        }
    }

    #[tokio::test]
    async fn sse_event_budget_errors_keep_the_source_alive() {
        let app = application();
        let directory = app.api.directory.clone();
        let router = app.clone().router().unwrap();
        let mut raw = post(
            "/graphql/stream",
            "text/event-stream",
            &serde_json::json!({"query":"subscription { personChanged(id: \"1\") { person { name } } }"}),
        );
        raw.extensions_mut().insert(
            RouteOptions::builder()
                .limits(
                    gqlift::execution::ExecutionLimits::builder()
                        .max_resolver_calls(0)
                        .build(),
                )
                .build(),
        );
        let request = GraphqlSseRequest::from_request(raw, &()).await.unwrap();
        let source = directory.clone();
        let mut body = request
            .execute(app.resolver, app.api, move || {
                std::future::ready(Ok((
                    Request { tenant: "demo" },
                    Loader::new(source.clone()),
                )))
            })
            .into_response()
            .into_body();
        for name in ["First", "Second"] {
            let mut waiting = Box::pin(body.frame());
            assert!(poll!(waiting.as_mut()).is_pending());
            let mutation = router.clone().oneshot(post("/graphql", "application/graphql-response+json",
                &serde_json::json!({"documentId":schema::operations::rename_person::OPERATION.document_id(),"variables":{"id":"1","name":name}}))).await.unwrap();
            let _ = mutation.into_body().collect().await.unwrap();
            let data = waiting.await.unwrap().unwrap().into_data().unwrap();
            let response = result(std::str::from_utf8(&data).unwrap());
            assert_eq!(
                response["errors"][0]["extensions"]["code"],
                "execution_limit"
            );
            assert!(response["data"].is_null());
            assert_eq!(directory.1.lock().unwrap().len(), 1);
        }
        drop(body);
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn sse_heartbeats_preserve_pending_execution_and_context_failure_cleans_up() {
        let app = application();
        let directory = app.api.directory.clone();
        let request = post(
            "/graphql/stream",
            "text/event-stream",
            &serde_json::json!({
                "query": gqlift::operation::Registered::document(schema::registered::Operation::by_name("PersonChanged").unwrap()),
                "variables":{"id":"1"},
            }),
        );
        let request = GraphqlSseRequest::from_request(request, &()).await.unwrap();
        let source = directory.clone();
        let mut calls = 0;
        let mut body = request
            .execute(app.resolver, app.api, move || {
                calls += 1;
                std::future::ready(if calls == 1 {
                    Ok((Request { tenant: "demo" }, Loader::new(source.clone())))
                } else {
                    Err(gqlift::ResolverError::new(
                        "Authorization expired",
                        "expired",
                    ))
                })
            })
            .keep_alive(axum::response::sse::KeepAlive::new().interval(Duration::from_secs(1)))
            .into_response()
            .into_body();
        let mut waiting = Box::pin(body.frame());
        assert!(poll!(waiting.as_mut()).is_pending());
        tokio::time::advance(Duration::from_secs(1)).await;
        let heartbeat = waiting.await.unwrap().unwrap().into_data().unwrap();
        assert!(std::str::from_utf8(&heartbeat).unwrap().starts_with(':'));
        assert_eq!(directory.1.lock().unwrap().len(), 1);
        directory.rename("demo", "1", "Expired").unwrap();
        assert_eq!(
            result(&frame(&mut body).await)["errors"][0]["extensions"]["code"],
            "expired"
        );
        complete(&mut body).await;
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn sse_negotiation_body_limits_and_unpolled_drop() {
        let app = application();
        let directory = app.api.directory.clone();
        let router = app.router().unwrap();
        let request = serde_json::json!({"documentId":schema::operations::person_changed::OPERATION.document_id(),"variables":{"id":"1"}});
        let response = stream(&router, request.clone()).await;
        drop(response);
        assert_eq!(directory.1.lock().unwrap().len(), 0);
        let response = router
            .clone()
            .oneshot(post("/graphql/stream", "application/json", &request))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
        let response = router
            .oneshot(post(
                "/graphql/stream",
                "text/event-stream",
                &serde_json::json!({"query":"x".repeat(65 * 1024)}),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn sse_cancels_pending_event_resources_on_disconnect() {
        let app = application();
        let directory = app.api.directory.clone();
        let request = post(
            "/graphql/stream",
            "text/event-stream",
            &serde_json::json!({
                "query": gqlift::operation::Registered::document(schema::registered::Operation::by_name("PersonChanged").unwrap()),
                "variables":{"id":"1"},
            }),
        );
        let request = GraphqlSseRequest::from_request(request, &()).await.unwrap();
        let source = directory.clone();
        let mut calls = 0;
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cleanup = cancelled.clone();
        let mut body = request
            .execute(app.resolver, app.api, move || {
                calls += 1;
                let call = calls;
                let source = source.clone();
                let cleanup = cleanup.clone();
                async move {
                    if call > 1 {
                        let _guard = std::mem::DropGuard::new(cleanup, |cancelled| {
                            cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
                        });
                        std::future::pending::<()>().await;
                    }
                    Ok((Request { tenant: "demo" }, Loader::new(source)))
                }
            })
            .into_response()
            .into_body();
        let mut waiting = Box::pin(body.frame());
        assert!(poll!(waiting.as_mut()).is_pending());
        directory
            .rename("demo", "1", "Waiting for authorization")
            .unwrap();
        assert!(poll!(waiting.as_mut()).is_pending());
        drop(waiting);
        drop(body);
        assert!(cancelled.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn sse_streams_over_a_real_http_connection_and_disconnects() {
        use std::io::{Read, Write};
        let app = application();
        let directory = app.api.directory.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app.router().unwrap()).await.unwrap();
        });
        let client = tokio::task::spawn_blocking(move || {
            let mut socket = std::net::TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let body = serde_json::json!({"documentId":schema::operations::person_changed::OPERATION.document_id(),"variables":{"id":"1"}}).to_string();
            write!(socket, "POST /graphql/stream HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nAccept: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut received = String::new();
            let mut buffer = [0; 4096];
            while !received.contains("Network update") {
                let count = socket.read(&mut buffer).unwrap();
                assert_ne!(count, 0);
                received.push_str(std::str::from_utf8(&buffer[..count]).unwrap());
            }
            assert!(received.starts_with("HTTP/1.1 200"));
            assert!(received.contains("text/event-stream"));
            assert!(received.contains("Network update"));
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while directory.1.lock().unwrap().len() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        directory.rename("demo", "1", "Network update").unwrap();
        client.await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while directory.1.lock().unwrap().len() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn sse_shutdown_completes_and_unregisters() {
        let app = application();
        let directory = app.api.directory.clone();
        let shutdown = app.shutdown.clone();
        let router = app.router().unwrap();
        let mut body = stream(
            &router,
            serde_json::json!({"documentId":schema::operations::person_changed::OPERATION.document_id(),"variables":{"id":"1"}}),
        )
        .await
        .into_body();
        let mut waiting = Box::pin(body.frame());
        assert!(poll!(waiting.as_mut()).is_pending());
        assert_eq!(directory.1.lock().unwrap().len(), 1);
        drop(waiting);
        shutdown.send_replace(true);
        complete(&mut body).await;
        assert_eq!(directory.1.lock().unwrap().len(), 0);
    }
}
