//! Response encoding, directive views, and byte limits.

use super::*;

#[test]
fn encoded_response_body_str_borrows_unicode_and_checks_modified_bytes() {
    let mut response = operation::EncodedResponse {
        body: "{\"data\":\"こんにちは\"}".as_bytes().to_vec(),
        status: operation::ExecutionStatus::Success,
        cache_policy: CachePolicy::NoStore,
        vary: Vary::new(),
    };
    let body = response.body_str().unwrap();
    assert_eq!(body, "{\"data\":\"こんにちは\"}");
    assert_eq!(body.as_ptr(), response.body.as_ptr());
    response.body = vec![0xff];
    assert_eq!(response.body_str().unwrap_err().valid_up_to(), 0);
}

#[test]
fn repeated_directive_iteration_outlives_the_borrowed_view() {
    use wiring::directives::{Application, Repeated};

    struct Detail(String);
    let applications = [
        Some(Detail("first".into())),
        None,
        Some(Detail("second".into())),
    ]
    .map(|directive| Application {
        directive,
        source: None,
        is_extension: false,
        extension: None,
    });
    let mut values = {
        let repeated = Repeated::new(&applications, |value| value.directive.as_ref());
        IntoIterator::into_iter(&repeated)
    };
    let first = values.next().unwrap();
    assert!(std::ptr::eq(
        first,
        applications[0].directive.as_ref().unwrap(),
    ));
    assert_eq!(first.0, "first");
    assert_eq!(values.next().unwrap().0, "second");
    assert!(values.next().is_none());
}

#[test]
fn encoding_returns_field_error_status_including_null_data() {
    use operation::ExecutionStatus;

    struct Data;
    impl execution::Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut output::Buffer<'_>,
        ) -> std::result::Result<(), output::Aborted> {
            output.extend_from_slice(br#"{"errors":["nested"]}"#)
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<FieldError>,
            _on_error: crate::execution::ErrorBehavior,
        ) -> output::CompletionStatus {
            output::CompletionStatus::Complete
        }
    }

    for completion_status in [
        output::CompletionStatus::Complete,
        output::CompletionStatus::PropagateNull,
    ] {
        for has_errors in [false, true] {
            let errors = if has_errors {
                vec![FieldError {
                    error: ResolverError::builder().message("failed").build(),
                    path: vec![PathSegment::Field("value")],
                    locations: Vec::new(),
                }]
            } else {
                Vec::new()
            };
            let response = wiring::completed(Data, errors, completion_status);
            let mut bytes = Vec::new();
            let status = response.encode_into(&mut bytes).unwrap();
            assert_eq!(
                status.status,
                if has_errors {
                    ExecutionStatus::FieldErrors
                } else {
                    ExecutionStatus::Success
                }
            );
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["data"].is_null(), completion_status.propagates_null());
            assert_eq!(body.get("errors").is_some(), has_errors);
        }
    }
}

#[test]
fn encode_into_budgeted_discards_partial_output_and_records_response_bytes() {
    use execution::{ExecutionBudget, ExecutionLimits};
    use operation::ExecutionStatus;

    struct Data(&'static str);
    impl execution::Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut output::Buffer<'_>,
        ) -> std::result::Result<(), output::Aborted> {
            let mut writer = output::ObjectWriter::new(output);
            writer.field("value", |buf| buf.write_str(self.0))?;
            writer.finish()
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<FieldError>,
            _on_error: crate::execution::ErrorBehavior,
        ) -> output::CompletionStatus {
            output::CompletionStatus::Complete
        }
    }

    let response = wiring::completed(
        Data("hello world"),
        Vec::new(),
        output::CompletionStatus::Complete,
    );
    // Exact JSON is `{"data":{"value":"hello world"}}` (32 bytes).
    let ok_budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(32).build());
    let mut bytes = b"prefix:".to_vec();
    let result = response
        .encode_into_budgeted(Some(&ok_budget), &mut bytes)
        .unwrap();
    assert_eq!(result.status, ExecutionStatus::Success);
    assert_eq!(ok_budget.stats().response_bytes, 32);
    assert!(!ok_budget.stats().stopped);
    assert_eq!(&bytes, br#"prefix:{"data":{"value":"hello world"}}"#);

    let tight_budget =
        ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(31).build());
    let mut bytes = b"prefix:".to_vec();
    let result = response
        .encode_into_budgeted(Some(&tight_budget), &mut bytes)
        .unwrap();
    assert_eq!(result.status, ExecutionStatus::FieldErrors);
    assert_eq!(result.cache_policy, CachePolicy::NoStore);
    assert!(tight_budget.stats().stopped);
    let payload: serde_json::Value =
        serde_json::from_slice(bytes.strip_prefix(b"prefix:").unwrap()).unwrap();
    assert!(payload["data"].is_null());
    assert_eq!(
        payload["errors"][0]["extensions"]["code"],
        "execution_limit"
    );
    assert_eq!(
        payload["errors"][0]["extensions"]["resource"],
        "response_bytes"
    );
    assert_eq!(payload["errors"][0]["extensions"]["limit"], "31");

    #[cfg(feature = "operation-directives")]
    {
        // A policy rejection has no data and must retain request-error status.
        let rejected = wiring::context_rejected::<Data>(
            ResolverError::builder()
                .message("denied".repeat(200))
                .code("denied")
                .build(),
        );
        let budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(64).build());
        let mut bytes = b"prefix:".to_vec();
        let result = rejected
            .encode_into_budgeted(Some(&budget), &mut bytes)
            .unwrap();
        assert_eq!(result.status, ExecutionStatus::RequestError);
        assert_eq!(result.cache_policy, CachePolicy::NoStore);
        assert!(budget.stats().stopped);
        assert_eq!(budget.stats().response_bytes, 0);
        let payload: serde_json::Value =
            serde_json::from_slice(bytes.strip_prefix(b"prefix:").unwrap()).unwrap();
        assert!(payload.get("data").is_none());
        assert_eq!(
            payload["errors"][0]["extensions"]["resource"],
            "response_bytes"
        );
    }

    // Aborted responses also enforce `max_response_bytes`.
    let aborted =
        wiring::aborted::<Data>(ResolverError::builder().message("a".repeat(200)).build());
    let aborted_budget =
        ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(50).build());
    let mut bytes = Vec::new();
    let result = aborted
        .encode_into_budgeted(Some(&aborted_budget), &mut bytes)
        .unwrap();
    assert_eq!(result.status, ExecutionStatus::FieldErrors);
    assert!(aborted_budget.stats().stopped);
    let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        payload["errors"][0]["extensions"]["resource"],
        "response_bytes"
    );
}

#[test]
fn encode_endpoint_into_overflow_truncates_and_returns_execution_limit() {
    use contract::{ExecutionError, Operation, OperationType, ResponseFields};
    use execution::{ExecutionBudget, ExecutionLimits};

    struct Op;
    static CONTRACT: Operation = Operation {
        name: "Op",
        description: None,
        kind: operation::Kind::Query,
        request_policy: false,
        variables: &[],
        documentation: contract::Documentation::EMPTY,
        scalars: &[],
        fields: &[],
    };
    impl OperationType for Op {
        const CONTRACT: &'static Operation = &CONTRACT;
        type Inputs<'a> = ();
        fn decode(
            _: &(impl crate::contract::EndpointInput + ?Sized),
        ) -> std::result::Result<(), input::InputError> {
            Ok(())
        }
    }
    struct Data(&'static str);
    impl ResponseFields for Data {
        type Op = Op;
        const CONTRACT: &'static Operation = &CONTRACT;
        fn encode_field(
            &self,
            _: &str,
            _: &mut output::Buffer<'_>,
        ) -> Option<std::result::Result<(), output::Aborted>> {
            None
        }
    }
    impl execution::Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut output::Buffer<'_>,
        ) -> std::result::Result<(), output::Aborted> {
            let mut writer = output::ObjectWriter::new(output);
            writer.field("value", |buf| buf.write_str(self.0))?;
            writer.finish()
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<FieldError>,
            _on_error: crate::execution::ErrorBehavior,
        ) -> output::CompletionStatus {
            output::CompletionStatus::Complete
        }
    }

    let response = wiring::completed(
        Data("hello world"),
        Vec::new(),
        output::CompletionStatus::Complete,
    );
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(10).build());
    let mut bytes = b"keep:".to_vec();
    let error = response
        .encode_endpoint_into(
            crate::contract::EndpointEncoding::builder(&mut bytes)
                .encoding_budget(&budget)
                .build(),
        )
        .unwrap_err();
    assert_eq!(&bytes, b"keep:");
    assert!(budget.stats().stopped);
    match error {
        ExecutionError::Fields { errors } => {
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].error.code(), Some("execution_limit"));
            assert_eq!(
                errors[0].error.extensions().get("resource"),
                Some(&ExtensionValue::String("response_bytes".into()))
            );
        }
        other => panic!("expected ExecutionError::Fields, got {other:?}"),
    }
}
