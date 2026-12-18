//! Public diagnostics and private error chains.

use super::*;

#[test]
fn resolver_option_adapter_keeps_values_and_has_no_private_cause() {
    let mut value = 1;
    *Some(&mut value)
        .resolver_err("Missing.", "missing")
        .unwrap() = 2;
    assert_eq!(value, 2);
    let error = None::<u8>
        .resolver_err(String::from("Missing."), "missing")
        .unwrap_err();
    assert_eq!(error.message(), "Missing.");
    assert_eq!(error.code(), Some("missing"));
    assert!(std::error::Error::source(&error).is_none());
}

#[test]
fn resolver_result_adapters_support_question_mark_and_retain_parse_errors() {
    fn parse_count(text: &str) -> Result<u32> {
        let count = text
            .parse::<u32>()
            .resolver_err("Invalid count.", String::from("invalid_count"))?;
        Ok(count)
    }

    assert_eq!(parse_count("42").unwrap(), 42);
    let error = parse_count("private input").unwrap_err();
    assert_eq!(error.message(), "Invalid count.");
    assert_eq!(error.code(), Some("invalid_count"));
    assert!(
        std::error::Error::source(&error)
            .unwrap()
            .is::<std::num::ParseIntError>()
    );
    let mut encoded = Vec::new();
    error.encode_into(&mut encoded);
    assert_eq!(
        encoded,
        br#"{"message":"Invalid count.","extensions":{"code":"invalid_count"}}"#,
    );
}

#[test]
fn resolver_result_adapters_redact_backend_details_and_accept_boxed_sources() {
    let source: Box<dyn std::error::Error + Send + Sync> =
        Box::new(std::io::Error::other("private database address"));
    let error = Err::<(), _>(source).internal().unwrap_err();
    assert_eq!(error.message(), "Internal server error.");
    assert_eq!(error.code(), Some("internal_error"));
    let source = std::error::Error::source(&error).unwrap();
    assert!(source.is::<std::io::Error>());
    assert_eq!(source.to_string(), "private database address");
    let mut encoded = Vec::new();
    error.encode_into(&mut encoded);
    assert_eq!(
        encoded,
        br#"{"message":"Internal server error.","extensions":{"code":"internal_error"}}"#,
    );

    let value = String::from("profile");
    let pointer = value.as_ptr();
    let result: std::io::Result<String> = Ok(value);
    let value = result.internal().unwrap();
    assert_eq!(value.as_ptr(), pointer);
}

#[test]
fn field_error_chains_keep_path_context_without_repeating_the_public_message() {
    let failure = ResolverError::builder()
        .message("Profile is unavailable")
        .source(std::io::Error::other("backend disconnected"))
        .build();
    let error = FieldError {
        error: failure.clone(),
        path: vec![
            PathSegment::Field("people"),
            PathSegment::Index(2),
            PathSegment::Field("name"),
        ],
        locations: Vec::new(),
    };
    assert!(std::ptr::eq(failure.extensions(), error.error.extensions()));
    let cause = std::error::Error::source(&failure).unwrap();
    assert!(cause.downcast_ref::<std::io::Error>().is_some());
    assert!(std::ptr::eq(
        cause,
        std::error::Error::source(&error.error).unwrap(),
    ));
    let chain = snafu::ErrorCompat::iter_chain(&error)
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert_eq!(
        chain,
        [
            "GraphQL field error at [Field(\"people\"), Index(2), Field(\"name\")]",
            "Profile is unavailable",
            "backend disconnected",
        ]
    );
}

#[test]
fn input_error_conversions_keep_private_causes_and_encode_only_public_details() {
    use std::error::Error as _;

    use crate::input::InputError;
    let original = InputError::from_resolver(
        "invalid_key",
        ResolverError::builder()
            .message("Invalid key")
            .code("invalid_key")
            .source(std::io::Error::other("private key"))
            .build(),
    )
    .under(PathSegment::Index(2))
    .under(PathSegment::Field("keys"));
    let operation = operation::Error::from(original.clone());
    let endpoint = contract::ExecutionError::from(original.clone());
    let subscription = subscription::Error::from(original);
    for source in [operation.source(), endpoint.source(), subscription.source()] {
        let input = source.unwrap().downcast_ref::<InputError>().unwrap();
        assert_eq!(
            input.source().unwrap().source().unwrap().to_string(),
            "private key"
        );
        let mut bytes = Vec::new();
        input.encode_into(&mut bytes);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({
                "message": "Invalid key", "extensions": {"code":"invalid_key","inputPath":["keys",2]}
            })
        );
    }
}

#[test]
fn error_builder_replaces_extensions_and_completed_errors_share_the_payload() {
    let error = ResolverError::builder()
        .code("initial")
        .extension("code", "replacement")
        .extension("retryable", false)
        .message(String::from("public message"))
        .code(String::from("backend"))
        .extension("retryable", true)
        .build();
    assert!(std::error::Error::source(&error).is_none());
    let cloned = error.clone();
    assert!(std::ptr::eq(error.message(), cloned.message()));
    assert!(std::ptr::eq(error.extensions(), cloned.extensions()));
    assert_eq!(error.extensions().len(), 2);
    assert_eq!(error.code(), Some("backend"));
    assert_eq!(
        error.extensions()["retryable"],
        ExtensionValue::Boolean(true)
    );
}

#[test]
fn plain_errors_omit_optional_members_and_backend_causes() {
    let plain = ResolverError::builder().message("public message").build();
    assert!(std::error::Error::source(&plain).is_none());
    assert!(plain.extensions().is_empty());
    assert_eq!(plain.code(), None);
    let mut bytes = Vec::new();
    crate::json::errors(
        &mut bytes,
        &[FieldError {
            error: ResolverError::builder()
                .message("public message")
                .source(std::io::Error::other("private cause"))
                .build(),
            path: vec![PathSegment::Field("alias")],
            locations: Vec::new(),
        }],
    );
    assert_eq!(bytes, br#"[{"message":"public message","path":["alias"]}]"#);
}
