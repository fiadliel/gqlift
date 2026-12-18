//! Paired HTTP/OpenAPI registration and ordinary Axum handlers.
#![cfg(feature = "openapi")]

use std::{
    assert_matches,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Extension, Router,
    body::{Body, to_bytes},
    extract::{FromRequestParts, State},
    http::{Request, StatusCode, header, request::Parts},
};
use gqlift::{
    contract::{Documentation, EndpointInput, Operation, OperationType},
    input::InputError,
    operation::Kind,
};
use gqlift_axum::{
    EndpointErrorFormat, EndpointErrorPolicy, EndpointRegistrationError, EndpointRequest,
    EndpointRouter, RouteOptions,
};
use gqlift_openapi::{Document, Endpoint, EndpointMetadata, Method};
use serde_json::{Value, json};
use tower::ServiceExt;

const QUERY: Operation = Operation {
    name: "Read",
    description: None,
    kind: Kind::Query,
    request_policy: false,
    variables: &[],
    documentation: Documentation::EMPTY,
    scalars: &[],
    fields: &[],
};
const MUTATION: Operation = Operation {
    name: "Write",
    kind: Kind::Mutation,
    ..QUERY
};
struct Op<const MUT: bool>;
impl<const MUT: bool> OperationType for Op<MUT> {
    const CONTRACT: &'static Operation = if MUT { &MUTATION } else { &QUERY };
    type Inputs<'a> = ();
    fn decode(variables: &(impl EndpointInput + ?Sized)) -> Result<(), InputError> {
        variables.validate_for(Self::CONTRACT.variables)
    }
}

struct Documented<const BODY: bool, const POLICY: bool>;
impl<const BODY: bool, const POLICY: bool> OperationType for Documented<BODY, POLICY> {
    const CONTRACT: &'static Operation = &Operation {
        request_policy: POLICY,
        variables: if BODY {
            &[gqlift::wiring::input::Variable {
                name: "name",
                ty: gqlift::wiring::input::Type::Scalar(gqlift::wiring::input::Scalar::String),
                default: gqlift::wiring::input::Expr::Missing,
            }]
        } else {
            &[]
        },
        ..QUERY
    };
    type Inputs<'a> = ();
    fn decode(variables: &(impl EndpointInput + ?Sized)) -> Result<(), InputError> {
        variables.validate_for(Self::CONTRACT.variables)
    }
}

fn documented<const BODY: bool, const POLICY: bool>(
    method: Method,
    options: RouteOptions,
    codes: Option<&[&str]>,
) -> Value {
    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("Defaults", "1"))
        .options(options)
        .build()
        .unwrap();
    routes
        .route(
            Endpoint::<Documented<BODY, POLICY>>::new("/items", &[]).unwrap(),
            || async { "{}" },
        )
        .method(method)
        .maybe_error_codes(codes)
        .call()
        .unwrap();
    routes.into_parts().1.into_json().unwrap()
}

#[test]
fn default_error_responses_follow_body_bindings_request_policies_and_timeouts() {
    for (spec, method, expected) in [
        (
            documented::<false, false>(
                Method::Get,
                RouteOptions::without_limits_and_timeout(),
                None,
            ),
            "get",
            vec!["200", "400", "422", "500"],
        ),
        (
            documented::<false, false>(
                Method::Post,
                RouteOptions::without_limits_and_timeout(),
                None,
            ),
            "post",
            vec!["200", "400", "422", "500"],
        ),
        (
            documented::<true, false>(
                Method::Post,
                RouteOptions::without_limits_and_timeout(),
                None,
            ),
            "post",
            vec!["200", "400", "413", "415", "422", "500"],
        ),
        (
            documented::<false, true>(
                Method::Get,
                RouteOptions::without_limits_and_timeout(),
                None,
            ),
            "get",
            vec!["200", "400", "403", "422", "500"],
        ),
        (
            documented::<false, false>(Method::Get, RouteOptions::default(), None),
            "get",
            vec!["200", "400", "422", "500", "504"],
        ),
    ] {
        let responses = spec["paths"]["/items"][method]["responses"]
            .as_object()
            .unwrap();
        assert_eq!(
            responses.keys().map(String::as_str).collect::<Vec<_>>(),
            expected
        );
        // Omitted defaults must not leave unused SDK response types behind.
        for status in ["403", "413", "415", "422", "504"] {
            let name = format!("EndpointError{status}");
            assert_eq!(
                spec["components"]["responses"].get(&name).is_some(),
                expected.contains(&status)
            );
            assert_eq!(
                spec["components"]["schemas"].get(&name).is_some(),
                expected.contains(&status)
            );
        }
    }
}

#[test]
fn mapped_error_statuses_remain_when_the_transport_default_does_not_apply() {
    let policy = EndpointErrorPolicy::builder()
        .resolver_error(
            "denied",
            gqlift_axum::EndpointProblem::builder()
                .status(StatusCode::FORBIDDEN)
                .build()
                .unwrap(),
        )
        .resolver_error(
            "upstream_timeout",
            gqlift_axum::EndpointProblem::builder()
                .status(StatusCode::GATEWAY_TIMEOUT)
                .build()
                .unwrap(),
        )
        .build()
        .unwrap();
    let options = RouteOptions::builder()
        .timeout(None)
        .limits(None)
        .endpoint_errors(policy)
        .build();
    for (codes, expected) in [
        (None, vec!["200", "400", "403", "422", "500", "504"]),
        (
            Some(&["upstream_timeout"][..]),
            vec!["200", "400", "422", "500", "504"],
        ),
        (Some(&[][..]), vec!["200", "400", "422", "500"]),
    ] {
        let spec = documented::<false, false>(Method::Get, options.clone(), codes);
        assert_eq!(
            spec["paths"]["/items"]["get"]["responses"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[derive(Clone, Default)]
struct App(Arc<AtomicUsize>);
struct Identity;
impl FromRequestParts<App> for Identity {
    type Rejection = StatusCode;
    fn from_request_parts(
        parts: &mut Parts,
        _: &App,
    ) -> impl Future<Output = Result<Self, Self::Rejection>> + Send {
        std::future::ready(if parts.headers.contains_key("x-identity") {
            Ok(Self)
        } else {
            Err(StatusCode::UNAUTHORIZED)
        })
    }
}
async fn handle<const MUT: bool>(
    State(app): State<App>,
    _: Identity,
    Extension(endpoint): Extension<Arc<Endpoint<Op<MUT>>>>,
    request: EndpointRequest,
) -> ([(header::HeaderName, &'static str); 2], &'static str) {
    assert_eq!(endpoint.path(), request.parts().uri.path());
    app.0.fetch_add(1, Ordering::Relaxed);
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::HeaderName::from_static("x-operation"),
                if MUT { "Write" } else { "Read" },
            ),
        ],
        "{}",
    )
}
async fn simple<const MUT: bool>(
    _: Extension<Arc<Endpoint<Op<MUT>>>>,
    _: EndpointRequest,
) -> ([(header::HeaderName, &'static str); 1], &'static str) {
    ([(header::CONTENT_TYPE, "application/json")], "{}")
}
fn endpoint<const MUT: bool>(path: &str) -> Endpoint<Op<MUT>> {
    Endpoint::new(path, &[]).unwrap()
}
fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header("x-identity", "demo")
        .body(Body::empty())
        .unwrap()
}
async fn json_body(response: axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn ordinary_handlers_use_route_local_endpoint_extensions() {
    async fn path(
        Extension(endpoint): Extension<Arc<Endpoint<Op<false>>>>,
        Extension(options): Extension<RouteOptions>,
    ) -> String {
        assert!(options.timeout.is_none());
        endpoint.path().to_owned()
    }

    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("Ordinary handlers", "1"))
        .options(RouteOptions::without_limits_and_timeout())
        .build()
        .unwrap();
    for (uri, id) in [("/first", "First"), ("/second", "Second")] {
        routes
            .route(endpoint::<false>(uri), path)
            .method(Method::Get)
            .id(id)
            .call()
            .unwrap();
    }
    routes
        .route(endpoint::<false>("/plain"), || async { "plain" })
        .method(Method::Get)
        .id("Plain")
        .call()
        .unwrap();
    let app: Router = routes
        .into_router()
        .unwrap()
        .layer(Extension(RouteOptions::default()))
        .layer(Extension(Arc::new(endpoint::<false>("/outer"))));
    for (uri, expected) in [
        ("/first", "/first"),
        ("/second", "/second"),
        ("/plain", "plain"),
    ] {
        let response = app.clone().oneshot(request("GET", uri)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(body.as_ref(), expected.as_bytes());
    }
}

#[tokio::test]
async fn one_declaration_binds_endpoint_extractors_document_and_combined_methods() {
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Both", "1"))
        .openapi_path("/spec")
        .build()
        .unwrap();
    let metadata = EndpointMetadata::builder()
        .response("401", json!({"description":"Authentication required"}))
        .build();
    routes
        .route(endpoint::<false>("/items"), handle::<false>)
        .method(Method::Get)
        .metadata(metadata.clone())
        .call()
        .unwrap();
    routes
        .route(endpoint::<true>("/items"), handle::<true>)
        .method(Method::Post)
        .metadata(metadata)
        .call()
        .unwrap();
    let state = App::default();
    let app = routes.into_router().unwrap().with_state(state.clone());
    for (method, operation) in [("GET", "Read"), ("HEAD", "Read"), ("POST", "Write")] {
        let response = app
            .clone()
            .oneshot(request(method, "/items"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["x-operation"], operation);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(
            body.as_ref(),
            if method == "HEAD" {
                b"".as_slice()
            } else {
                b"{}".as_slice()
            }
        );
    }
    assert_eq!(state.0.load(Ordering::Relaxed), 3);
    let mut unauthenticated = request("GET", "/items");
    unauthenticated.headers_mut().remove("x-identity");
    assert_eq!(
        app.clone().oneshot(unauthenticated).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let response = app
        .clone()
        .oneshot(request("DELETE", "/items"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "GET, HEAD, POST");
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    assert_eq!(json_body(response).await["status"], 405);
    assert_eq!(state.0.load(Ordering::Relaxed), 3);
    let document = json_body(app.oneshot(request("GET", "/spec")).await.unwrap()).await;
    assert_eq!(document["paths"]["/items"]["get"]["operationId"], "Read");
    assert_eq!(document["paths"]["/items"]["post"]["operationId"], "Write");
    assert!(document["paths"]["/items"]["get"]["responses"]["401"].is_object());
    assert!(document["paths"].get("/spec").is_none());
}

#[tokio::test]
async fn policy_snapshot_covers_extraction_and_method_fallback_despite_outer_options() {
    let policy = EndpointErrorPolicy::builder()
        .format(EndpointErrorFormat::StatusOnly)
        .build()
        .unwrap();
    let options = RouteOptions::builder().endpoint_errors(policy).build();
    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("Empty", "1"))
        .options(options)
        .build()
        .unwrap();
    routes
        .route(endpoint::<false>("/items"), simple::<false>)
        .method(Method::Post)
        .call()
        .unwrap();
    let app: Router = routes
        .into_router()
        .unwrap()
        .layer(Extension(RouteOptions::default()));
    for (request, status) in [
        (request("GET", "/items"), StatusCode::METHOD_NOT_ALLOWED),
        (
            Request::post("/items")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{"))
                .unwrap(),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!response.headers().contains_key(header::CONTENT_TYPE));
        assert!(
            to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .is_empty()
        );
    }
    let document = json_body(app.oneshot(request("GET", "/openapi.json")).await.unwrap()).await;
    assert!(
        document["paths"]["/items"]["post"]["responses"]["400"]
            .get("content")
            .is_none()
    );
}

#[tokio::test]
async fn rejected_registration_does_not_leave_a_route_or_document_entry() {
    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("Atomic", "1"))
        .build()
        .unwrap();
    let metadata = EndpointMetadata::builder()
        .response("400", json!({"description":"Wrong body"}))
        .build();
    let error = routes
        .route(endpoint::<false>("/items"), simple::<false>)
        .method(Method::Get)
        .id("Read")
        .metadata(metadata)
        .call()
        .unwrap_err();
    assert_matches!(error, EndpointRegistrationError::ErrorResponse { .. });
    assert!(
        routes
            .route(endpoint::<true>("/items"), simple::<true>)
            .method(Method::Get)
            .id("Read")
            .call()
            .is_err()
    );
    routes
        .route(endpoint::<false>("/items"), simple::<false>)
        .method(Method::Get)
        .id("Read")
        .call()
        .unwrap();
    assert!(
        routes
            .route(endpoint::<true>("/items"), simple::<true>)
            .method(Method::Post)
            .id("Read")
            .call()
            .is_err()
    );
    routes
        .route(endpoint::<true>("/items"), simple::<true>)
        .method(Method::Post)
        .id("Write")
        .call()
        .unwrap();
    let (app, document) = routes.into_parts();
    let app: Router = app;
    assert_eq!(
        app.oneshot(request("POST", "/items"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let document = document.into_json().unwrap();
    assert_eq!(document["paths"].as_object().unwrap().len(), 1);
    assert_eq!(document["paths"]["/items"].as_object().unwrap().len(), 2);
}

#[tokio::test]
async fn write_methods_share_routing_documentation_and_allow_headers() {
    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("Resources", "1"))
        .build()
        .unwrap();
    routes
        .route(endpoint::<false>("/items"), simple::<false>)
        .method(Method::Get)
        .id("Read")
        .call()
        .unwrap();
    // Register out of order so Allow ordering does not depend on registration.
    for (method, id) in [
        (Method::Delete, "Delete"),
        (Method::Patch, "Patch"),
        (Method::Put, "Put"),
    ] {
        let error = routes
            .route(endpoint::<false>("/items"), simple::<false>)
            .method(method)
            .id(id)
            .call()
            .unwrap_err();
        let cause = std::error::Error::source(&error).unwrap();
        assert!(cause.is::<gqlift_openapi::Error>());
        assert_eq!(
            error.to_string(),
            "Invalid OpenAPI document or endpoint declaration"
        );
        assert!(cause.to_string().contains("endpoint_method"));
        assert_matches!(error, EndpointRegistrationError::Document {
            source: gqlift_openapi::Error::Contract {
                source: gqlift_openapi::ContractError::MethodOperation {
                    method: rejected,
                    kind: gqlift_openapi::OperationKind::Query,
                }
            }
        } if rejected == method);
        routes
            .route(endpoint::<true>("/items"), simple::<true>)
            .method(method)
            .id(id)
            .call()
            .unwrap();
        assert!(
            routes
                .route(endpoint::<true>("/items"), simple::<true>)
                .method(method)
                .id("Duplicate")
                .call()
                .is_err()
        );
    }
    let app: Router = routes.into_router().unwrap();
    let document = json_body(
        app.clone()
            .oneshot(request("GET", "/openapi.json"))
            .await
            .unwrap(),
    )
    .await;
    for (method, id) in [("PUT", "Put"), ("PATCH", "Patch"), ("DELETE", "Delete")] {
        assert_eq!(
            app.clone()
                .oneshot(request(method, "/items"))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            document["paths"]["/items"][method.to_ascii_lowercase()]["operationId"],
            id
        );
    }
    for method in ["POST", "OPTIONS", "QUERY"] {
        let response = app
            .clone()
            .oneshot(request(method, "/items"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            response.headers()[header::ALLOW],
            "GET, HEAD, PUT, PATCH, DELETE"
        );
        assert_eq!(json_body(response).await["status"], 405);
    }
}

#[tokio::test]
async fn endpoint_declared_method_drives_registration_and_rejects_conflicts() {
    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("Declared", "1"))
        .build()
        .unwrap();
    assert_matches!(
        routes
            .route(endpoint::<true>("/items"), simple::<true>)
            .call(),
        Err(EndpointRegistrationError::MissingMethod)
    );
    let declared = || {
        Endpoint::<Op<true>>::builder("/items", &[])
            .method(Method::Patch)
            .build()
            .unwrap()
    };
    assert_matches!(
        routes
            .route(declared(), simple::<true>)
            .method(Method::Post)
            .call(),
        Err(EndpointRegistrationError::Document {
            source: gqlift_openapi::Error::Contract {
                source: gqlift_openapi::ContractError::MethodConflict {
                    declared: Method::Patch,
                    requested: Method::Post,
                }
            }
        })
    );
    routes.route(declared(), simple::<true>).call().unwrap();
    let (app, document) = routes.into_parts();
    let app: Router = app;
    assert_eq!(
        app.clone()
            .oneshot(request("PATCH", "/items"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let response = app.oneshot(request("POST", "/items")).await.unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(response.headers()[header::ALLOW], "PATCH");
    let document = document.into_json().unwrap();
    assert_eq!(document["paths"]["/items"]["patch"]["operationId"], "Write");
    assert!(document["paths"]["/items"].get("post").is_none());
    assert_matches!(
        Endpoint::<Op<false>>::builder("/read", &[])
            .method(Method::Put)
            .build()
            .err(),
        Some(gqlift_openapi::Error::Contract {
            source: gqlift_openapi::ContractError::MethodOperation {
                method: Method::Put,
                kind: gqlift_openapi::OperationKind::Query,
            }
        })
    );
}

#[tokio::test]
async fn document_paths_are_reserved_and_literal_legacy_segments_remain_literal() {
    let mut existing = Document::new("Already registered", "1");
    assert!(!existing.has_routes());
    existing
        .route(
            Method::Get,
            "Read",
            &endpoint::<false>("/items"),
            EndpointMetadata::default(),
        )
        .unwrap();
    assert!(existing.has_routes());
    assert_matches!(
        EndpointRouter::<()>::builder()
            .document(existing)
            .build()
            .err(),
        Some(EndpointRegistrationError::ExistingRoutes)
    );
    for path in ["relative", "/spec?query", "/spec#fragment", "/spec/{id}"] {
        assert!(
            EndpointRouter::<()>::builder()
                .document(Document::new("Path", "1"))
                .openapi_path(path)
                .build()
                .is_err()
        );
    }
    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("Path", "1"))
        .build()
        .unwrap();
    assert!(
        routes
            .route(endpoint::<false>("/openapi.json"), simple::<false>)
            .method(Method::Get)
            .call()
            .is_err()
    );
    routes
        .route(endpoint::<false>("/:literal"), simple::<false>)
        .method(Method::Get)
        .id("Colon")
        .call()
        .unwrap();
    routes
        .route(endpoint::<false>("/*literal"), simple::<false>)
        .method(Method::Get)
        .id("Star")
        .call()
        .unwrap();
    let app: Router = routes.into_router().unwrap();
    for path in ["/:literal", "/*literal"] {
        assert_eq!(
            app.clone()
                .oneshot(request("GET", path))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
    }
}

fn scoped_error_routes(
    codes: Option<&[&str]>,
) -> Result<EndpointRouter<()>, EndpointRegistrationError> {
    let missing = gqlift_axum::EndpointProblem::builder()
        .status(StatusCode::NOT_FOUND)
        .type_uri("https://example.com/problems/missing")
        .title("Missing")
        .build()
        .unwrap();
    let conflict = gqlift_axum::EndpointProblem::builder()
        .status(StatusCode::CONFLICT)
        .type_uri("https://example.com/problems/conflict")
        .title("Conflict")
        .build()
        .unwrap();
    let policy = EndpointErrorPolicy::builder()
        .resolver_error("missing_record", missing)
        .resolver_error("person_exists", conflict)
        .build()
        .unwrap();
    let options = RouteOptions::builder().endpoint_errors(policy).build();
    let defaults = serde_json::Map::from_iter([
        (
            "404".into(),
            json!({"$ref": "#/components/responses/EndpointError404"}),
        ),
        (
            "409".into(),
            json!({"$ref": "#/components/responses/EndpointError409"}),
        ),
        (
            "401".into(),
            json!({"description": "Authentication required"}),
        ),
    ]);
    EndpointRouter::builder()
        .document(Document::new("Scoped", "1"))
        .options(options)
        .default_responses(defaults)
        .maybe_default_error_codes(codes)
        .build()
}

#[test]
fn router_error_codes_are_validated_and_replaced_per_route() {
    assert_matches!(scoped_error_routes(Some(&["unknown"])).err(),
        Some(EndpointRegistrationError::Document {
            source: gqlift_openapi::Error::UnknownErrorCode { code }
        }) if code == "unknown"
    );
    for defaults in [&[][..], &["missing_record"][..]] {
        let mut routes = scoped_error_routes(Some(defaults)).unwrap();
        routes
            .route(endpoint::<false>("/inherit"), simple::<false>)
            .method(Method::Get)
            .id("Inherit")
            .call()
            .unwrap();
        routes
            .route(endpoint::<false>("/clear"), simple::<false>)
            .method(Method::Get)
            .id("Clear")
            .error_codes(&[])
            .call()
            .unwrap();
        routes
            .route(endpoint::<true>("/override"), simple::<true>)
            .method(Method::Post)
            .id("Override")
            .error_codes(&["person_exists"])
            .call()
            .unwrap();
        let spec = routes.into_parts().1.into_json().unwrap();
        let inherited = &spec["paths"]["/inherit"]["get"]["responses"];
        let cleared = &spec["paths"]["/clear"]["get"]["responses"];
        let replaced = &spec["paths"]["/override"]["post"]["responses"];
        assert_eq!(inherited.get("404").is_some(), !defaults.is_empty());
        assert!(inherited.get("409").is_none());
        assert!(cleared.get("404").is_none() && cleared.get("409").is_none());
        assert!(replaced.get("404").is_none() && replaced.get("409").is_some());
        for responses in [inherited, cleared, replaced] {
            assert!(responses.get("422").is_some());
            assert_eq!(responses["401"]["description"], "Authentication required");
        }
    }
}

#[test]
fn route_error_codes_scope_policy_defaults_and_reject_unknown_codes() {
    let mut routes = scoped_error_routes(None).unwrap();

    // Unknown error code is rejected at registration time.
    let err = routes
        .route(endpoint::<false>("/unknown"), simple::<false>)
        .method(Method::Get)
        .error_codes(&["not_in_policy"])
        .call()
        .unwrap_err();
    assert_matches!(
        err,
        EndpointRegistrationError::Document {
            source: gqlift_openapi::Error::UnknownErrorCode { code }
        } if code == "not_in_policy"
    );

    routes
        .route(endpoint::<false>("/items"), simple::<false>)
        .method(Method::Get)
        .id("ListItems")
        .error_codes(&[])
        .call()
        .unwrap();
    routes
        .route(endpoint::<false>("/item"), simple::<false>)
        .method(Method::Get)
        .id("GetItem")
        .error_codes(&["missing_record"])
        .call()
        .unwrap();
    routes
        .route(endpoint::<true>("/items"), simple::<true>)
        .method(Method::Post)
        .id("CreateItem")
        .error_codes(&["person_exists"])
        .call()
        .unwrap();

    routes
        .route(endpoint::<false>("/all-errors"), simple::<false>)
        .method(Method::Get)
        .id("AllErrors")
        .call()
        .unwrap();

    let (_app, document) = routes.into_parts();
    let spec = document.into_json().unwrap();
    let list_responses = &spec["paths"]["/items"]["get"]["responses"];
    assert!(list_responses.get("404").is_none());
    assert!(list_responses.get("409").is_none());
    assert!(list_responses.get("400").is_some());
    assert_eq!(
        list_responses["401"],
        json!({"description": "Authentication required"})
    );

    let get_responses = &spec["paths"]["/item"]["get"]["responses"];
    assert!(get_responses.get("404").is_some());
    assert!(get_responses.get("409").is_none());

    let create_responses = &spec["paths"]["/items"]["post"]["responses"];
    assert!(create_responses.get("409").is_some());
    assert!(create_responses.get("404").is_none());

    let unscoped_responses = &spec["paths"]["/all-errors"]["get"]["responses"];
    assert_eq!(
        unscoped_responses["404"],
        json!({"$ref": "#/components/responses/EndpointError404"})
    );
    assert_eq!(
        unscoped_responses["409"],
        json!({"$ref": "#/components/responses/EndpointError409"})
    );
}

#[test]
fn router_default_responses_attach_shared_middleware_responses_and_omit_405() {
    let mut document = Document::new("Authentication", "1");
    document
        .response_component("Unauthorized", json!({"description": "Unauthorized"}))
        .unwrap();
    let mut default_responses = serde_json::Map::new();
    default_responses.insert(
        "401".into(),
        json!({"$ref": "#/components/responses/Unauthorized"}),
    );
    default_responses.insert("4XX".into(), json!({"description": "Client error"}));
    let mut routes = EndpointRouter::<()>::builder()
        .document(document)
        .default_responses(default_responses)
        .build()
        .unwrap();
    routes
        .route(endpoint::<false>("/private"), simple::<false>)
        .method(Method::Get)
        .id("Private")
        .call()
        .unwrap();
    let custom = EndpointMetadata::builder()
        .response(
            "401",
            json!({"description": "Authentication required by this route"}),
        )
        .build();
    routes
        .route(endpoint::<false>("/custom"), simple::<false>)
        .method(Method::Get)
        .id("Custom")
        .metadata(custom)
        .call()
        .unwrap();

    let (_app, document) = routes.into_parts();
    let spec = document.into_json().unwrap();
    let private_responses = &spec["paths"]["/private"]["get"]["responses"];
    assert_eq!(
        private_responses["401"],
        json!({"$ref": "#/components/responses/Unauthorized"})
    );
    assert_eq!(
        private_responses["400"],
        json!({"$ref": "#/components/responses/EndpointError400"})
    );
    assert_eq!(
        private_responses["4XX"],
        json!({"description": "Client error"})
    );
    assert!(private_responses.get("405").is_none());
    assert_eq!(
        spec["paths"]["/custom"]["get"]["responses"]["401"],
        json!({"description": "Authentication required by this route"})
    );
}

#[test]
fn router_default_responses_validate_early_and_skip_route_owned_statuses() {
    for (key, value) in [
        ("abc", json!({"description": "Invalid key"})),
        ("401", json!("not an object")),
        ("200", json!({"description": "Success"})),
        ("2XX", json!({"description": "Success range"})),
        ("4xx", json!({"description": "Lowercase range"})),
        ("4xX", json!({"description": "Mixed-case range"})),
        ("4Xx", json!({"description": "Mixed-case range"})),
    ] {
        let mut defaults = serde_json::Map::new();
        defaults.insert(key.into(), value);
        let err = EndpointRouter::<()>::builder()
            .document(Document::new("Invalid", "1"))
            .default_responses(defaults)
            .build()
            .err()
            .expect("the builder must reject invalid default responses");
        assert_matches!(
            err,
            EndpointRegistrationError::InvalidDefaultResponse { status, .. } if status == key
        );
    }

    // The builder rejects defaults that conflict with error policy responses.
    for status in ["403", "504"] {
        let mut defaults = serde_json::Map::new();
        defaults.insert(status.into(), json!({"description": "Gateway override"}));
        let err = EndpointRouter::<()>::builder()
            .document(Document::new("Overlap", "1"))
            .default_responses(defaults)
            .build()
            .err()
            .expect("the builder must reject responses that conflict with the error policy");
        assert_matches!(
            err,
            EndpointRegistrationError::ErrorResponse { status: actual } if actual == status
        );
    }

    // A conditional GET route uses its own 304 response instead of the default.
    let mut defaults = serde_json::Map::new();
    defaults.insert(
        "304".into(),
        json!({"description": "Cached response from the proxy"}),
    );
    defaults.insert("429".into(), json!({"description": "Too Many Requests"}));
    let mut routes = EndpointRouter::<()>::builder()
        .document(Document::new("OwnedSkip", "1"))
        .default_responses(defaults)
        .build()
        .unwrap();
    routes
        .route(
            Endpoint::<Op<false>>::builder("/cached", &[])
                .method(Method::Get)
                .conditional_get(true)
                .build()
                .unwrap(),
            simple::<false>,
        )
        .method(Method::Get)
        .id("Cached")
        .call()
        .unwrap();
    routes
        .route(endpoint::<false>("/plain"), simple::<false>)
        .method(Method::Get)
        .id("Plain")
        .call()
        .unwrap();

    let (_app, document) = routes.into_parts();
    let spec = document.into_json().unwrap();
    // The cached route keeps its 304 headers and inherits the 429 default.
    assert!(
        spec["paths"]["/cached"]["get"]["responses"]["304"]
            .get("headers")
            .is_some()
    );
    assert_eq!(
        spec["paths"]["/cached"]["get"]["responses"]["429"],
        json!({"description": "Too Many Requests"})
    );
    // The plain route inherits both default responses.
    assert_eq!(
        spec["paths"]["/plain"]["get"]["responses"]["304"],
        json!({"description": "Cached response from the proxy"})
    );
}
