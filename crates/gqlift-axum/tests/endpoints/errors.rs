//! Error chains, private diagnostics, and logging.

use super::*;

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
