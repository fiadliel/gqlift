//! Handler composition, request borrowing, HTTP policy, and extension propagation.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, State},
    http::{Request, StatusCode, header},
    response::IntoResponse,
    routing::post,
};
use gqlift::{
    ResolverContext,
    input::{Input, InputError, InputErrorKind, Value, VariableValues},
    operation::{self, Error, ExecutionResult, ExecutionStatus, Registered},
    schema::Executable,
};
use gqlift_axum::{GraphqlRequest, GraphqlResponse, RouteOptions};
use gqlift_server::Resolver;
use tower::ServiceExt;

#[derive(Clone, Copy)]
enum Saved {
    Query,
    Subscription,
    Mutation,
}

impl Registered for Saved {
    const ALL: &'static [Self] = &[Self::Query, Self::Subscription, Self::Mutation];
    fn name(self) -> &'static str {
        match self {
            Self::Query => "Saved",
            Self::Subscription => "Watch",
            Self::Mutation => "Write",
        }
    }
    fn document_id(self) -> &'static str {
        self.name()
    }
    fn document(self) -> &'static str {
        match self {
            Self::Query => "query Saved { value }",
            Self::Subscription => "subscription Watch { value }",
            Self::Mutation => "mutation Write { value }",
        }
    }
    fn kind(self) -> operation::Kind {
        match self {
            Self::Query => operation::Kind::Query,
            Self::Subscription => operation::Kind::Subscription,
            Self::Mutation => operation::Kind::Mutation,
        }
    }
}

struct Api<'a> {
    suffix: &'a str,
    calls: &'a AtomicUsize,
}

struct Context<'a> {
    name: &'a str,
}

struct TestSchema;
impl gqlift::schema::Definition for TestSchema {
    type Operation = Saved;
}

impl<'a> Executable<Api<'a>> for TestSchema {
    type Request = Context<'a>;
    type Loaders = ();

    async fn run_registered_into(
        _operation: Self::Operation,
        api: &Api<'a>,
        context: gqlift::BorrowedResolverContext<'_, Self::Request, Self::Loaders>,
        variables: &(impl VariableValues + ?Sized),
        output: &mut Vec<u8>,
    ) -> Result<ExecutionResult, Error> {
        if let Some(budget) = context.options.budget {
            let items = match variables.get("value") {
                Ok(Input::Value(Value::Text(value))) if value == "budget_probe" => 100_001,
                _ => 1,
            };
            if !budget.list_items(items) {
                output.extend_from_slice(br#"{"data":null,"errors":[{"message":"List budget exhausted.","extensions":{"code":"execution_limit"}}]}"#);
                return Ok(ExecutionResult {
                    status: ExecutionStatus::FieldErrors,
                    cache_policy: gqlift::CachePolicy::NoStore,
                    vary: gqlift::Vary::new(),
                });
            }
        }
        let response_policy = gqlift::ResponsePolicy::new();
        let Input::Value(Value::Text(value)) = variables
            .get("value")
            .map_err(|source| Error::Input { source })?
        else {
            return Err(Error::Input {
                source: InputError::new(InputErrorKind::NonNull),
            });
        };
        if value == "pending" {
            // A timeout must drop borrowed work and discard both partial bytes
            // and any cache policy contributed before suspension.
            output.extend_from_slice(b"{\"data\":");
            response_policy.constrain_cache(gqlift::CachePolicy::public(
                std::time::Duration::from_secs(60),
            ));
            let _guard = std::mem::DropGuard::new(api.calls, |calls| {
                calls.fetch_add(1, Ordering::Relaxed);
            });
            std::future::pending::<()>().await;
        }
        if value == "slow" {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
        if value == "cache" {
            response_policy.constrain_cache(gqlift::CachePolicy::private(
                std::time::Duration::from_secs(30),
            ));
        }
        if value == "public" {
            response_policy.constrain_cache(gqlift::CachePolicy::public(
                std::time::Duration::from_secs(60),
            ));
        }
        if matches!(value.as_ref(), "vary" | "vary-partial") {
            response_policy.vary("Accept-Language").unwrap();
            response_policy.vary("ACCEPT").unwrap();
        }
        if value == "vary-any" {
            response_policy.vary("*").unwrap();
        }
        if value == "no-store" {
            response_policy.constrain_cache(gqlift::CachePolicy::NoStore);
        }
        if matches!(value.as_ref(), "partial" | "null-errors" | "vary-partial") {
            let data = if value == "partial" || value == "vary-partial" {
                serde_json::json!({"value":null})
            } else {
                serde_json::Value::Null
            };
            serde_json::to_writer(
                output,
                &serde_json::json!({
                    "data":data,
                    "errors":[{"message":"Value unavailable","path":["value"]}],
                }),
            )
            .map_err(|source| Error::Encoding { source })?;
            return Ok(ExecutionResult {
                status: ExecutionStatus::FieldErrors,
                cache_policy: gqlift::CachePolicy::public(std::time::Duration::from_secs(60)),
                vary: response_policy.vary_fields(),
            });
        }
        tokio::task::yield_now().await;
        api.calls.fetch_add(1, Ordering::Relaxed);
        serde_json::to_writer(
            output,
            &serde_json::json!({
                "data": {"value": format!("{}: {value}{}", context.request.name, api.suffix)}
            }),
        )
        .map(|()| ExecutionResult {
            status: ExecutionStatus::Success,
            cache_policy: response_policy.cache(),
            vary: response_policy.vary_fields(),
        })
        .map_err(|source| Error::Encoding { source })
    }
}

#[derive(Clone)]
struct AppState {
    resolver: Arc<Resolver<TestSchema>>,
    calls: Arc<AtomicUsize>,
    suffix: String,
}

#[derive(Clone)]
struct Metadata(String);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Outcome(&'static str);

async fn handler(
    State(state): State<AppState>,
    request: GraphqlRequest,
) -> Result<impl IntoResponse, StatusCode> {
    // An application-owned requirement, independent of GraphQL transport policy.
    let metadata = request
        .parts()
        .extensions
        .get::<Metadata>()
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let api = Api {
        suffix: &state.suffix,
        calls: &state.calls,
    };
    let context = ResolverContext {
        request: Context { name: &metadata.0 },
        loaders: (),
    };
    let response = if request.parts().extensions.get::<Budgeted>().is_some() {
        let budget =
            gqlift::execution::ExecutionBudget::new(gqlift::execution::ExecutionLimits::default());
        request
            .execute(&state.resolver, &api, context.with_budget(&budget))
            .await
    } else {
        request.execute(&state.resolver, &api, &context).await
    };
    Ok((Extension(Outcome("executed")), response))
}

fn app(limit: usize) -> (Router, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let state = AppState {
        resolver: Arc::new(Resolver::builder().capacity(0).build().unwrap()),
        calls: calls.clone(),
        suffix: "!".into(),
    };
    (
        Router::new()
            .route("/graphql", post(handler).get(handler))
            .layer(DefaultBodyLimit::max(limit))
            .with_state(state),
        calls,
    )
}

fn request(body: impl Into<Body>) -> Request<Body> {
    let mut request = Request::post("/graphql")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/graphql-response+json")
        .body(body.into())
        .unwrap();
    request.extensions_mut().insert(Metadata("Ada".into()));
    request
}

async fn json(response: axum::response::Response) -> serde_json::Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn duplicate_hosts_are_rejected_before_graphql_execution() {
    let (router, calls) = app(1024);
    for method in ["GET", "HEAD", "POST"] {
        for second in ["example.com", "other.example"] {
            let request = Request::builder()
                .method(method)
                .uri("/graphql?query=%7Bvalue%7D")
                .header(header::HOST, "example.com")
                .header(header::HOST, second)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"query":"{value}"}"#))
                .unwrap();
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            if method != "HEAD" {
                assert_eq!(
                    json(response).await["errors"][0]["extensions"]["code"],
                    "invalid_request"
                );
            }
        }
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[cfg(feature = "sse")]
#[tokio::test]
async fn duplicate_hosts_are_rejected_before_graphql_sse_setup() {
    use axum::extract::FromRequest;
    use gqlift_axum::GraphqlSseRequest;

    let request = Request::post("/graphql")
        .header(header::HOST, "example.com")
        .header(header::HOST, "other.example")
        .header(header::ACCEPT, "text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .unwrap();
    let response = GraphqlSseRequest::from_request(request, &())
        .await
        .unwrap_err()
        .into_response();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[cfg(feature = "ws")]
#[tokio::test]
async fn duplicate_hosts_are_rejected_before_graphql_websocket_upgrade() {
    use axum::extract::FromRequestParts;
    use gqlift_axum::GraphqlWebSocket;

    let (mut parts, ()) = Request::get("/graphql")
        .header(header::HOST, "example.com")
        .header(header::HOST, "other.example")
        .body(())
        .unwrap()
        .into_parts();
    let Err(response) = GraphqlWebSocket::from_request_parts(&mut parts, &()).await else {
        panic!("unexpected upgrade");
    };
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        json(response).await["errors"][0]["extensions"]["code"],
        "invalid_request"
    );
}

#[tokio::test]
async fn vary_dependencies_merge_with_accept_and_survive_errors_without_leaking() {
    let (router, _) = app(1024);
    for (value, accept, status, expected) in [
        ("vary", "application/json", 200, "accept, accept-language"),
        (
            "vary-partial",
            "application/json",
            200,
            "accept, accept-language",
        ),
        (
            "vary-partial",
            "application/graphql-response+json",
            294,
            "accept, accept-language",
        ),
        ("vary-any", "application/json", 200, "*"),
        ("hello", "application/json", 200, "accept"),
    ] {
        let body =
            serde_json::json!({"query":"query Saved { value }", "variables":{"value":value}});
        let mut request = request(body.to_string());
        request
            .headers_mut()
            .insert(header::ACCEPT, accept.parse().unwrap());
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(response.headers()[header::VARY], expected);
        assert_eq!(response.headers().get_all(header::VARY).iter().count(), 1);
        if value == "vary-partial" {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
    }
}

#[tokio::test]
async fn handler_borrows_state_and_http_extensions_across_execution_and_sets_response_extensions() {
    let (router, calls) = app(1024);
    let response = router
        .oneshot(request(
            r#"{"query":"query Saved { value }","operationName":"Saved","variables":{"value":"hello"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/graphql-response+json; charset=utf-8"
    );
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(response.headers()[header::VARY], "accept");
    assert_eq!(
        response.extensions().get::<Outcome>(),
        Some(&Outcome("executed"))
    );
    assert_eq!(
        json(response).await,
        serde_json::json!({"data":{"value":"Ada: hello!"}})
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn application_can_reject_missing_metadata_without_executing() {
    let (router, calls) = app(1024);
    let mut request = request(
        r#"{"query":"query Saved { value }","operationName":"Saved","variables":{"value":"hello"}}"#,
    );
    request.extensions_mut().clear();
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn context_router_builds_fresh_resources_after_extraction_and_honors_route_options() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let api = Api {
        suffix: "!",
        calls: &CALLS,
    };
    let resolver = Resolver::<TestSchema>::builder().build().unwrap();
    let router = gqlift_axum::router_with_context(api, resolver, |_, parts| {
        assert_eq!(parts.extensions.get::<Metadata>().unwrap().0, "Ada");
        let name = match parts.headers["x-user"].to_str().unwrap() {
            "ada" => "Ada",
            "grace" => "Grace",
            _ => panic!("unexpected user"),
        };
        ResolverContext::new(Context { name }, ())
    })
    .layer(Extension(
        RouteOptions::builder()
            .document_policy(gqlift_axum::DocumentPolicy::TrustedOnly)
            .build(),
    ))
    .layer(DefaultBodyLimit::max(128));

    let rejected = router
        .clone()
        .oneshot(request(" ".repeat(129)))
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::PAYLOAD_TOO_LARGE);
    for (user, expected) in [("ada", "Ada: hello!"), ("grace", "Grace: hello!")] {
        let body = r#"{"documentId":"Saved","variables":{"value":"hello"}}"#;
        let mut request = request(body);
        request
            .headers_mut()
            .insert("x-user", user.parse().unwrap());
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(json(response).await["data"]["value"], expected);
    }
}

#[tokio::test]
async fn operation_selection_restricts_http_ids_and_documents() {
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let resolver = Resolver::<TestSchema>::builder()
        .registered_operations([Saved::Query])
        .build()
        .unwrap();
    let router = gqlift_axum::router_with_context(
        Api {
            suffix: "!",
            calls: &CALLS,
        },
        resolver,
        |_, _| ResolverContext::new(Context { name: "Ada" }, ()),
    );
    for (body, code) in [
        (r#"{"documentId":"Write"}"#, "unknown_document"),
        (
            r#"{"query":"mutation Write { value }"}"#,
            "documents_disabled",
        ),
    ] {
        let response = router.clone().oneshot(request(body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            json(response).await["errors"][0]["extensions"]["code"],
            code
        );
    }
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);
    let response = router
        .oneshot(request(
            r#"{"documentId":"Saved","variables":{"value":"hello"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(json(response).await["data"]["value"], "Ada: hello!");
}

#[tokio::test]
async fn trusted_only_requires_ids_and_standard_accepts_text_or_ids() {
    let (router, calls) = app(1024);
    let named = r#"{"documentId":"Saved","variables":{"value":"hello"}}"#;
    for body in [
        r#"{"operationName":"Saved"}"#,
        r#"{"query":null,"operationName":"Saved","variables":{"value":"hello"}}"#,
    ] {
        let response = router.clone().oneshot(request(body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            json(response).await["errors"][0]["extensions"]["code"],
            "invalid_request"
        );
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    for body in [
        r#"{"query":"query Saved { value }","variables":{"value":"hello"}}"#,
        r#"{"query":"query Saved { value }","operationName":"Saved","variables":{"value":"hello"}}"#,
    ] {
        let response = router.clone().oneshot(request(body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(json(response).await["data"]["value"], "Ada: hello!");
    }
    let opted_in = router.layer(Extension(
        RouteOptions::builder()
            .document_policy(gqlift_axum::DocumentPolicy::TrustedOnly)
            .build(),
    ));
    let rejected = opted_in
        .clone()
        .oneshot(request(r#"{"query":"query Saved { value }"}"#))
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let response = opted_in.clone().oneshot(request(named)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["data"]["value"], "Ada: hello!");
    let response = opted_in
        .clone()
        .oneshot(get(
            "documentId=%53aved&operationName=&variables=%7B%22value%22%3A%22hello%22%7D",
        ))
        .await
        .unwrap();
    assert_eq!(json(response).await["data"]["value"], "Ada: hello!");
    let response = opted_in
        .oneshot(request(r#"{"documentId":"Unknown"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = json(response).await;
    assert_eq!(body["errors"].as_array().unwrap().len(), 1);
    assert_eq!(body["errors"][0]["extensions"]["code"], "unknown_document");
    assert!(body.get("data").is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

#[tokio::test]
async fn errors_keep_full_status_codes_for_both_media_types_and_do_not_execute() {
    let (router, calls) = app(1024);
    for accept in ["application/json", "application/graphql-response+json"] {
        for (body, expected, code) in [
            ("{", StatusCode::BAD_REQUEST, "invalid_request"),
            ("[]", StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            ("{}", StatusCode::UNPROCESSABLE_ENTITY, "invalid_request"),
            (
                r#"{"query":"query Saved { value }","operationName":"Saved","variables":[7]}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_request",
            ),
            (
                r#"{"query":"query Saved { value }","operationName":"Saved","extensions":[]}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_request",
            ),
            (
                r#"{"query":"query Saved { value }","operationName":"Unknown"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
                "unknown_operation",
            ),
            (
                r#"{"query":"query Saved { value }","operationName":"Saved"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
                "input_non_null",
            ),
            (
                r#"{"query":"{ value }"}"#,
                StatusCode::UNPROCESSABLE_ENTITY,
                "documents_disabled",
            ),
        ] {
            let mut request = request(body);
            request
                .headers_mut()
                .insert(header::ACCEPT, accept.parse().unwrap());
            let response = router.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{body} / {accept}");
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "application/graphql-response+json; charset=utf-8"
            );
            let body = json(response).await;
            assert!(body.get("data").is_none());
            assert_eq!(body["errors"][0]["extensions"]["code"], code);
        }
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn headers_are_checked_before_buffering_and_body_limit_rejections_are_graphql() {
    let (router, calls) = app(32);
    let mut unsupported = request(" ".repeat(33));
    unsupported
        .headers_mut()
        .insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
    let response = router.clone().oneshot(unsupported).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let mut unacceptable = request(" ".repeat(33));
    unacceptable
        .headers_mut()
        .insert(header::ACCEPT, "text/html".parse().unwrap());
    let response = router.clone().oneshot(unacceptable).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
    for accept in ["application/json", "application/graphql-response+json"] {
        let mut oversized = request(" ".repeat(33));
        oversized
            .headers_mut()
            .insert(header::ACCEPT, accept.parse().unwrap());
        let response = router.clone().oneshot(oversized).await.unwrap();
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/graphql-response+json; charset=utf-8"
        );
        assert_eq!(
            json(response).await["errors"][0]["extensions"]["code"],
            "body_too_large"
        );
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn body_limit_can_be_raised_above_axums_default() {
    let (router, _) = app(3 * 1024 * 1024);
    let body = format!(
        r#"{{"query":"query Saved {{ value }}","operationName":"Saved","variables":{{"value":"hello"}},"padding":"{}"}}"#,
        " ".repeat(2 * 1024 * 1024)
    );
    let response = router.oneshot(request(body)).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["data"]["value"], "Ada: hello!");
}

#[tokio::test]
async fn encoded_response_preserves_bytes_and_emits_execution_status_and_charset() {
    use gqlift_server::http::MediaType;

    for media in [MediaType::Graphql, MediaType::Json] {
        for (body, status) in [
            (
                r#"{"errors":[{"message":"denied"}]}"#,
                ExecutionStatus::RequestError,
            ),
            (r#"{"data":{"value":-0.0}}"#, ExecutionStatus::Success),
            (
                r#"{"data":{"value":null},"errors":[{"message":"failed"}]}"#,
                ExecutionStatus::FieldErrors,
            ),
            (
                r#"{"data":null,"errors":[{"message":"failed"}]}"#,
                ExecutionStatus::FieldErrors,
            ),
        ] {
            let response = GraphqlResponse::from(media.success(body.as_bytes().to_vec(), status))
                .into_response();
            assert_eq!(
                response.status().as_u16(),
                match status {
                    ExecutionStatus::Success => 200,
                    ExecutionStatus::RequestError => 403,
                    ExecutionStatus::FieldErrors =>
                        if media == MediaType::Graphql {
                            294
                        } else {
                            200
                        },
                }
            );
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                if status == ExecutionStatus::RequestError {
                    MediaType::Graphql
                } else {
                    media
                }
                .content_type()
            );
            let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            assert_eq!(bytes.as_ref(), body.as_bytes());
        }
    }
}

#[tokio::test]
async fn subscription_selection_rejects_transport_before_variable_coercion() {
    for accept in ["application/graphql-response+json", "application/json"] {
        for variables in ["{}", "{\"value\":null}", "{\"value\":\"hello\"}", "null"] {
            for named in [false, true] {
                let (app, calls) = app(4096);
                let query = if named {
                    "\"documentId\":\"Watch\","
                } else {
                    "\"query\":\"subscription Watch { value }\","
                };
                let mut request = request(format!(
                    "{{{query}\"operationName\":\"Watch\",\"variables\":{variables}}}"
                ));
                request
                    .headers_mut()
                    .insert(header::ACCEPT, accept.parse().unwrap());
                let response = app.oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
                assert_eq!(
                    json(response).await["errors"][0]["extensions"]["code"],
                    "subscription_requires_stream"
                );
                assert_eq!(calls.load(Ordering::Relaxed), 0);
            }
        }
    }
}

#[tokio::test]
async fn malformed_variable_envelopes_precede_operation_selection() {
    for accept in ["application/graphql-response+json", "application/json"] {
        for variables in ["[]", "17", "\"bad\"", "true"] {
            for name in ["Unknown", "Watch"] {
                let (app, calls) = app(4096);
                let mut request = request(format!(
                    "{{\"query\":\"subscription Watch {{ value }}\",\"operationName\":\"{name}\",\"variables\":{variables}}}"
                ));
                request
                    .headers_mut()
                    .insert(header::ACCEPT, accept.parse().unwrap());
                let response = app.oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
                assert_eq!(
                    json(response).await["errors"][0]["extensions"]["code"],
                    "invalid_request"
                );
                assert_eq!(calls.load(Ordering::Relaxed), 0);
            }
        }
    }
}

#[tokio::test]
async fn unknown_operation_precedes_coercion_of_values_in_a_valid_variable_object() {
    let (app, calls) = app(4096);
    let response = app.oneshot(request(r#"{"query":"query Saved { value }","operationName":"Unknown","variables":{"value":[]}}"#)).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        json(response).await["errors"][0]["extensions"]["code"],
        "unknown_operation"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn execution_policy_reaches_http_headers_without_leaking_to_next_request() {
    let (router, _) = app(1024);
    for (value, expected) in [("cache", "private, max-age=30"), ("hello", "no-store")] {
        let body =
            serde_json::json!({"query":"query Saved { value }", "variables":{"value":value}})
                .to_string();
        let response = router.clone().oneshot(request(body)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], expected);
        assert_eq!(response.headers()[header::VARY], "accept");
    }
}

fn get(parameters: &str) -> Request<Body> {
    let mut request = Request::get(format!("/graphql?{parameters}"))
        .header(header::ACCEPT, "application/graphql-response+json")
        .body(Body::empty())
        .unwrap();
    request.extensions_mut().insert(Metadata("Ada".into()));
    request
}

#[tokio::test]
async fn get_queries_decode_url_parameters_and_apply_response_policy() {
    let (router, calls) = app(1024);
    let response = router.oneshot(get("query=query+Saved+%7B+value+%7D&operationName=Saved&variables=%7B%22value%22%3A%22cache%22%7D")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, max-age=30"
    );
    assert_eq!(
        json(response).await,
        serde_json::json!({"data":{"value":"Ada: cache!"}})
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn get_rejects_mutations_before_binding_or_execution() {
    let (router, calls) = app(1024);
    let response = router
        .clone()
        .oneshot(get("documentId=Write&operationName=Write"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "POST");
    // Missing required variables must not hide the method rejection.
    let response = router
        .oneshot(get("query=mutation+Write+%7B+value+%7D"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "POST");
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn get_rejects_bad_parameters_and_streams_without_executing() {
    let (router, calls) = app(1024);
    for parameters in [
        "documentId=Saved&document%49d=Write",
        "documentId=Saved&query=x",
        "query=x&%71uery=y",
        "query=x&variables=%7B",
        "query=x&variables=%5B%5D",
        "query=x&extensions=1",
        "operationName=Saved",
        "query=subscription+Watch+%7B+value+%7D",
    ] {
        let response = router.clone().oneshot(get(parameters)).await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{parameters}"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn partial_success_uses_negotiated_media_and_keeps_legacy_200_uncacheable() {
    for (media, expected) in [
        ("application/graphql-response+json", 294),
        ("application/json", 200),
    ] {
        for value in ["partial", "null-errors"] {
            let (router, _) = app(1024);
            let router = router.layer(Extension(
                RouteOptions::builder()
                    .cache_policy(gqlift::CachePolicy::public(std::time::Duration::from_secs(
                        60,
                    )))
                    .build(),
            ));
            let mut request = request(
                serde_json::json!({
                    "query":"query Saved { value }", "variables":{"value":value},
                })
                .to_string(),
            );
            request
                .headers_mut()
                .insert(header::ACCEPT, media.parse().unwrap());
            let response = router.oneshot(request).await.unwrap();
            assert_eq!(response.status().as_u16(), expected);
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                format!("{media}; charset=utf-8")
            );
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let body = json(response).await;
            assert_eq!(body["errors"][0]["path"], serde_json::json!(["value"]));
            assert!(body.get("data").is_some());
            assert_eq!(body["data"].is_null(), value == "null-errors");
        }
    }
}

#[tokio::test]
async fn mutations_cannot_enable_http_caching() {
    let (router, _) = app(1024);
    let router = router.layer(Extension(
        RouteOptions::builder()
            .cache_policy(gqlift::CachePolicy::public(std::time::Duration::from_secs(
                60,
            )))
            .build(),
    ));
    let response = router
        .oneshot(request(
            r#"{"query":"mutation Write { value }","variables":{"value":"cache"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
}

#[derive(Clone)]
struct Budgeted;

#[tokio::test]
async fn cache_policy_joins_api_floor_credentials_and_resolver_contributions() {
    use std::time::Duration;

    use gqlift::CachePolicy;
    let bearer = Some(("authorization", "Bearer test"));
    let session = Some(("cookie", "session=abc"));
    let preference = Some(("cookie", "theme=dark"));
    let public = CachePolicy::public(Duration::from_secs(20));
    let cases = [
        (
            CachePolicy::Unspecified,
            None,
            "public",
            "public, max-age=60",
        ),
        (
            CachePolicy::Unspecified,
            bearer,
            "public",
            "private, max-age=60",
        ),
        (CachePolicy::Unspecified, bearer, "hello", "no-store"),
        (CachePolicy::PrivateOnly, None, "hello", "no-store"),
        (
            CachePolicy::PrivateOnly,
            None,
            "public",
            "private, max-age=60",
        ),
        (public, bearer, "hello", "private, max-age=20"),
        (public, None, "hello", "public, max-age=20"),
        (
            CachePolicy::private(Duration::from_secs(20)),
            None,
            "public",
            "private, max-age=20",
        ),
        (
            CachePolicy::private(Duration::from_secs(120)),
            None,
            "public",
            "private, max-age=60",
        ),
        (public, None, "no-store", "no-store"),
        (CachePolicy::NoStore, None, "public", "no-store"),
        (
            CachePolicy::Unspecified,
            session,
            "public",
            "private, max-age=60",
        ),
        (public, preference, "hello", "private, max-age=20"),
        (CachePolicy::Unspecified, session, "hello", "no-store"),
        (CachePolicy::NoStore, session, "public", "no-store"),
    ];
    for budgeted in [false, true] {
        for is_get in [false, true] {
            for (floor, credential, value, expected) in cases {
                let (router, calls) = app(1024);
                let router = router.layer(Extension(
                    RouteOptions::builder().cache_policy(floor).build(),
                ));
                let mut request = if is_get {
                    get(&format!(
                        "query=query+Saved+%7B+value+%7D&variables=%7B%22value%22%3A%22{value}%22%7D"
                    ))
                } else {
                    request(serde_json::json!({"query":"query Saved { value }", "variables":{"value":value}}).to_string())
                };
                if let Some((name, value)) = credential {
                    request.headers_mut().insert(name, value.parse().unwrap());
                }
                if budgeted {
                    request.extensions_mut().insert(Budgeted);
                }
                let response = router.oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                assert_eq!(
                    response.headers()[header::CACHE_CONTROL],
                    expected,
                    "floor={floor:?}, credential={credential:?}, value={value}, budgeted={budgeted}, get={is_get}"
                );
                assert_eq!(calls.load(Ordering::Relaxed), 1);
            }
        }
    }
}

#[tokio::test]
async fn private_cache_predicate_replaces_only_the_cookie_check() {
    #[derive(Clone)]
    struct VerifiedClaims;

    let options = RouteOptions::builder()
        .private_cache_when(|parts| {
            assert!(!parts.headers.contains_key(header::AUTHORIZATION));
            parts.extensions.get::<VerifiedClaims>().is_some()
        })
        .build();
    let (router, _) = app(1024);
    let router = router.layer(Extension(options));
    for (value, claims, credential, expected) in [
        ("public", true, None, "private, max-age=60"),
        (
            "public",
            false,
            Some(("cookie", "theme=dark")),
            "public, max-age=60",
        ),
        (
            "public",
            false,
            Some(("authorization", "Bearer test")),
            "private, max-age=60",
        ),
        ("hello", true, None, "no-store"),
        ("no-store", false, None, "no-store"),
        ("cache", false, None, "private, max-age=30"),
    ] {
        let mut req = request(
            serde_json::json!({
                "query":"query Saved { value }", "variables":{"value":value}
            })
            .to_string(),
        );
        if claims {
            req.extensions_mut().insert(VerifiedClaims);
        }
        if let Some((name, value)) = credential {
            req.headers_mut().insert(name, value.parse().unwrap());
        }
        let response = router.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], expected);
    }
}

#[tokio::test]
async fn head_matches_get_status_and_headers_without_a_body() {
    for budgeted in [false, true] {
        for (parameters, expected, executed) in [
            (
                "query=query+Saved+%7B+value+%7D&variables=%7B%22value%22%3A%22public%22%7D",
                StatusCode::OK,
                2,
            ),
            (
                "query=mutation+Write+%7B+value+%7D",
                StatusCode::METHOD_NOT_ALLOWED,
                0,
            ),
            (
                "query=query+Saved+%7B+value+%7D",
                StatusCode::UNPROCESSABLE_ENTITY,
                0,
            ),
            ("query=x&variables=%7B", StatusCode::UNPROCESSABLE_ENTITY, 0),
        ] {
            let (router, calls) = app(1024);
            let mut responses = Vec::new();
            for method in [axum::http::Method::GET, axum::http::Method::HEAD] {
                let mut request = get(parameters);
                *request.method_mut() = method;
                request
                    .headers_mut()
                    .insert(header::AUTHORIZATION, "Bearer test".parse().unwrap());
                if budgeted {
                    request.extensions_mut().insert(Budgeted);
                }
                responses.push(router.clone().oneshot(request).await.unwrap());
            }
            let head = responses.pop().unwrap();
            let get = responses.pop().unwrap();
            assert_eq!(head.status(), expected);
            assert_eq!(head.status(), get.status());
            assert_eq!(head.headers(), get.headers());
            if expected == StatusCode::OK {
                assert_eq!(head.headers()[header::CACHE_CONTROL], "private, max-age=60");
            }
            if expected == StatusCode::METHOD_NOT_ALLOWED {
                assert_eq!(head.headers()[header::ALLOW], "POST");
            }
            assert!(
                to_bytes(head.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert!(
                !to_bytes(get.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(calls.load(Ordering::Relaxed), executed);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn configured_timeouts_cancel_work_and_return_uncacheable_errors() {
    use std::time::Duration;

    for budgeted in [false, true] {
        for accept in ["application/json", "application/graphql-response+json"] {
            for method in ["POST", "GET", "HEAD"] {
                let (router, cancelled) = app(1024);
                let router = router.layer(Extension(
                    RouteOptions::builder()
                        .timeout(Duration::from_secs(1))
                        .limits(gqlift::execution::ExecutionLimits::default())
                        .build(),
                ));
                let mut request = if method == "POST" {
                    request(r#"{"query":"query Saved { value }","variables":{"value":"pending"}}"#)
                } else {
                    let mut request = get(
                        "query=query+Saved+%7B+value+%7D&variables=%7B%22value%22%3A%22pending%22%7D",
                    );
                    *request.method_mut() = method.parse().unwrap();
                    request
                };
                request
                    .headers_mut()
                    .insert(header::ACCEPT, accept.parse().unwrap());
                if budgeted {
                    request.extensions_mut().insert(Budgeted);
                }
                let response = router.oneshot(request).await.unwrap();
                assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
                assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
                assert_eq!(response.headers()[header::VARY], "accept");
                assert_eq!(
                    response.headers()[header::CONTENT_TYPE],
                    "application/graphql-response+json; charset=utf-8"
                );
                assert_eq!(cancelled.load(Ordering::Relaxed), 1);
                if method == "HEAD" {
                    assert!(
                        to_bytes(response.into_body(), usize::MAX)
                            .await
                            .unwrap()
                            .is_empty()
                    );
                } else {
                    let body = json(response).await;
                    assert_eq!(body["errors"][0]["extensions"]["code"], "execution_timeout");
                    assert!(body.get("data").is_none());
                }
            }
        }
    }
}

#[tokio::test]
async fn configured_limits_create_fresh_budgets_and_allow_explicit_overrides() {
    use gqlift::execution::ExecutionLimits;

    for limit in [0, 1] {
        for explicit in [false, true] {
            let (router, calls) = app(1024);
            let router = router.layer(Extension(
                RouteOptions::builder()
                    .limits(ExecutionLimits::builder().max_list_items(limit).build())
                    .build(),
            ));
            for _ in 0..2 {
                let mut request =
                    request(r#"{"query":"query Saved { value }","variables":{"value":"hello"}}"#);
                if explicit {
                    request.extensions_mut().insert(Budgeted);
                }
                let response = router.clone().oneshot(request).await.unwrap();
                if limit == 0 && !explicit {
                    assert_eq!(response.status().as_u16(), 294);
                    assert_eq!(
                        json(response).await["errors"][0]["extensions"]["code"],
                        "execution_limit"
                    );
                } else {
                    assert_eq!(response.status(), StatusCode::OK);
                    assert_eq!(json(response).await["data"]["value"], "Ada: hello!");
                }
            }
            assert_eq!(
                calls.load(Ordering::Relaxed),
                if limit == 0 && !explicit { 0 } else { 2 }
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn configured_timeouts_preserve_success_errors_cache_policy_and_method_checks() {
    use std::time::Duration;

    let (router, calls) = app(1024);
    let router = router.layer(Extension(
        RouteOptions::builder()
            .document_policy(gqlift_axum::DocumentPolicy::TrustedOnly)
            .cache_policy(gqlift::CachePolicy::PrivateOnly)
            .timeout(Duration::from_secs(1))
            .limits(gqlift::execution::ExecutionLimits::default())
            .build(),
    ));
    for (body, expected) in [
        (
            r#"{"documentId":"Saved","variables":{"value":"public"}}"#,
            StatusCode::OK,
        ),
        (
            r#"{"query":"query Saved { value }"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (r#"{"query":"unknown"}"#, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let response = router.clone().oneshot(request(body)).await.unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            if expected == StatusCode::OK {
                "private, max-age=60"
            } else {
                "no-store"
            }
        );
    }
    let response = router.oneshot(get("documentId=Write")).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "POST");
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn default_route_options_enforce_timeout_and_limits_unless_disabled() {
    // Without any RouteOptions extension, the default 30-second timeout and
    // ExecutionLimits::default() apply automatically.
    let (default_router, calls) = app(1024);
    let timed_out = default_router
        .clone()
        .oneshot(request(
            r#"{"query":"query Saved { value }","variables":{"value":"pending"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(timed_out.status(), StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(
        json(timed_out).await["errors"][0]["extensions"]["code"],
        "execution_timeout"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let limited = default_router
        .oneshot(request(
            r#"{"query":"query Saved { value }","variables":{"value":"budget_probe"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(limited.status().as_u16(), 294);
    assert_eq!(
        json(limited).await["errors"][0]["extensions"]["code"],
        "execution_limit"
    );

    // RouteOptions::without_limits_and_timeout() disables both the timeout and the budget.
    let (uncapped_router, calls) = app(1024);
    let uncapped_router =
        uncapped_router.layer(Extension(RouteOptions::without_limits_and_timeout()));
    let slow = uncapped_router
        .clone()
        .oneshot(request(
            r#"{"query":"query Saved { value }","variables":{"value":"slow"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(slow.status(), StatusCode::OK);
    assert_eq!(json(slow).await["data"]["value"], "Ada: slow!");

    let unlimited = uncapped_router
        .oneshot(request(
            r#"{"query":"query Saved { value }","variables":{"value":"budget_probe"}}"#,
        ))
        .await
        .unwrap();
    assert_eq!(unlimited.status(), StatusCode::OK);
    assert_eq!(json(unlimited).await["data"]["value"], "Ada: budget_probe!");
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}
