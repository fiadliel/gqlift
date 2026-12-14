//! HTTP input presentation uses bindings while retaining raw shared diagnostics.

#![allow(
    clippy::unused_async_trait_impl,
    reason = "Exercise the generated resolver contracts."
)]

use std::{
    borrow::Cow,
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, request::Parts},
};
use gqlift::ResolverContext;
use gqlift_axum::{EndpointHandler, EndpointRouter, RouteOptions};
use gqlift_openapi::{
    Binding, Document, Endpoint, EndpointErrorFormat, EndpointErrorPolicy, EndpointProblem, Method,
};
use serde_json::{Value, json};
use tower::ServiceExt;

mod schema {
    gqlift::include_schema!("rest-inputs.rs");
}

#[derive(Default)]
struct Api {
    calls: AtomicUsize,
}

impl schema::Schema for Api {
    type Request = ();
    type Loaders = ();
}
impl schema::objects::query::Resolvers for Api {
    async fn resolve_books<'a>(
        &'a self,
        _cx: schema::objects::query::context::Books<'a, Self>,
    ) -> gqlift::Result<Vec<Cow<'a, str>>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(vec![])
    }
    async fn resolve_book<'a>(
        &'a self,
        _cx: schema::objects::query::context::Book<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("book".into())
    }
}
impl schema::objects::mutation::Resolvers for Api {
    async fn resolve_add_book<'a>(
        &'a self,
        _cx: schema::objects::mutation::context::AddBook<'a, Self>,
    ) -> gqlift::Result<Cow<'a, str>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("created".into())
    }
}

fn creation() -> Endpoint<schema::operations::add_book::Op> {
    Endpoint::new(
        "/books",
        &[
            Binding::Body {
                variable: "kind",
                name: "genre",
            },
            Binding::Body {
                variable: "input",
                name: "metadata",
            },
        ],
    )
    .unwrap()
    .with_method(Method::Post)
    .unwrap()
}

fn router(options: RouteOptions) -> (Router, Arc<Api>) {
    let api = Arc::new(Api::default());
    let handler = EndpointHandler::new(
        |api: &Arc<Api>| api.as_ref(),
        |_: &Arc<Api>, _: &Parts| Ok::<_, Infallible>(ResolverContext::new((), ())),
    );
    let mut routes = EndpointRouter::builder()
        .document(Document::new("Books", "1"))
        .options(options)
        .build()
        .unwrap();
    routes.route_with(creation(), &handler).call().unwrap();
    routes
        .route_with(
            Endpoint::<schema::operations::add_book::Op>::new(
                "/json-books",
                &[
                    Binding::Body {
                        variable: "kind",
                        name: "genre",
                    },
                    Binding::QueryJson {
                        variable: "input",
                        name: "metadata",
                    },
                ],
            )
            .unwrap()
            .with_method(Method::Post)
            .unwrap(),
            &handler,
        )
        .id("AddBookQueryJson")
        .call()
        .unwrap();
    routes
        .route_with(
            Endpoint::<schema::operations::list_books::Op>::new(
                "/books",
                &[
                    Binding::Query {
                        variable: "limit",
                        name: "first",
                    },
                    Binding::Query {
                        variable: "genre",
                        name: "genre",
                    },
                ],
            )
            .unwrap()
            .with_method(Method::Get)
            .unwrap(),
            &handler,
        )
        .call()
        .unwrap();
    routes
        .route_with(
            Endpoint::<schema::operations::get_book::Op>::new(
                "/books/{bookId}",
                &[Binding::Path {
                    variable: "id",
                    name: "bookId",
                }],
            )
            .unwrap()
            .with_method(Method::Get)
            .unwrap(),
            &handler,
        )
        .call()
        .unwrap();
    (
        routes.into_router().unwrap().with_state(Arc::clone(&api)),
        api,
    )
}

fn get(path: &str) -> Request<Body> {
    Request::get(path).body(Body::empty()).unwrap()
}
fn post(body: &str) -> Request<Body> {
    Request::post("/books")
        .header("content-type", "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}
fn post_query_json(encoded: &str) -> Request<Body> {
    let mut request = post(r#"{"isbn":"978","genre":"FICTION"}"#);
    *request.uri_mut() = format!("/json-books?metadata={encoded}").parse().unwrap();
    request
}
async fn problem(router: Router, request: Request<Body>, expected: StatusCode) -> Value {
    let response = router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), expected);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(body["status"], expected.as_u16());
    assert_eq!(body["detail"], body["errors"][0]["detail"]);
    assert!(!body["detail"].as_str().unwrap().contains("Variable"));
    body
}

#[tokio::test]
async fn required_and_enum_errors_use_http_names_and_allowed_values() {
    let (router, api) = router(RouteOptions::default());
    for (request, code, path, detail) in [
        (
            post(r#"{"isbn":"978"}"#),
            "input_required",
            json!(["body", "genre"]),
            "Body field \"genre\" is required.",
        ),
        (
            post(r#"{"isbn":"978","genre":"OTHER"}"#),
            "input_enum_value",
            json!(["body", "genre"]),
            "Body field \"genre\" must be one of \"FICTION\", \"NONFICTION\".",
        ),
        (
            post(r#"{"isbn":"978","genre":null}"#),
            "input_non_null",
            json!(["body", "genre"]),
            "Body field \"genre\" must not be null.",
        ),
        (
            get("/books?first=1&genre=OTHER"),
            "input_enum_value",
            json!(["query", "genre"]),
            "Query parameter \"genre\" must be one of \"FICTION\", \"NONFICTION\".",
        ),
    ] {
        let body = problem(router.clone(), request, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(body["errors"][0]["code"], code);
        assert_eq!(body["errors"][0]["path"], path);
        assert_eq!(body["detail"], detail);
    }
    let body = problem(
        router.clone(),
        get("/books?first=1&first=2"),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(body["errors"][0]["code"], "input_duplicate_parameter");
    assert_eq!(body["errors"][0]["path"], json!(["query", "first"]));
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn invalid_integers_and_unknown_parameters_have_consistent_http_paths() {
    let (router, api) = router(RouteOptions::default());
    for uri in [
        "/books?first=nope",
        "/books?first=2147483648",
        "/books?first=1.5",
    ] {
        let body = problem(router.clone(), get(uri), StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(body["errors"][0]["path"], json!(["query", "first"]));
        assert_eq!(
            body["detail"],
            "Query parameter \"first\" must be a 32-bit signed integer between -2147483648 and 2147483647."
        );
    }
    let body = problem(
        router.clone(),
        get("/books"),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(body["errors"][0]["path"], json!(["query", "first"]));
    assert_eq!(body["detail"], "Query parameter \"first\" is required.");
    let body = problem(
        router.clone(),
        get("/books/nope"),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(body["errors"][0]["path"], json!(["path", "bookId"]));
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .starts_with("Path parameter \"bookId\" must be a 32-bit signed integer")
    );
    for (request, path, detail) in [
        (
            get("/books?first=1&sort=title"),
            json!(["query", "sort"]),
            "Unknown query parameter \"sort\".",
        ),
        (
            post(r#"{"isbn":"978","genre":"FICTION","extra":true}"#),
            json!(["body", "extra"]),
            "Unknown body field \"extra\".",
        ),
    ] {
        let body = problem(router.clone(), request, StatusCode::UNPROCESSABLE_ENTITY).await;
        assert_eq!(body["errors"][0]["path"], path);
        assert_eq!(body["detail"], detail);
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn nested_inputs_retain_object_names_and_list_indices_after_binding_renames() {
    let (router, _) = router(RouteOptions::default());
    let body = problem(router.clone(), post(r#"{"isbn":"978","genre":"FICTION","metadata":{"editions":[{"year":2024,"genre":"OTHER"}]}}"#), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(
        body["errors"][0]["path"],
        json!(["body", "metadata", "editions", 0, "genre"])
    );
    assert_eq!(
        body["detail"],
        "Body field \"metadata.editions[0].genre\" must be one of \"FICTION\", \"NONFICTION\"."
    );
    let body = problem(router, post(r#"{"isbn":"978","genre":"FICTION","metadata":{"editions":[{"year":2024,"genre":"FICTION","extra":true}]}}"#), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(
        body["errors"][0]["path"],
        json!(["body", "metadata", "editions", 0, "extra"])
    );
    assert_eq!(
        body["detail"],
        "Body field \"metadata.editions[0].extra\" is not allowed."
    );
}

#[tokio::test]
async fn malformed_json_has_a_detail_and_body_path_and_status_only_policy_still_applies() {
    let (router_default, api) = router(RouteOptions::default());
    let body = problem(router_default.clone(), post("{"), StatusCode::BAD_REQUEST).await;
    assert_eq!(body["errors"][0]["code"], "invalid_json");
    assert_eq!(body["errors"][0]["path"], json!(["body"]));
    let detail = body["detail"].as_str().unwrap();
    assert!(
        detail.starts_with("Request body must contain valid JSON:"),
        "{detail}"
    );
    assert!(detail.contains("line 1 column 1"), "{detail}");
    let body = problem(
        router_default,
        post_query_json("%7B"),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert_eq!(body["errors"][0]["code"], "invalid_json");
    assert_eq!(body["errors"][0]["path"], json!(["query", "metadata"]));
    assert_eq!(api.calls.load(Ordering::Relaxed), 0);

    let options = RouteOptions::builder()
        .endpoint_errors(
            EndpointErrorPolicy::builder()
                .format(EndpointErrorFormat::StatusOnly)
                .build()
                .unwrap(),
        )
        .build();
    let (router, _) = router(options);
    let response = router.clone().oneshot(post("{")).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
    let response = router.oneshot(post(r#"{"isbn":"978"}"#)).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn duplicate_json_keys_keep_the_last_value_in_bodies_and_json_query_values() {
    use std::fmt::Write;

    let (router, api) = router(RouteOptions::default());
    let query = r#"{"editions":false,"editions":[{"year":"invalid","year":2024,"genre":"OTHER","genre":"FICTION"}]}"#;
    let encoded = query.bytes().fold(String::new(), |mut encoded, byte| {
        write!(encoded, "%{byte:02X}").unwrap();
        encoded
    });
    // Every overwritten value violates the schema; success proves the final
    // value reaches validation, including at the nested object/list boundary.
    for request in [
        post(
            r#"{"isbn":false,"isbn":"978","genre":"OTHER","genre":"FICTION","metadata":false,"metadata":{"editions":false,"editions":[{"year":"invalid","year":2024,"genre":"OTHER","genre":"FICTION"}]}}"#,
        ),
        post_query_json(&encoded),
    ] {
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap())
                .unwrap();
        assert_eq!(body, json!({"addBook":"created"}));
    }
    assert_eq!(api.calls.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn non_object_bodies_use_a_rest_code_and_preserve_the_raw_code() {
    let (router, _) = router(RouteOptions::default());
    let body = problem(router, post("[]"), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert_eq!(body["detail"], "Request body must be a JSON object.");
    assert_eq!(body["errors"][0]["code"], "body_object");
    assert_eq!(body["errors"][0]["path"], json!(["body"]));

    let endpoint = creation();
    let body = json!([]);
    let raw = endpoint.bind(&[], &[], Some(&body)).err().unwrap();
    assert_eq!(endpoint.input_diagnostic(&raw).code, "body_object");
    assert_eq!(raw.code(), "variables_object");
}

#[tokio::test]
async fn openapi_lists_builtin_and_mapped_input_codes_without_closing_custom_codes() {
    let invalid_page = EndpointProblem::builder()
        .status(StatusCode::UNPROCESSABLE_ENTITY)
        .type_uri("https://example.test/problems/invalid-page")
        .title("Invalid page")
        .build()
        .unwrap();
    let options = RouteOptions::builder()
        .endpoint_errors(
            EndpointErrorPolicy::builder()
                .resolver_error("invalid_page", invalid_page)
                .build()
                .unwrap(),
        )
        .build();
    let (router, _) = router(options);
    let response = router.oneshot(get("/openapi.json")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let document: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), usize::MAX).await.unwrap()).unwrap();
    for (status, expected) in [
        ("400", vec!["invalid_json"]),
        (
            "422",
            vec![
                "body_object",
                "input_required",
                "input_type",
                "input_non_null",
                "input_enum_value",
                "input_int_range",
                "input_unknown_parameter",
                "input_duplicate_parameter",
                "input_unknown_field",
                "input_one_of",
                "scalar_type",
            ],
        ),
    ] {
        let schema = &document["components"]["schemas"][format!("EndpointError{status}")];
        let generic = schema.get("anyOf").map_or(schema, |variants| {
            variants
                .as_array()
                .unwrap()
                .iter()
                .find(|schema| schema["properties"]["type"]["const"] == "about:blank")
                .unwrap()
        });
        let codes = &generic["properties"]["errors"]["items"]["properties"]["code"]["anyOf"];
        let known = codes[0]["enum"].as_array().unwrap();
        assert_eq!(known.len(), expected.len());
        for code in expected {
            assert!(known.contains(&json!(code)), "{status}: {code}: {known:?}");
        }
        assert!(!known.contains(&json!("variables_object")));
        assert!(!known.contains(&json!("input_duplicate_field")));
        assert!(
            codes
                .as_array()
                .unwrap()
                .iter()
                .any(|schema| schema["type"] == "string" && schema.get("enum").is_none())
        );
    }
    let variants = document["components"]["schemas"]["EndpointError422"]["anyOf"]
        .as_array()
        .unwrap();
    let mapped = variants
        .iter()
        .find(|schema| {
            schema["properties"]["type"]["const"] == "https://example.test/problems/invalid-page"
        })
        .unwrap();
    assert_eq!(
        mapped["properties"]["errors"]["items"]["properties"]["code"]["enum"],
        json!(["invalid_page"])
    );
}

#[test]
fn lazy_body_errors_use_the_bound_variable_even_when_names_collide() {
    let endpoint = Endpoint::<schema::operations::add_book::Op>::new(
        "/books",
        &[
            Binding::Body {
                variable: "kind",
                name: "input",
            },
            Binding::Body {
                variable: "input",
                name: "metadata",
            },
        ],
    )
    .unwrap();
    let body: gqlift_server::JsonVariables<'_> =
        serde_json::from_str(r#"{"isbn":"978","input":"\ud800"}"#).unwrap();
    let variables = endpoint.bind(&[], &[], Some(&body)).unwrap();
    let raw = variables.decode().unwrap_err();
    assert_eq!(raw.code(), "invalid_json");
    assert_eq!(serde_json::to_value(raw.path()).unwrap(), json!(["kind"]));
    let diagnostic = endpoint.input_diagnostic(&raw);
    assert_eq!(
        serde_json::to_value(diagnostic.path).unwrap(),
        json!(["body", "input"])
    );
}

#[test]
fn http_presentation_preserves_the_raw_shared_input_error() {
    let endpoint = creation();
    let body = json!({"isbn":"978"});
    let variables = endpoint.bind(&[], &[], Some(&body)).unwrap();
    let raw = variables.decode().unwrap_err();
    let original = raw.message().into_owned();
    assert!(
        original.contains("Variable $kind of type Genre!"),
        "{original}"
    );
    let diagnostic = endpoint.input_diagnostic(&raw);
    assert_eq!(diagnostic.detail, "Body field \"genre\" is required.");
    assert_eq!(
        serde_json::to_value(diagnostic.path).unwrap(),
        json!(["body", "genre"])
    );
    assert_eq!(raw.message(), original);
    assert_eq!(serde_json::to_value(raw.path()).unwrap(), json!(["kind"]));
}
