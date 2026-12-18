//! Problem Details configuration and documented error responses.

use super::*;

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
