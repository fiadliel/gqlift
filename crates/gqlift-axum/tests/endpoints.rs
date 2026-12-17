//! Optional fixed-endpoint extraction, policy, and overridable HTTP defaults.
#![cfg(feature = "openapi")]

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, State},
    http::{Request, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{any, post},
};
use gqlift::{
    CachePolicy, ResolverContext,
    contract::{EndpointInput, Execute, ExecutionError, Operation, OperationType, ResponseFields},
    execution::{ExecutionBudget, ExecutionLimits},
    input::{InputError, InputErrorKind},
};
use gqlift_axum::{
    EndpointError, EndpointErrorDetails, EndpointErrorFormat, EndpointErrorKind,
    EndpointErrorPolicy, EndpointErrorPolicyExt, EndpointProblem, EndpointRequest,
    EndpointResponse, RouteOptions,
};
use gqlift_openapi::Endpoint;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn inspect(request: EndpointRequest) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        json!({
            "path": request.path(), "query": request.query(),
            "body": request.body().map(|bytes| gqlift::input::parse_json(bytes).unwrap()),
            "method": request.parts().method.as_str(),
        })
        .to_string(),
    )
        .into_response()
}

async fn custom(request: Result<EndpointRequest, EndpointError>) -> Response {
    match request {
        Ok(_) => StatusCode::OK.into_response(),
        Err(error) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"original":error.status().as_u16()}).to_string(),
        )
            .into_response(),
    }
}

async fn response(
    app: Router,
    request: Request<Body>,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let response = app.oneshot(request).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    (
        parts.status,
        parts.headers,
        if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        },
    )
}

#[tokio::test]
async fn extractor_preserves_decoded_pairs_and_optional_body() {
    use gqlift_openapi::Method;
    for declared in [Method::Post, Method::Put, Method::Patch, Method::Delete] {
        let method = declared.as_str();
        let app = Router::new().route(
            "/items/{id}",
            gqlift_axum::endpoint_route(declared, inspect),
        );
        let (status, _, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri(
                    "/items/a%2Fb?tag=a%2Cb&tag=&label=hello+there&label=%E2%9C%93&token=a%26b%3Dc",
                )
                .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
                .body(Body::from(r#"{"enabled":true}"#))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            json!({"path":[["id","a/b"]],"query":[["tag","a,b"],["tag",""],["label","hello there"],["label","✓"],["token","a&b=c"]],"body":{"enabled":true},"method":method})
        );
        let (status, _, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri("/items/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["body"].is_null());
    }
}

#[tokio::test]
async fn endpoint_preflight_preserves_empty_bodies_and_checks_headers_before_buffering() {
    let app = Router::new()
        .route("/items/{id}", any(inspect))
        .layer(DefaultBodyLimit::max(1));
    let post = || Request::post("/items/1").header(header::CONTENT_TYPE, "text/plain");
    let duplicate = post()
        .header(header::HOST, "example.test")
        .header(header::HOST, "example.test")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        response(app.clone(), duplicate).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        response(app.clone(), post().body(Body::empty()).unwrap())
            .await
            .0,
        StatusCode::OK
    );
    let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(""), Ok("abc")]);
    for body in [Body::from("abc"), Body::from_stream(stream)] {
        assert_eq!(
            response(app.clone(), post().body(body).unwrap()).await.0,
            StatusCode::UNSUPPORTED_MEDIA_TYPE
        );
    }
}

#[tokio::test]
async fn extraction_errors_are_safe_json_and_can_be_overridden() {
    let app = Router::new()
        .route("/items/{id}", any(inspect))
        .layer(DefaultBodyLimit::max(16));
    for (method, uri, content_type, body, expected) in [
        (
            "POST",
            "/items/1",
            "application/json",
            "{",
            StatusCode::BAD_REQUEST,
        ),
        (
            "POST",
            "/items/1",
            "text/plain",
            "{}",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            "POST",
            "/items/1",
            "application/json",
            "{\"long\":\"1234567890\"}",
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            "POST",
            "/items/%FF",
            "application/json",
            "{}",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let malformed_json = body == "{";
        let (status, headers, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from(body))
                .unwrap(),
        )
        .await;
        assert_eq!(status, expected);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let mut expected = json!({"status":status.as_u16(),"type":"about:blank","title":status.canonical_reason().unwrap()});
        if malformed_json {
            let detail = "Request body must contain valid JSON: EOF while parsing an object at line 1 column 1.";
            expected["detail"] = json!(detail);
            expected["errors"] = json!([{"detail":detail, "code":"invalid_json", "path":["body"]}]);
        }
        assert_eq!(body, expected);
    }
    for path in ["/items/%", "/items/%A", "/items/%XX"] {
        let (status, _, _) = response(
            app.clone(),
            Request::post(path).body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    for query in [
        "tag=%FF",
        "%FF=value",
        "tag=%C3%28",
        "tag=%",
        "tag=%A",
        "tag=%XX",
    ] {
        let (status, _, body) = response(
            app.clone(),
            Request::post(format!("/items/1?{query}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["title"], "Bad Request");
    }
    let app = Router::new().route("/custom", post(custom));
    let (status, _, body) = response(
        app,
        Request::post("/custom")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body, json!({"original":400}));
}

const QUERY: Operation = Operation {
    name: "Fixed",
    description: None,
    kind: gqlift::operation::Kind::Query,
    request_policy: false,
    variables: &[],
    documentation: gqlift::contract::Documentation::EMPTY,
    scalars: &[],
    fields: &[],
};
const MUTATION: Operation = Operation {
    kind: gqlift::operation::Kind::Mutation,
    ..QUERY
};
struct Fixed<const MUTATION: bool>;
struct Data<const MUTATION: bool>;
#[derive(Default)]
struct Api {
    calls: AtomicUsize,
    dropped: AtomicUsize,
    pending: bool,
    vary: gqlift::Vary,
}
impl<const MUT: bool> OperationType for Fixed<MUT> {
    const CONTRACT: &'static Operation = if MUT { &MUTATION } else { &QUERY };
    type Inputs<'a> = ();
    fn decode(variables: &(impl EndpointInput + ?Sized)) -> Result<(), InputError> {
        variables.validate_for(Self::CONTRACT.variables)
    }
}
impl<const MUT: bool> ResponseFields for Data<MUT> {
    type Op = Fixed<MUT>;
    const CONTRACT: &'static Operation = <Fixed<MUT> as OperationType>::CONTRACT;
    fn encode_field(
        &self,
        _: &str,
        _: &mut gqlift::wiring::output::Buffer<'_>,
    ) -> Option<Result<(), gqlift::wiring::output::Aborted>> {
        None
    }
}
impl<const MUT: bool> gqlift::execution::Completed<'_> for Data<MUT> {
    fn encode_data(
        &self,
        output: &mut gqlift::wiring::output::Buffer<'_>,
    ) -> Result<(), gqlift::wiring::output::Aborted> {
        output.extend_from_slice(b"null")
    }
    fn take_errors(
        &mut self,
        _: &mut Vec<gqlift::FieldError>,
        _on_error: gqlift::execution::ErrorBehavior,
    ) -> gqlift::wiring::output::CompletionStatus {
        gqlift::wiring::output::CompletionStatus::Complete
    }
}
impl<const MUT: bool> Execute<Api> for Fixed<MUT> {
    type Request = ();
    type Loaders = ();
    type Storage = ();
    type Data<'a> = Data<MUT>;
    fn execute<'a>(
        _: &'a Api,
        _: gqlift::BorrowedResolverContext<'a, (), ()>,
        (): &'a (),
        (): &'a mut (),
    ) -> impl Future<Output = gqlift::Response<'a, Self::Data<'a>>> + Send + 'a
    where
        Api: 'a,
        Self::Request: 'a,
        Self::Loaders: 'a,
        Self::Storage: 'a,
    {
        std::future::ready(gqlift::wiring::completed(
            Data::<MUT>,
            Vec::new(),
            gqlift::wiring::output::CompletionStatus::Complete,
        ))
    }
    #[allow(
        clippy::manual_async_fn,
        reason = "Match the generated execution bridge's lifetime and Send contract."
    )]
    fn run_into<'a>(
        api: &'a Api,
        context: gqlift::BorrowedResolverContext<'a, (), ()>,
        variables: &'a (impl EndpointInput + ?Sized),
        encoding: gqlift::contract::EndpointEncoding<'a>,
    ) -> impl Future<Output = Result<gqlift::contract::EncodedEndpoint, ExecutionError>> + Send + 'a
    where
        Api: 'a,
        Self::Request: 'a,
        Self::Loaders: 'a,
    {
        let budget = context.options.budget;
        let output = encoding.output;
        async move {
            variables
                .validate_for(Self::CONTRACT.variables)
                .map_err(|source| ExecutionError::Input { source })?;
            api.calls.fetch_add(1, Ordering::Relaxed);
            if api.pending {
                let _guard = std::mem::DropGuard::new(&api.dropped, |dropped| {
                    dropped.fetch_add(1, Ordering::Relaxed);
                });
                std::future::pending::<()>().await;
            }
            if budget.is_some_and(|budget| !budget.list_items(1)) {
                return Err(ExecutionError::Fields {
                    errors: vec![gqlift::FieldError {
                        error: gqlift::ResolverError::from_code("execution_limit"),
                        path: Vec::new(),
                        locations: Vec::new(),
                    }],
                });
            }
            output.extend_from_slice(b"{\"ok\":true}");
            Ok(gqlift::contract::EncodedEndpoint {
                cache_policy: CachePolicy::public(Duration::from_secs(60)),
                vary: api.vary.clone(),
                typename: None,
                is_null: false,
            })
        }
    }
}

async fn execute<const MUT: bool>(
    State(api): State<Arc<Api>>,
    request: EndpointRequest,
) -> Result<EndpointResponse, EndpointError> {
    let endpoint = Endpoint::<Fixed<MUT>>::new("/fixed", &[]).unwrap();
    let context: ResolverContext = ResolverContext::default();
    request.execute(&endpoint, &*api, &context).await
}

async fn execute_declared<const MUT: bool>(
    State(state): State<Arc<(Api, gqlift_openapi::Method)>>,
    request: EndpointRequest,
) -> Result<EndpointResponse, EndpointError> {
    let endpoint = Endpoint::<Fixed<MUT>>::new("/fixed", &[])
        .unwrap()
        .with_method(state.1)
        .unwrap();
    request
        .execute(&endpoint, &state.0, &ResolverContext::<(), ()>::default())
        .await
}

#[tokio::test]
async fn declared_get_and_post_work_without_helper_markers_and_reject_other_methods() {
    use gqlift_openapi::Method;
    for (declared, mutation) in [
        (Method::Get, false),
        (Method::Post, false),
        (Method::Post, true),
    ] {
        let state = Arc::new((Api::default(), declared));
        let route = if mutation {
            any(execute_declared::<true>)
        } else {
            any(execute_declared::<false>)
        };
        let app = Router::new()
            .route("/fixed", route)
            .with_state(Arc::clone(&state));
        for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "QUERY"] {
            let accepted = match declared {
                Method::Get => matches!(method, "GET" | "HEAD"),
                _ => method == "POST",
            };
            let (status, headers, _) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(
                status,
                if accepted {
                    StatusCode::OK
                } else {
                    StatusCode::METHOD_NOT_ALLOWED
                }
            );
            if !accepted {
                assert_eq!(
                    headers[header::ALLOW],
                    if declared == Method::Get {
                        "GET, HEAD"
                    } else {
                        "POST"
                    }
                );
            }
        }
        assert_eq!(
            state.0.calls.load(Ordering::Relaxed),
            if declared == Method::Get { 2 } else { 1 }
        );
    }
}

#[tokio::test]
async fn declared_write_methods_still_require_helper_registration() {
    use gqlift_openapi::Method;
    for declared in [Method::Put, Method::Patch, Method::Delete] {
        let state = Arc::new((Api::default(), declared));
        let app = Router::new()
            .route("/fixed", any(execute_declared::<true>))
            .with_state(Arc::clone(&state));
        let (status, headers, body) = response(
            app,
            Request::builder()
                .method(declared.as_str())
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!headers.contains_key(header::ALLOW));
        assert_eq!(body["status"], 500);
        assert_eq!(state.0.calls.load(Ordering::Relaxed), 0);
    }
}

#[tokio::test]
async fn declared_success_statuses_reach_shared_handlers_and_preserve_error_mapping() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};

    for status in [200, 201, 202, 203, 299] {
        let handler = EndpointHandler::new(
            |api: &Arc<Api>| api.as_ref(),
            |_: &Arc<Api>, _: &axum::http::request::Parts| {
                Ok::<_, std::convert::Infallible>(ResolverContext::<(), ()>::default())
            },
        );
        let mut routes = EndpointRouter::builder()
            .document(Document::new("Statuses", "1"))
            .build()
            .unwrap();
        let endpoint = Endpoint::<Fixed<true>>::new("/fixed", &[])
            .unwrap()
            .with_method(Method::Post)
            .unwrap()
            .with_responses(vec![gqlift_openapi::Response::json(status)])
            .unwrap();
        routes.route_with(endpoint, &handler).call().unwrap();
        let app = routes
            .into_router()
            .unwrap()
            .with_state(Arc::new(Api::default()));
        let (actual, headers, body) = response(
            app.clone(),
            Request::post("/fixed").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(actual.as_u16(), status);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body, json!({"ok":true}));
        let (_, _, document) = response(
            app.clone(),
            Request::get("/openapi.json").body(Body::empty()).unwrap(),
        )
        .await;
        assert!(document["paths"]["/fixed"]["post"]["responses"][status.to_string()].is_object());
        if status != 200 {
            assert!(
                document["paths"]["/fixed"]["post"]["responses"]
                    .get("200")
                    .is_none()
            );
        }
        let (actual, _, body) = response(
            app,
            Request::post("/fixed")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{"))
                .unwrap(),
        )
        .await;
        assert_eq!(actual, StatusCode::BAD_REQUEST);
        assert_eq!(body["status"], 400);
    }
}

#[tokio::test]
async fn response_alternatives_select_status_and_headers_after_execution() {
    use gqlift_openapi::{Document, Method, Response as DeclaredResponse};
    async fn upsert(
        State(api): State<Arc<Api>>,
        Extension(endpoint): Extension<Arc<Endpoint<Fixed<true>>>>,
        request: EndpointRequest,
    ) -> Result<EndpointResponse, EndpointError> {
        let output = request
            .run(
                &endpoint,
                api.as_ref(),
                &ResolverContext::<(), ()>::default(),
            )
            .await?;
        let status = request.parts().headers["outcome"]
            .to_str()
            .unwrap()
            .parse::<u16>()
            .unwrap();
        let mut headers = axum::http::HeaderMap::new();
        if status == 201 {
            headers.insert(header::LOCATION, "/fixed/1".parse().unwrap());
        }
        request
            .respond(&endpoint, output)
            .status(status)
            .headers(headers)
            .call()
    }
    let api = Arc::new(Api::default());
    let mut routes = gqlift_axum::EndpointRouter::builder()
        .document(Document::new("Outcomes", "1"))
        .build()
        .unwrap();
    let endpoint = Endpoint::<Fixed<true>>::new("/fixed", &[])
        .unwrap()
        .with_method(Method::Put)
        .unwrap()
        .with_responses(vec![
            DeclaredResponse::json(200),
            DeclaredResponse::json(201).header(
                "Location",
                json!({"required":true,"schema":{"type":"string"}}),
            ),
            DeclaredResponse::empty(204),
        ])
        .unwrap();
    routes.route(endpoint, upsert).call().unwrap();
    let app = routes.into_router().unwrap().with_state(Arc::clone(&api));
    for status in [200, 201, 204, 202] {
        let (actual, headers, body) = response(
            app.clone(),
            Request::put("/fixed")
                .header("outcome", status.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(actual.as_u16(), if status == 202 { 500 } else { status });
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(headers.contains_key(header::LOCATION), status == 201);
        if status == 204 {
            assert_eq!(body, Value::Null);
            assert!(!headers.contains_key(header::CONTENT_TYPE));
        } else if status == 202 {
            assert_eq!(body["status"], 500);
        } else {
            assert_eq!(body, json!({"ok":true}));
        }
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 4);
    let (_, _, document) = response(
        app,
        Request::get("/openapi.json").body(Body::empty()).unwrap(),
    )
    .await;
    let responses = &document["paths"]["/fixed"]["put"]["responses"];
    assert_eq!(responses["200"]["content"], responses["201"]["content"]);
    assert_eq!(responses["201"]["headers"]["Location"]["required"], true);
    assert!(responses["204"].get("content").is_none());
    assert!(responses.get("202").is_none());
}

#[tokio::test]
async fn bodyless_statuses_omit_content_length_on_the_http1_wire() {
    use gqlift_openapi::Method;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    async fn handler(request: EndpointRequest) -> Result<EndpointResponse, EndpointError> {
        let path = request.parts().uri.path();
        let endpoint = Endpoint::<Fixed<false>>::new(path, &[])
            .unwrap()
            .with_method(Method::Get)
            .unwrap();
        let endpoint = if path == "/empty" {
            endpoint
                .with_responses(vec![gqlift_openapi::Response::empty(204)])
                .unwrap()
        } else {
            endpoint.with_conditional_get()
        };
        request
            .execute(
                &endpoint,
                &Api::default(),
                &ResolverContext::<(), ()>::default(),
            )
            .await
    }

    let app = Router::new()
        .route("/empty", any(handler))
        .route("/fixed", any(handler));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for method in ["GET", "HEAD"] {
        for (path, condition, status) in
            [("/empty", "", 204), ("/fixed", "If-None-Match: *\r\n", 304)]
        {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            let request = format!(
                "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{condition}Connection: close\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut response))
                .await
                .unwrap()
                .unwrap();
            let (head, body) = response.split_once("\r\n\r\n").unwrap();
            assert!(
                head.starts_with(&format!("HTTP/1.1 {status} ")),
                "{response}"
            );
            assert_eq!(body, "");
            let headers = head.to_ascii_lowercase();
            assert!(!headers.contains("\r\ncontent-length:"), "{method} {head}");
            assert!(
                !headers.contains("\r\ntransfer-encoding:"),
                "{method} {head}"
            );
        }
    }
    server.abort();
}

#[tokio::test]
async fn conditional_get_and_head_preserve_validators_vary_and_cache_constraints() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_: &Arc<Api>, _: &axum::http::request::Parts| {
            Ok::<_, std::convert::Infallible>(ResolverContext::<(), ()>::default())
        },
    );
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Conditional", "1"))
        .build()
        .unwrap();
    let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[])
        .unwrap()
        .with_method(Method::Get)
        .unwrap()
        .with_vary(&["Accept-Language"])
        .unwrap()
        .with_conditional_get();
    routes.route_with(endpoint, &handler).call().unwrap();
    let mut vary = gqlift::Vary::new();
    vary.insert("X-Tenant").unwrap();
    let api = Arc::new(Api {
        vary,
        ..Api::default()
    });
    let app = routes.into_router().unwrap().with_state(Arc::clone(&api));
    let (status, first, body) = response(
        app.clone(),
        Request::get("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"ok":true}));
    assert_eq!(first[header::CACHE_CONTROL], "public, max-age=60");
    let etag = first[header::ETAG].to_str().unwrap();
    assert!(etag.starts_with("W/\""));
    for (condition, status) in [
        (etag.to_owned(), 304),
        (etag[2..].to_owned(), 304),
        (format!("\"other\", {etag}"), 304),
        ("*".into(), 304),
        ("\"other\"".into(), 200),
        (format!("{etag}, *"), 200),
    ] {
        for method in ["GET", "HEAD"] {
            let (actual, headers, body) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed")
                    .header(header::IF_NONE_MATCH, &condition)
                    .header(header::AUTHORIZATION, "Bearer tenant")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(actual.as_u16(), status, "{method} {condition}");
            assert_eq!(headers[header::ETAG], etag);
            assert_eq!(headers[header::VARY], "accept-language, x-tenant");
            assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=60");
            if status == 304 {
                assert!(body.is_null());
                assert!(!headers.contains_key(header::CONTENT_TYPE));
                assert!(!headers.contains_key(header::CONTENT_LENGTH));
            } else if method == "HEAD" {
                assert!(body.is_null());
                assert_eq!(
                    headers[header::CONTENT_LENGTH],
                    first[header::CONTENT_LENGTH]
                );
            } else {
                assert_eq!(body, json!({"ok":true}));
            }
        }
    }
    // A failed extraction is never replaced by a cache hit.
    let (status, headers, _) = response(
        app,
        Request::get("/fixed")
            .header(header::IF_NONE_MATCH, "*")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert!(!headers.contains_key(header::ETAG));
    assert_eq!(api.calls.load(Ordering::Relaxed), 13);
}

#[test]
fn http_validation_tracks_changes_to_previously_validated_endpoints() {
    use gqlift_openapi::{Method, Response};

    let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[]).unwrap();
    assert!(endpoint.has_automatic_response());
    let endpoint = endpoint.with_conditional_get();
    assert!(endpoint.validate_http().is_err());
    assert!(!endpoint.has_automatic_response());

    let endpoint = endpoint.with_method(Method::Get).unwrap();
    endpoint.validate_http().unwrap();
    assert!(endpoint.has_automatic_response());
    let endpoint = endpoint.with_responses(vec![Response::empty(204)]).unwrap();
    assert!(!endpoint.has_automatic_response());
    assert!(endpoint.validate_http().is_err());
}

#[tokio::test]
async fn automatic_execution_rejects_ambiguous_responses_before_mutation() {
    async fn ambiguous(
        State(api): State<Arc<Api>>,
        request: EndpointRequest,
    ) -> Result<EndpointResponse, EndpointError> {
        let endpoint = Endpoint::<Fixed<true>>::new("/fixed", &[]).unwrap();
        assert!(endpoint.has_automatic_response());
        let endpoint = endpoint
            .with_responses(vec![
                gqlift_openapi::Response::json(200),
                gqlift_openapi::Response::json(201),
            ])
            .unwrap();
        request
            .execute(
                &endpoint,
                api.as_ref(),
                &ResolverContext::<(), ()>::default(),
            )
            .await
    }
    let api = Arc::new(Api::default());
    let app = Router::new()
        .route("/fixed", post(ambiguous))
        .with_state(Arc::clone(&api));
    let (status, _, _) = response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn success_status_preserves_native_and_wrapped_query_cache_constraints() {
    async fn wrapped(
        State(api): State<Arc<Api>>,
        Extension(endpoint): Extension<Arc<Endpoint<Fixed<false>>>>,
        request: EndpointRequest,
    ) -> Result<impl IntoResponse, EndpointError> {
        let context = ResolverContext::<(), ()>::default();
        let response = request.execute(&endpoint, api.as_ref(), &context).await?;
        assert_eq!(
            response.status(),
            StatusCode::from_u16(endpoint.responses()[0].status).unwrap()
        );
        assert_eq!(
            serde_json::from_slice::<Value>(response.body()).unwrap(),
            json!({"ok":true})
        );
        let output = response.into_output();
        assert_eq!(
            output.cache_policy(),
            CachePolicy::private(Duration::from_secs(60))
        );
        let (status, headers, body, policy) = output.into_parts();
        assert_eq!(policy, CachePolicy::private(Duration::from_secs(60)));
        Ok((status, headers, Body::from(body)))
    }
    for native in [true, false] {
        let mut routes = gqlift_axum::EndpointRouter::builder()
            .document(gqlift_openapi::Document::new("Cache", "1"))
            .options(
                RouteOptions::builder()
                    .cache_policy(CachePolicy::PrivateOnly)
                    .build(),
            )
            .build()
            .unwrap();
        let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[])
            .unwrap()
            .with_method(gqlift_openapi::Method::Get)
            .unwrap()
            .with_responses(vec![gqlift_openapi::Response::json(203)])
            .unwrap();
        if native {
            let handler = gqlift_axum::EndpointHandler::new(
                |api: &Arc<Api>| api.as_ref(),
                |_: &Arc<Api>, _: &axum::http::request::Parts| {
                    Ok::<_, std::convert::Infallible>(ResolverContext::<(), ()>::default())
                },
            );
            routes.route_with(endpoint, &handler).call().unwrap();
        } else {
            routes.route(endpoint, wrapped).call().unwrap();
        }
        let app = routes
            .into_router()
            .unwrap()
            .with_state(Arc::new(Api::default()));
        for method in [axum::http::Method::GET, axum::http::Method::HEAD] {
            let (status, headers, _) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::NON_AUTHORITATIVE_INFORMATION);
            assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=60");
        }
    }
}

#[tokio::test]
async fn fixed_response_supports_existing_custom_http_wrapping() {
    async fn wrapped(
        State(api): State<Arc<Api>>,
        request: EndpointRequest,
    ) -> Result<impl IntoResponse, EndpointError> {
        let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[]).unwrap();
        let context = ResolverContext::<(), ()>::default();
        let response = request.execute(&endpoint, api.as_ref(), &context).await?;
        Ok(([("x-application", "wrapped")], response.into_inner()))
    }
    let app = Router::new()
        .route("/fixed", any(wrapped))
        .layer(Extension(
            RouteOptions::builder()
                .cache_policy(CachePolicy::private(Duration::from_secs(30)))
                .build(),
        ))
        .with_state(Arc::new(Api::default()));
    let (status, headers, body) =
        response(app, Request::get("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["x-application"], "wrapped");
    assert_eq!(headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(headers[header::CACHE_CONTROL], "private, max-age=30");
    assert!(!headers.contains_key(header::ALLOW));
    assert_eq!(body, json!({"ok":true}));
}

#[tokio::test]
async fn shared_handler_uses_injected_context_for_queries_and_mutations() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, EndpointMetadata, Method};
    #[derive(Clone)]
    struct Application {
        api: Arc<Api>,
        contexts: Arc<AtomicUsize>,
    }
    #[derive(Clone)]
    struct Identity;
    let state = Application {
        api: Arc::new(Api::default()),
        contexts: Arc::default(),
    };
    let handler = EndpointHandler::new(
        |app: &Application| app.api.as_ref(),
        |app: &Application, parts: &axum::http::request::Parts| {
            if parts.extensions.get::<Identity>().is_none() {
                return Err(StatusCode::UNAUTHORIZED);
            }
            app.contexts.fetch_add(1, Ordering::Relaxed);
            Ok(ResolverContext::<(), ()>::default())
        },
    );
    let mut routes: EndpointRouter<Application> = EndpointRouter::builder()
        .document(Document::new("Shared", "1"))
        .options(
            RouteOptions::builder()
                .limits(ExecutionLimits::builder().max_list_items(1).build())
                .build(),
        )
        .build()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<false>>::new("/read", &[])
                .unwrap()
                .with_method(Method::Get)
                .unwrap(),
            &handler,
        )
        .id("Read")
        .metadata(EndpointMetadata {
            responses: serde_json::Map::from_iter([(
                "401".into(),
                json!({"description":"Identity missing"}),
            )]),
            ..Default::default()
        })
        .call()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<true>>::new("/write", &[])
                .unwrap()
                .with_method(Method::Patch)
                .unwrap(),
            &handler,
        )
        .id("Write")
        .call()
        .unwrap();
    let app = routes.into_router().unwrap().with_state(state.clone());
    let (status, headers, body) = response(
        app.clone(),
        Request::get("/read").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(!headers.contains_key(header::CONTENT_TYPE));
    assert_eq!(body, Value::Null);
    assert_eq!(state.api.calls.load(Ordering::Relaxed), 0);
    assert_eq!(state.contexts.load(Ordering::Relaxed), 0);
    for (method, path) in [("GET", "/read"), ("PATCH", "/write"), ("GET", "/read")] {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(Identity);
        let (status, _, body) = response(app.clone(), request).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok":true}));
    }
    assert_eq!(state.api.calls.load(Ordering::Relaxed), 3);
    let (_, headers, _) = response(
        app.clone(),
        Request::post("/write").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(headers[header::ALLOW], "PATCH");
    assert_eq!(state.contexts.load(Ordering::Relaxed), 3);
    let (_, _, document) = response(
        app,
        Request::get("/openapi.json").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(
        document["paths"]["/read"]["get"]["responses"]["401"]["description"],
        "Identity missing"
    );
}

#[tokio::test]
async fn shared_context_can_explicitly_return_policy_formatted_problems() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("identity_missing", problem(StatusCode::UNAUTHORIZED))
        .build()
        .unwrap();
    let options = RouteOptions::builder()
        .endpoint_errors(policy.clone())
        .build();
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        move |_: &Arc<Api>, _: &axum::http::request::Parts| {
            Err::<ResolverContext, _>(policy.error(EndpointErrorKind::Execution(
                ExecutionError::Request {
                    source: gqlift::ResolverError::from_code("identity_missing"),
                },
            )))
        },
    );
    let mut routes: EndpointRouter<Arc<Api>> = EndpointRouter::builder()
        .document(Document::new("Context rejection", "1"))
        .options(options)
        .build()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<false>>::new("/read", &[])
                .unwrap()
                .with_method(Method::Get)
                .unwrap(),
            &handler,
        )
        .call()
        .unwrap();
    let api = Arc::new(Api::default());
    let (status, headers, body) = response(
        routes.into_router().unwrap().with_state(Arc::clone(&api)),
        Request::get("/read").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body["status"], 401);
    assert_eq!(body["errors"][0]["code"], "identity_missing");
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test(start_paused = true)]
async fn shared_handler_preserves_execution_timeouts() {
    use gqlift_axum::{EndpointHandler, EndpointRouter};
    use gqlift_openapi::{Document, Method};
    let api = Arc::new(Api {
        pending: true,
        ..Default::default()
    });
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_: &Arc<Api>, _: &axum::http::request::Parts| {
            Ok::<_, std::convert::Infallible>(ResolverContext::<(), ()>::default())
        },
    );
    let mut routes: EndpointRouter<Arc<Api>> = EndpointRouter::builder()
        .document(Document::new("Timeout", "1"))
        .options(
            RouteOptions::builder()
                .timeout(Duration::from_secs(1))
                .build(),
        )
        .build()
        .unwrap();
    routes
        .route_with(
            Endpoint::<Fixed<true>>::new("/write", &[])
                .unwrap()
                .with_responses(vec![gqlift_openapi::Response::json(202)])
                .unwrap(),
            &handler,
        )
        .method(Method::Patch)
        .call()
        .unwrap();
    let app = routes.into_router().unwrap().with_state(Arc::clone(&api));
    let (status, headers, _) =
        response(app, Request::patch("/write").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(api.calls.load(Ordering::Relaxed), 1);
    assert_eq!(api.dropped.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn fixed_endpoints_use_the_private_cache_predicate() {
    #[derive(Clone)]
    struct VerifiedClaims;

    let options = RouteOptions::default().with_private_cache_when(Some(|parts| {
        parts.extensions.get::<VerifiedClaims>().is_some()
    }));
    let app = Router::new()
        .route("/fixed", any(execute::<false>))
        .with_state(Arc::new(Api::default()));
    for (claims, options, expected) in [
        (false, options.clone(), "public, max-age=60"),
        (true, options.clone(), "private, max-age=60"),
        (
            false,
            options.with_private_cache_when(None),
            "private, max-age=60",
        ),
    ] {
        let mut request = Request::get("/fixed").header(header::COOKIE, "theme=dark");
        if claims {
            request = request.extension(VerifiedClaims);
        }
        let (status, headers, _) = response(
            app.clone().layer(Extension(options)),
            request.body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], expected);
    }
}

#[tokio::test]
async fn execution_defaults_join_cache_policy_and_reject_get_mutations() {
    let api = Arc::new(Api::default());
    let app = Router::new()
        .route("/fixed", any(execute::<false>))
        .with_state(Arc::clone(&api));
    for credential in [
        None,
        Some((header::AUTHORIZATION, "Bearer private")),
        Some((header::COOKIE, "session=abc")),
    ] {
        let request = Request::get("/fixed");
        let request = if let Some((name, value)) = &credential {
            request.header(name, *value)
        } else {
            request
        };
        let (status, headers, body) =
            response(app.clone(), request.body(Body::empty()).unwrap()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            headers[header::CACHE_CONTROL],
            if credential.is_some() {
                "private, max-age=60"
            } else {
                "public, max-age=60"
            }
        );
        assert_eq!(body, json!({"ok":true}));
    }
    let (status, headers, _) = response(
        app.clone(),
        Request::put("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers[header::ALLOW], "GET, HEAD, POST");
    let floor = RouteOptions::builder()
        .cache_policy(CachePolicy::NoStore)
        .build();
    let (_, headers, _) = response(
        app.clone().layer(Extension(floor)),
        Request::get("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    let before = api.calls.load(Ordering::Relaxed);
    let (status, _, _) = response(
        app,
        Request::get("/fixed?unknown=value")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(api.calls.load(Ordering::Relaxed), before);

    let app = Router::new()
        .route("/fixed", any(execute::<true>))
        .with_state(Arc::clone(&api));
    let (status, headers, _) = response(
        app.clone(),
        Request::get("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers[header::ALLOW], "POST");
    assert_eq!(api.calls.load(Ordering::Relaxed), before);
    for method in ["PUT", "PATCH", "DELETE"] {
        let (status, headers, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(headers[header::ALLOW], "POST");
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body["status"], 405);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), before);
    let (status, headers, body) =
        response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(body, json!({"ok":true}));
    assert_eq!(api.calls.load(Ordering::Relaxed), before + 1);
}

#[tokio::test]
async fn declared_write_methods_execute_only_the_selected_mutation() {
    use gqlift_axum::EndpointRouter;
    use gqlift_openapi::{Document, Method};
    for registered in [false, true] {
        for declared in [Method::Put, Method::Patch, Method::Delete] {
            let api = Arc::new(Api::default());
            let app = if registered {
                let mut routes = EndpointRouter::builder()
                    .document(Document::new("Writes", "1"))
                    .build()
                    .unwrap();
                routes
                    .route(
                        Endpoint::<Fixed<true>>::new("/fixed", &[]).unwrap(),
                        execute::<true>,
                    )
                    .method(declared)
                    .call()
                    .unwrap();
                routes.into_router().unwrap()
            } else {
                Router::new().route(
                    "/fixed",
                    gqlift_axum::endpoint_route(declared, execute::<true>),
                )
            }
            .with_state(Arc::clone(&api));
            for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "QUERY"] {
                let (status, headers, _) = response(
                    app.clone(),
                    Request::builder()
                        .method(method)
                        .uri("/fixed")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await;
                assert_eq!(headers[header::CACHE_CONTROL], "no-store");
                if method == declared.as_str() {
                    assert_eq!(status, StatusCode::OK);
                } else {
                    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
                    assert_eq!(headers[header::ALLOW], declared.as_str());
                }
            }
            assert_eq!(api.calls.load(Ordering::Relaxed), 1);
        }
    }
}

#[tokio::test]
async fn write_methods_reject_queries_before_execution() {
    let api = Arc::new(Api::default());
    let app = Router::new()
        .route("/fixed", any(execute::<false>))
        .with_state(Arc::clone(&api));
    for method in ["PUT", "PATCH", "DELETE"] {
        let (status, headers, body) = response(
            app.clone(),
            Request::builder()
                .method(method)
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(headers[header::ALLOW], "GET, HEAD, POST");
        assert_eq!(body["status"], 405);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn write_methods_validate_inputs_and_enforce_body_limits() {
    use gqlift_openapi::Method;
    let api = Arc::new(Api::default());
    for declared in [Method::Put, Method::Patch, Method::Delete] {
        let method = declared.as_str();
        let app = Router::new()
            .route(
                "/fixed",
                gqlift_axum::endpoint_route(declared, execute::<true>),
            )
            .with_state(Arc::clone(&api))
            .layer(DefaultBodyLimit::max(16));
        for (uri, content_type, body, expected) in [
            ("/fixed", "application/json", "{", StatusCode::BAD_REQUEST),
            (
                "/fixed",
                "text/plain",
                "{}",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ),
            (
                "/fixed",
                "application/json",
                "{\"long\":\"1234567890\"}",
                StatusCode::PAYLOAD_TOO_LARGE,
            ),
            (
                "/fixed",
                "application/json",
                "{\"unknown\":1}",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                "/fixed?unknown=1",
                "application/json",
                "",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let (status, headers, body) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::CONTENT_TYPE, content_type)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, expected, "{method} {uri}");
            assert_eq!(headers[header::CACHE_CONTROL], "no-store");
            assert_eq!(body["status"], expected.as_u16());
        }
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test(start_paused = true)]
async fn route_options_apply_fresh_limits_and_cancel_on_timeout() {
    let app = Router::new()
        .route("/fixed", post(execute::<false>))
        .with_state(Arc::new(Api::default()));
    let options = RouteOptions::builder()
        .limits(ExecutionLimits::builder().max_list_items(1).build())
        .build();
    for _ in 0..2 {
        let (status, _, _) = response(
            app.clone().layer(Extension(options.clone())),
            Request::post("/fixed").body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    let options = RouteOptions::builder()
        .limits(ExecutionLimits::builder().max_list_items(0).build())
        .build();
    let (status, headers, _) = response(
        app.layer(Extension(options)),
        Request::post("/fixed").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");

    let api = Arc::new(Api {
        pending: true,
        ..Api::default()
    });
    let app = Router::new()
        .route("/fixed", post(execute::<false>))
        .with_state(Arc::clone(&api))
        .layer(Extension(
            RouteOptions::builder()
                .timeout(Duration::from_secs(1))
                .build(),
        ));
    let (status, headers, _) =
        response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(api.dropped.load(Ordering::Relaxed), 1);
}

#[test]
fn endpoint_error_chain_keeps_each_layer_and_reports_the_cause_once() {
    use std::error::Error;

    use gqlift::contract::ProjectionError;

    let json = serde_json::from_str::<Value>("{").unwrap_err();
    let detail = json.to_string();
    let error = EndpointError::from(EndpointErrorKind::Execution(ExecutionError::Projection {
        source: ProjectionError::Encoding { source: json },
    }));
    let kind = error.source().unwrap();
    let execution = kind.source().unwrap();
    let projection = execution.source().unwrap();
    let cause = projection.source().unwrap();
    assert!(kind.is::<EndpointErrorKind>());
    assert!(execution.is::<ExecutionError>());
    assert!(projection.is::<ProjectionError>());
    assert!(cause.is::<serde_json::Error>());
    assert!(cause.source().is_none());
    assert_eq!(
        [
            error.to_string(),
            kind.to_string(),
            execution.to_string(),
            projection.to_string(),
            cause.to_string()
        ],
        [
            "HTTP 500 Internal Server Error",
            "Could not produce the endpoint response",
            "Endpoint projection failed",
            "Projected response encoding failed",
            detail.as_str(),
        ]
    );
}

#[tokio::test]
async fn default_execution_errors_hide_private_diagnostics() {
    for (error, expected) in [
        (
            ExecutionError::Input {
                source: InputError::invalid("secret_input"),
            },
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (
            ExecutionError::Request {
                source: gqlift::ResolverError::new("secret policy", "secret"),
            },
            StatusCode::FORBIDDEN,
        ),
        (
            ExecutionError::Fields {
                errors: vec![gqlift::FieldError {
                    error: gqlift::ResolverError::new("secret backend", "secret"),
                    path: Vec::new(),
                    locations: Vec::new(),
                }],
            },
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            ExecutionError::Encoding {
                source: serde_json::from_str::<Value>("secret").unwrap_err(),
            },
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            ExecutionError::Projection {
                source: gqlift::contract::ProjectionError::InvalidField,
            },
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ] {
        let error = EndpointError::from(EndpointErrorKind::Execution(error));
        assert!(std::error::Error::source(&error).is_some());
        let response = error.into_response();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["status"], expected.as_u16());
        assert_eq!(body["title"], expected.canonical_reason().unwrap());
        assert_eq!(body["type"], "about:blank");
        if expected.is_server_error() {
            assert!(body.get("errors").is_none());
        } else {
            assert_eq!(body["errors"].as_array().unwrap().len(), 1);
        }
    }
}

#[tokio::test]
async fn explicit_budget_overrides_limits_and_head_preserves_headers() {
    async fn explicit(
        State(state): State<Arc<(Api, ExecutionBudget)>>,
        request: EndpointRequest,
    ) -> Result<EndpointResponse, EndpointError> {
        let endpoint = Endpoint::<Fixed<false>>::new("/fixed", &[]).unwrap();
        let context: ResolverContext = ResolverContext::default();
        request
            .execute(&endpoint, &state.0, context.with_budget(&state.1))
            .await
    }
    let state = Arc::new((
        Api::default(),
        ExecutionBudget::new(ExecutionLimits::builder().max_list_items(1).build()),
    ));
    let app = Router::new()
        .route("/fixed", any(explicit))
        .with_state(Arc::clone(&state))
        .layer(Extension(
            RouteOptions::builder()
                .limits(ExecutionLimits::builder().max_list_items(0).build())
                .build(),
        ));
    let result = app
        .clone()
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    assert_eq!(
        result.headers()[header::CACHE_CONTROL],
        "public, max-age=60"
    );
    assert!(
        to_bytes(result.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(state.1.stats().list_items, 1);
    let (status, _, _) = response(app, Request::post("/fixed").body(Body::empty()).unwrap()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
}

#[derive(Clone, Default)]
struct Logs(Arc<std::sync::Mutex<Vec<String>>>);
impl tracing::Subscriber for Logs {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Fields(String);
        impl tracing::field::Visit for Fields {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                use std::fmt::Write;
                write!(&mut self.0, "{}={value:?};", field.name()).unwrap();
            }
        }
        let mut fields = Fields(String::new());
        event.record(&mut fields);
        self.0.lock().unwrap().push(fields.0);
    }
}

#[tokio::test]
async fn server_failures_log_diagnostics_while_http_bodies_stay_safe() {
    let logs = Logs::default();
    let failure = gqlift::ResolverError::builder()
        .message("lookup failed")
        .code("lookup_failed")
        .source(std::io::Error::other("private database cause"))
        .build();
    let error = EndpointError::from(EndpointErrorKind::Execution(ExecutionError::Fields {
        errors: vec![gqlift::FieldError {
            error: failure,
            path: vec![gqlift::PathSegment::Field("lookup")],
            locations: Vec::new(),
        }],
    }));
    assert!(error.to_string().contains("lookup failed"));
    assert!(error.to_string().contains("lookup"));
    let response = tracing::subscriber::with_default(logs.clone(), || error.into_response());
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap(),
        json!({"status":500,"type":"about:blank","title":"Internal Server Error"})
    );
    let events = logs.0.lock().unwrap();
    assert_eq!(events.len(), 1);
    assert!(events[0].contains("lookup failed"));
    assert!(events[0].contains("private database cause"));
    drop(events);
    let _response = tracing::subscriber::with_default(logs.clone(), || {
        EndpointError::from(EndpointErrorKind::QueryEncoding).into_response()
    });
    assert_eq!(logs.0.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn default_error_metadata_matches_the_actual_responses() {
    let mut document = gqlift_openapi::Document::new("Fixed", "1");
    let responses = EndpointErrorPolicy::default()
        .responses(&mut document)
        .call()
        .unwrap();
    assert_eq!(
        responses,
        EndpointErrorPolicy::default()
            .responses(&mut document)
            .call()
            .unwrap()
    );
    assert_eq!(
        responses.keys().map(String::as_str).collect::<Vec<_>>(),
        ["400", "403", "413", "415", "422", "500", "504"]
    );
    let document = document.into_json().unwrap();
    for error in [
        EndpointErrorKind::QueryEncoding,
        EndpointErrorKind::Execution(ExecutionError::Input {
            source: InputError::new(InputErrorKind::Required),
        }),
        EndpointErrorKind::Execution(ExecutionError::Request {
            source: gqlift::ResolverError::from_code("forbidden"),
        }),
        EndpointErrorKind::BodyTooLarge,
        EndpointErrorKind::UnsupportedMediaType,
        EndpointErrorKind::Execution(ExecutionError::Projection {
            source: gqlift::contract::ProjectionError::InvalidField,
        }),
        EndpointErrorKind::Timeout,
    ] {
        let error = EndpointError::from(error);
        let status = error.status().as_u16();
        let body = to_bytes(error.into_response().into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let response_ref = responses[&status.to_string()]["$ref"].as_str().unwrap();
        let response_object = document
            .pointer(response_ref.strip_prefix('#').unwrap())
            .unwrap();
        let reference = response_object["content"]["application/problem+json"]["schema"]["$ref"]
            .as_str()
            .unwrap();
        let schema = document
            .pointer(reference.strip_prefix('#').unwrap())
            .unwrap();
        assert_eq!(schema["properties"]["status"]["const"], body["status"]);
        assert_eq!(schema["properties"]["title"]["const"], body["title"]);
    }
}

#[tokio::test]
async fn unsupported_methods_skip_payload_and_parameter_extraction() {
    use http_body_util::BodyExt;
    for mutation in [false, true] {
        let api = Arc::new(Api::default());
        let route = if mutation {
            any(execute::<true>)
        } else {
            any(execute::<false>)
        };
        let app = Router::new()
            .route("/fixed", route)
            .with_state(Arc::clone(&api))
            .layer(DefaultBodyLimit::max(1));
        for method in ["PUT", "PATCH", "DELETE", "OPTIONS", "TRACE", "QUERY"] {
            let reads = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&reads);
            let body = http_body_util::Full::new(axum::body::Bytes::from_static(
                b"invalid JSON, over limit",
            ))
            .map_frame(move |frame| {
                counter.fetch_add(1, Ordering::Relaxed);
                frame
            });
            let (status, headers, body) = response(
                app.clone(),
                Request::builder()
                    .method(method)
                    .uri("/fixed?invalid=%FF")
                    .header(header::CONTENT_TYPE, "text/plain")
                    .body(Body::new(body))
                    .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(
                headers[header::ALLOW],
                if mutation { "POST" } else { "GET, HEAD, POST" }
            );
            assert_eq!(body["status"], 405);
            assert_eq!(reads.load(Ordering::Relaxed), 0);
            assert_eq!(api.calls.load(Ordering::Relaxed), 0);
        }
    }
}

#[tokio::test]
async fn endpoint_route_derives_filter_and_json_fallback_from_one_method() {
    use gqlift_openapi::Method;
    for (method, accepted, rejected, allowed) in [
        (Method::Get, "GET", "POST", "GET, HEAD"),
        (Method::Post, "POST", "GET", "POST"),
        (Method::Put, "PUT", "POST", "PUT"),
        (Method::Patch, "PATCH", "POST", "PATCH"),
        (Method::Delete, "DELETE", "POST", "DELETE"),
    ] {
        let app = Router::new().route("/items/{id}", gqlift_axum::endpoint_route(method, inspect));
        let (status, _, body) = response(
            app.clone(),
            Request::builder()
                .method(accepted)
                .uri("/items/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["method"], accepted);
        let (status, headers, body) = response(
            app.clone().layer(DefaultBodyLimit::max(1)),
            Request::builder()
                .method(rejected)
                .uri("/items/1?invalid=%FF")
                .header(header::CONTENT_TYPE, "text/plain")
                .body(Body::from("invalid JSON, over limit"))
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(headers[header::ALLOW], allowed);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            body,
            json!({"status":405,"type":"about:blank","title":"Method Not Allowed"})
        );
        if accepted == "GET" {
            let response = app
                .oneshot(
                    Request::builder()
                        .method("HEAD")
                        .uri("/items/1")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(
                to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

fn field_failure(codes: &[&str]) -> EndpointErrorKind {
    EndpointErrorKind::Execution(ExecutionError::Fields {
        errors: codes
            .iter()
            .map(|code| gqlift::FieldError {
                error: gqlift::ResolverError::builder()
                    .message("public resolver diagnostic")
                    .code((*code).to_owned())
                    .source(std::io::Error::other("private backend cause"))
                    .build(),
                path: vec![gqlift::PathSegment::Field("person")],
                locations: Vec::new(),
            })
            .collect(),
    })
}

#[tokio::test]
async fn invalid_allow_header_values_assert_in_debug_and_are_omitted_in_release() {
    for format in [
        EndpointErrorFormat::ProblemDetails,
        EndpointErrorFormat::StatusOnly,
    ] {
        let policy = EndpointErrorPolicy::builder()
            .format(format)
            .build()
            .unwrap();
        let error = policy.error(EndpointErrorKind::MethodNotAllowed {
            allow: String::from("POST\r\nx-injected: value").into(),
        });
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| error.into_response()));
        if cfg!(debug_assertions) {
            assert!(result.is_err());
            continue;
        }
        let response = result.unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!response.headers().contains_key(header::ALLOW));
        assert!(!response.headers().contains_key("x-injected"));
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        if format == EndpointErrorFormat::StatusOnly {
            assert_eq!(body, "");
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()["status"],
                405
            );
        }
    }
}

#[tokio::test]
async fn manual_method_configuration_errors_return_500_without_execution() {
    use gqlift_openapi::Method;
    let api = Arc::new(Api::default());
    for method in [Method::Put, Method::Patch, Method::Delete] {
        let app = Router::new()
            .route(
                "/fixed",
                gqlift_axum::endpoint_route(method, execute::<false>),
            )
            .with_state(Arc::clone(&api));
        let (status, headers, body) = response(
            app,
            Request::builder()
                .method(method.as_str())
                .uri("/fixed")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert!(!headers.contains_key(header::ALLOW));
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            body,
            json!({"status":500,"type":"about:blank","title":"Internal Server Error"})
        );
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn resolver_policy_shares_runtime_statuses_and_response_schemas() {
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("missing_record", problem(StatusCode::CONFLICT))
        .resolver_error("missing_record", problem(StatusCode::NOT_FOUND))
        .resolver_error("gone", problem(StatusCode::NOT_FOUND))
        .resolver_error("forbidden", problem(StatusCode::FORBIDDEN))
        .build()
        .unwrap();
    let mut document = gqlift_openapi::Document::new("Mapped", "1");
    let responses = policy.responses(&mut document).call().unwrap();
    assert!(responses.get("409").is_none());
    assert_eq!(
        responses,
        policy.clone().responses(&mut document).call().unwrap()
    );
    let document = document.into_json().unwrap();
    for (kind, expected) in [
        (field_failure(&["missing_record"]), StatusCode::NOT_FOUND),
        (
            field_failure(&["missing_record", "gone"]),
            StatusCode::NOT_FOUND,
        ),
        (
            field_failure(&["missing_record", "forbidden"]),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (
            field_failure(&["missing_record", "unknown"]),
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (field_failure(&[]), StatusCode::INTERNAL_SERVER_ERROR),
        (
            EndpointErrorKind::Execution(ExecutionError::Request {
                source: gqlift::ResolverError::from_code("missing_record"),
            }),
            StatusCode::NOT_FOUND,
        ),
        (
            EndpointErrorKind::Execution(ExecutionError::Request {
                source: gqlift::ResolverError::from_code("unknown"),
            }),
            StatusCode::FORBIDDEN,
        ),
        (
            EndpointErrorKind::Execution(ExecutionError::Input {
                source: InputError::invalid("missing_record"),
            }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (EndpointErrorKind::Timeout, StatusCode::GATEWAY_TIMEOUT),
        (
            EndpointErrorKind::MethodNotAllowed {
                allow: "POST".into(),
            },
            StatusCode::METHOD_NOT_ALLOWED,
        ),
    ] {
        let error = policy.error(kind);
        assert_eq!(error.status(), expected);
        let response = error.into_response();
        assert_eq!(response.status(), expected);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        if expected == StatusCode::METHOD_NOT_ALLOWED {
            assert_eq!(response.headers()[header::ALLOW], "POST");
        }
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        if expected == StatusCode::METHOD_NOT_ALLOWED {
            assert!(responses.get(expected.as_str()).is_none());
            assert_eq!(body["status"], 405);
            assert_eq!(body["title"], "Method Not Allowed");
        } else {
            let response_ref = responses[expected.as_str()]["$ref"].as_str().unwrap();
            let response_object = document
                .pointer(response_ref.strip_prefix('#').unwrap())
                .unwrap();
            let reference =
                response_object["content"]["application/problem+json"]["schema"]["$ref"]
                    .as_str()
                    .unwrap();
            let schema = document
                .pointer(reference.strip_prefix('#').unwrap())
                .unwrap();
            assert_eq!(schema["properties"]["status"]["const"], body["status"]);
            assert_eq!(schema["properties"]["title"]["const"], body["title"]);
        }
        assert_eq!(body["type"], "about:blank");
    }
}

#[tokio::test]
async fn mapped_client_errors_keep_diagnostics_and_unmapped_server_errors_are_logged() {
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("missing_record", problem(StatusCode::NOT_FOUND))
        .build()
        .unwrap();
    let logs = Logs::default();
    for (codes, expected_events) in [
        (&["missing_record"][..], 0),
        (&["missing_record", "backend_failed"][..], 1),
    ] {
        let error = policy.error(field_failure(codes));
        let EndpointErrorKind::Execution(ExecutionError::Fields { errors }) = error.kind() else {
            panic!("original diagnostics were lost")
        };
        assert_eq!(errors.len(), codes.len());
        assert_eq!(errors[0].path, [gqlift::PathSegment::Field("person")]);
        assert!(error.to_string().contains("public resolver diagnostic"));
        assert!(std::error::Error::source(&errors[0].error).is_some());
        let response = tracing::subscriber::with_default(logs.clone(), || error.into_response());
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("private"));
        assert_eq!(logs.0.lock().unwrap().len(), expected_events);
    }
    assert!(logs.0.lock().unwrap()[0].contains("private backend cause"));
}

#[test]
fn endpoint_policy_rejects_invalid_definitions_before_serving() {
    for status in [StatusCode::OK, StatusCode::FOUND, StatusCode::CONTINUE] {
        assert!(EndpointProblem::builder().status(status).build().is_err());
    }
    assert!(
        EndpointErrorPolicy::builder()
            .resolver_error("", problem(StatusCode::NOT_FOUND))
            .build()
            .is_err()
    );
    for uri in ["relative/path", "not a uri"] {
        assert!(
            EndpointProblem::builder()
                .status(StatusCode::NOT_FOUND)
                .type_uri(uri)
                .build()
                .is_err()
        );
    }
}

#[test]
fn about_blank_requires_the_standard_title() {
    for type_uri in [None, Some("about:blank"), Some("ABOUT:blank")] {
        assert!(
            EndpointProblem::builder()
                .status(StatusCode::NOT_FOUND)
                .maybe_type_uri(type_uri.map(str::to_owned))
                .title("Person not found")
                .build()
                .is_err()
        );
    }
    let standard = EndpointProblem::builder()
        .status(StatusCode::NOT_FOUND)
        .title("Not Found")
        .build()
        .unwrap();
    assert_eq!(standard.type_uri(), "about:blank");
    assert!(
        EndpointProblem::builder()
            .status(StatusCode::NOT_FOUND)
            .type_uri("urn:example:person-not-found")
            .title("Person not found")
            .build()
            .is_ok()
    );
}

#[tokio::test]
async fn problem_type_uri_spelling_is_shared_by_runtime_and_schema() {
    for uri in [
        "https://example.com",
        "https://EXAMPLE.com:443/a/../%6Eot-found",
        "urn:example:not-found",
    ] {
        let definition = EndpointProblem::builder()
            .status(StatusCode::NOT_FOUND)
            .type_uri(uri)
            .build()
            .unwrap();
        assert_eq!(definition.type_uri(), uri);
        let policy = EndpointErrorPolicy::builder()
            .resolver_error("missing_record", definition)
            .build()
            .unwrap();
        let mut document = gqlift_openapi::Document::new("URI identity", "1");
        policy.responses(&mut document).call().unwrap();
        let document = document.into_json().unwrap();
        assert_eq!(
            document["components"]["schemas"]["EndpointError404"]["properties"]["type"]["const"],
            uri
        );
        let response = policy
            .error(field_failure(&["missing_record"]))
            .into_response();
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["type"], uri);
    }
    for uri in [
        " https://example.com",
        "https://example.com/a b",
        "https://example.com/%ZZ",
        "https://example.com/é",
        "https://example.com/\npath",
    ] {
        assert!(
            EndpointProblem::builder()
                .status(StatusCode::NOT_FOUND)
                .type_uri(uri)
                .build()
                .is_err(),
            "accepted invalid URI {uri:?}"
        );
    }
}

fn problem(status: StatusCode) -> EndpointProblem {
    EndpointProblem::builder().status(status).build().unwrap()
}

#[tokio::test]
async fn application_errors_use_the_policy_without_inventing_a_field_path() {
    use std::{assert_matches, error::Error};

    #[derive(Debug, snafu::Snafu)]
    #[snafu(display("commit_conflict"))]
    struct CommitConflict;

    let failure = gqlift::ResolverError::builder()
        .code("commit_conflict")
        .message("The record changed during the transaction.")
        .source(CommitConflict)
        .build();
    for mapped in [false, true] {
        let policy = if mapped {
            EndpointErrorPolicy::builder()
                .resolver_error("commit_conflict", problem(StatusCode::CONFLICT))
                .build()
                .unwrap()
        } else {
            EndpointErrorPolicy::default()
        };
        let error = policy.error(EndpointErrorKind::Application {
            source: failure.clone(),
        });
        assert_matches!(error.kind(), EndpointErrorKind::Application { source }
            if source.source().unwrap().is::<CommitConflict>());
        let expected = if mapped {
            StatusCode::CONFLICT
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        };
        assert_eq!(error.status(), expected);
        let response = error.into_response();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["status"], expected.as_u16());
        if mapped {
            assert_eq!(
                body["errors"],
                json!([{
                    "detail":"The record changed during the transaction.", "code":"commit_conflict",
                }])
            );
        } else {
            assert!(body.get("errors").is_none());
        }
        assert!(!String::from_utf8_lossy(&bytes).contains("CommitConflict"));
    }
    let policy = EndpointErrorPolicy::builder()
        .format(EndpointErrorFormat::StatusOnly)
        .resolver_error("commit_conflict", problem(StatusCode::CONFLICT))
        .build()
        .unwrap();
    let error = policy.error(EndpointErrorKind::Application { source: failure });
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn problem_definitions_match_a_complete_error_batch_and_preserve_every_path() {
    let invalid = EndpointProblem::builder()
        .status(StatusCode::UNPROCESSABLE_ENTITY)
        .type_uri("https://example.com/problems/invalid-fields")
        .title("Some fields are invalid")
        .detail("Correct the listed fields and retry.")
        .build()
        .unwrap();
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("invalid_name", problem(StatusCode::FORBIDDEN))
        .match_errors(invalid.clone(), |errors| {
            errors.len() == 2
                && errors.iter().all(|error| {
                    matches!(error.error.code(), Some("invalid_name" | "invalid_email"))
                })
        })
        .build()
        .unwrap();
    let mut kind = field_failure(&["invalid_name", "invalid_email"]);
    let EndpointErrorKind::Execution(ExecutionError::Fields { errors }) = &mut kind else {
        unreachable!()
    };
    errors[0].path = vec![
        gqlift::PathSegment::Field("profile"),
        gqlift::PathSegment::Field("name"),
    ];
    errors[1].path = vec![
        gqlift::PathSegment::Field("contacts"),
        gqlift::PathSegment::Index(2),
        gqlift::PathSegment::Field("email"),
    ];
    let error = policy.error(kind);
    assert_eq!(error.problem(), &invalid);
    let response = error.into_response();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["type"], invalid.type_uri());
    assert_eq!(body["title"], invalid.title());
    assert_eq!(body["detail"], invalid.detail().unwrap());
    assert_eq!(body["errors"].as_array().unwrap().len(), 2);
    assert_eq!(body["errors"][0]["path"], json!(["profile", "name"]));
    assert_eq!(body["errors"][1]["path"], json!(["contacts", 2, "email"]));
    assert_eq!(body["errors"][1]["code"], "invalid_email");
    assert!(!String::from_utf8_lossy(&bytes).contains("private backend cause"));
    let mut document = gqlift_openapi::Document::new("Fields", "1");
    let responses = policy.responses(&mut document).call().unwrap();
    assert!(responses.contains_key("422"));
    let document = document.into_json().unwrap();
    let variants = document["components"]["schemas"]["EndpointError422"]["anyOf"]
        .as_array()
        .unwrap();
    assert!(
        variants
            .iter()
            .any(|schema| schema["properties"]["type"]["const"] == invalid.type_uri())
    );
    // A single error does not satisfy the batch rule, so the code mapping applies.
    assert_eq!(
        policy.error(field_failure(&["invalid_name"])).status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test(start_paused = true)]
async fn status_only_policy_covers_extraction_method_fallback_and_execution() {
    let policy = EndpointErrorPolicy::builder()
        .format(EndpointErrorFormat::StatusOnly)
        .build()
        .unwrap();
    let options = RouteOptions::builder()
        .endpoint_errors(policy.clone())
        .timeout(Duration::from_secs(1))
        .build();
    let app = Router::new()
        .route(
            "/fixed",
            gqlift_axum::endpoint_route(gqlift_openapi::Method::Post, execute::<false>),
        )
        .with_state(Arc::new(Api {
            pending: true,
            ..Api::default()
        }))
        .layer(Extension(options));
    for (request, expected) in [
        (
            Request::get("/fixed").body(Body::empty()).unwrap(),
            StatusCode::METHOD_NOT_ALLOWED,
        ),
        (
            Request::post("/fixed")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{"))
                .unwrap(),
            StatusCode::BAD_REQUEST,
        ),
        (
            Request::post("/fixed").body(Body::empty()).unwrap(),
            StatusCode::GATEWAY_TIMEOUT,
        ),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), expected);
        assert!(!response.headers().contains_key(header::CONTENT_TYPE));
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        if expected == StatusCode::METHOD_NOT_ALLOWED {
            assert_eq!(response.headers()[header::ALLOW], "POST");
        }
        assert!(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );
    }
    let mut document = gqlift_openapi::Document::new("Empty", "1");
    let responses = policy.responses(&mut document).call().unwrap();
    let spec = document.into_json().unwrap();
    assert!(responses.values().all(|entry| {
        let pointer = entry["$ref"].as_str().unwrap().strip_prefix('#').unwrap();
        spec.pointer(pointer).unwrap().get("content").is_none()
    }));
}

#[tokio::test]
async fn problem_definitions_control_public_diagnostics_and_share_status_schemas() {
    let mut document = gqlift_openapi::Document::new("Disclosure", "1");
    for details in [
        EndpointErrorDetails::None,
        EndpointErrorDetails::ClientErrors,
        EndpointErrorDetails::Public,
    ] {
        let definition = EndpointProblem::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .errors(details)
            .build()
            .unwrap();
        let policy = EndpointErrorPolicy::builder()
            .resolver_error("failure", definition)
            .build()
            .unwrap();
        let error = policy.error(field_failure(&["failure", "failure"]));
        let bytes = to_bytes(error.into_response().into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body.get("errors").is_some(),
            details == EndpointErrorDetails::Public
        );
        assert!(!String::from_utf8_lossy(&bytes).contains("private backend cause"));
    }
    let one = EndpointProblem::builder()
        .status(StatusCode::BAD_REQUEST)
        .type_uri("urn:example:invalid-name")
        .title("Invalid name")
        .build()
        .unwrap();
    let two = EndpointProblem::builder()
        .status(StatusCode::BAD_REQUEST)
        .type_uri("urn:example:invalid-email")
        .title("Invalid email")
        .build()
        .unwrap();
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("one", one)
        .resolver_error("two", two)
        .build()
        .unwrap();
    policy.responses(&mut document).call().unwrap();
    let document = document.into_json().unwrap();
    assert_eq!(
        document["components"]["schemas"]["EndpointError400"]["anyOf"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(
        policy.error(field_failure(&["one", "two"])).status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[test]
fn resolver_errors_maps_multiple_codes_and_emits_openapi_code_enum() {
    let invalid = EndpointProblem::builder()
        .status(StatusCode::UNPROCESSABLE_ENTITY)
        .type_uri("https://example.com/problems/invalid-fields")
        .title("Invalid fields")
        .build()
        .unwrap();
    let missing = EndpointProblem::builder()
        .status(StatusCode::NOT_FOUND)
        .type_uri("https://example.com/problems/missing")
        .title("Missing")
        .build()
        .unwrap();
    let policy = EndpointErrorPolicy::builder()
        .resolver_errors(["invalid_name", "invalid_email"], invalid)
        .resolver_error("missing_record", missing)
        .build()
        .unwrap();

    // Mixed codes mapped to the same problem resolve cleanly without a custom match_errors rule.
    assert_eq!(
        policy
            .error(field_failure(&["invalid_name", "invalid_email"]))
            .status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let mut document = gqlift_openapi::Document::new("Codes", "1");
    let responses = policy.responses(&mut document).call().unwrap();
    assert!(responses.contains_key("422"));
    assert!(responses.contains_key("404"));
    let spec = document.into_json().unwrap();
    let invalid_schema = spec["components"]["schemas"]["EndpointError422"]["anyOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|schema| {
            schema["properties"]["type"]["const"] == "https://example.com/problems/invalid-fields"
        })
        .unwrap();
    assert_eq!(
        invalid_schema["properties"]["errors"]["items"]["properties"]["code"],
        json!({"type": "string", "enum": ["invalid_email", "invalid_name"]})
    );
    assert_eq!(
        spec["components"]["schemas"]["EndpointError404"]["properties"]["errors"]["items"]["properties"]
            ["code"],
        json!({"type": "string", "enum": ["missing_record"]})
    );
    // Transport defaults still allow codes beyond the documented catalog.
    assert_eq!(
        spec["components"]["schemas"]["EndpointError400"]["properties"]["errors"]["items"]["properties"]
            ["code"]["anyOf"][1]["type"],
        "string"
    );
}
