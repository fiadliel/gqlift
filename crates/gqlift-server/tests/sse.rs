//! SSE negotiation and terminal error policy.

use gqlift_server::sse;
use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{ACCEPT, CONTENT_TYPE},
};

#[test]
fn sse_post_negotiates_quality_exclusions_and_json_content() {
    for (accept, accepted) in [
        ("text/event-stream", true),
        ("text/*", true),
        ("*/*", true),
        ("application/json", false),
        ("text/event-stream;q=0", false),
        ("*/*;q=1,text/event-stream;q=0", false),
        ("text/event-stream;charset=utf-8", true),
        ("text/event-stream;charset=latin1", false),
        ("text/event-stream;q=invalid", false),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static(accept));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let result = sse::for_post(&headers);
        if accepted {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().status, StatusCode::NOT_ACCEPTABLE);
        }
    }
    let mut headers = HeaderMap::new();
    headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
    assert_eq!(
        sse::for_post(&headers).unwrap_err().status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
}

#[test]
fn terminal_errors_preserve_public_extensions_and_hide_private_causes() {
    let failure = gqlift::ResolverError::builder()
        .message("Permission expired")
        .code("expired")
        .extension("retryable", false)
        .extension(
            "nested",
            gqlift::ExtensionValue::List(vec!["value".into(), 7.into()]),
        )
        .source(std::io::Error::other("private backend information"))
        .build();
    for error in [
        gqlift::subscription::Error::Request {
            source: failure.clone(),
        },
        gqlift::subscription::Error::Source {
            source: failure.clone(),
        },
        gqlift::subscription::Error::Stream {
            source: failure.clone(),
        },
        gqlift::subscription::Error::Context { source: failure },
    ] {
        let body = sse::subscription_error(&error);
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"errors":[{
                "message":"Permission expired",
                "extensions":{"code":"expired","retryable":false,"nested":["value",7]}
            }]})
        );
    }
    let error = gqlift::input::InputError::new(gqlift::input::InputErrorKind::NonNull)
        .under(gqlift::PathSegment::Field("id"));
    let body = sse::subscription_error(&gqlift::subscription::Error::Input { source: error });
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        value["errors"][0]["extensions"]["inputPath"],
        serde_json::json!(["id"])
    );
}
