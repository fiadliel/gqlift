//! Protocol validation and connection lifecycle without a runtime.

use gqlift_server::ws::{ClientMessage, Close, Connection, Payload, ServerMessage, errors};
use serde_json::{Value, json};

#[test]
fn control_payloads_preserve_nested_marker_keys() {
    let raw = r#"{"meta":[{"$serde_json::private::Number":"42"},{"$serde_json::private::RawValue":"false"}]}"#;
    for kind in ["connection_init", "ping", "pong"] {
        let text = format!(r#"{{"type":"{kind}","payload":{raw}}}"#);
        let (ClientMessage::ConnectionInit { payload }
        | ClientMessage::Ping { payload }
        | ClientMessage::Pong { payload }) = ClientMessage::decode(&text).unwrap()
        else {
            panic!("expected a control message for {kind}");
        };
        let echoed = ServerMessage::Pong {
            payload: payload.as_ref(),
        }
        .encode();
        assert_eq!(echoed, format!(r#"{{"type":"pong","payload":{raw}}}"#));
    }
}

#[test]
fn validates_client_shapes_and_retains_raw_envelopes() {
    for input in [
        r#"{"type":"connection_init"}"#,
        r#"{"type":"connection_init","payload":null}"#,
        r#"{"type":"ping","payload":{"nonce":1}}"#,
        r#"{"type":"pong"}"#,
        r#"{"type":"complete","id":"unknown"}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":"query Q { value }","variables":null}}"#,
    ] {
        ClientMessage::decode(input).unwrap();
    }
    for input in [
        "null",
        "[]",
        "{",
        r#"{"type":"unknown"}"#,
        r#"{"type":"connection_ack"}"#,
        r#"{"type":"next","id":"1","payload":{}}"#,
        r#"{"type":"connection_init","payload":[]}"#,
        r#"{"type":"ping","payload":1}"#,
        r#"{"type":"complete"}"#,
        r#"{"type":"complete","id":1}"#,
        r#"{"type":"complete","id":""}"#,
        r#"{"type":"subscribe","id":"","payload":{"query":"{x}"}}"#,
        r#"{"type":"subscribe","id":"1"}"#,
        r#"{"type":"subscribe","id":"1","payload":{"operationName":"Q"}}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":null}}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":"{x}","variables":[]}}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":"{x}","variables":{"\ud800":1}}}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":"{x}","extensions":false}}"#,
        r#"{"type":"ping","type":"pong"}"#,
        r#"{"type":"ping","payload":{"$serde_json::private::RawValue":"false"},"payload":{}}"#,
        r#"{"type":"ping","payload":[{"$serde_json::private::RawValue":"false"}]}"#,
        r#"{"type":"ping","unused":"\ud800"}"#,
        r#"{"type":"complete","id":"1","payload":{"x":"\udc00"}}"#,
        r#"{"type":"subscribe","id":"1","payload":{"query":"{x}","variables":{"x":"\ud800","x":2}}}"#,
    ] {
        assert_eq!(
            ClientMessage::decode(input).unwrap_err(),
            Close::INVALID,
            "{input}"
        );
    }
    let text = r#"{"type":"subscribe","id":"a\"b","payload":{ "query": "{x}", "variables": {"x":"a\\b"}, "extensions":{"tenant":"one"} }}"#;
    let ClientMessage::Subscribe(operation) = ClientMessage::decode(text).unwrap() else {
        panic!()
    };
    assert_eq!(operation.id, "a\"b");
    assert!(operation.payload().contains("\"extensions\""));
    let request = operation.request();
    assert_eq!(request.query.as_deref(), Some("{x}"));
    assert_eq!(request.variables.raw("x").unwrap(), r#""a\\b""#);
}

#[test]
fn initialization_and_ids_follow_protocol_lifecycle() {
    let mut connection = Connection::default();
    assert_eq!(connection.subscribe("a"), Err(Close::UNAUTHORIZED));
    connection.initialize().unwrap();
    assert_eq!(connection.subscribe("a"), Err(Close::UNAUTHORIZED));
    assert_eq!(connection.initialize(), Err(Close::TOO_MANY_INIT));
    connection.acknowledge();
    connection.subscribe("a").unwrap();
    connection.subscribe("b").unwrap();
    assert_eq!(connection.subscribe("a"), Err(Close::DUPLICATE_ID));
    connection.complete("unknown");
    connection.complete("a");
    connection.subscribe("a").unwrap();
    assert_eq!(connection.initialize(), Err(Close::TOO_MANY_INIT));
}

#[test]
fn frames_wrap_raw_results_and_terminal_error_arrays() {
    let response = br#"{"data":{"field":null},"errors":[{"message":"Public failure","extensions":{"code":"public"}}]}"#;
    let raw = Payload::parse(response).unwrap();
    let frame: Value = serde_json::from_str(
        &ServerMessage::Next {
            id: "a\"b",
            payload: raw,
        }
        .encode(),
    )
    .unwrap();
    assert_eq!(
        frame,
        json!({"type":"next","id":"a\"b","payload":serde_json::from_slice::<Value>(response).unwrap()})
    );
    let frame: Value = serde_json::from_str(
        &ServerMessage::Error {
            id: "a",
            payload: errors(response).unwrap(),
        }
        .encode(),
    )
    .unwrap();
    assert!(frame["payload"].is_array());
    assert_eq!(frame["payload"][0]["extensions"]["code"], "public");
    assert_eq!(
        ServerMessage::Complete { id: "a" }.encode(),
        r#"{"type":"complete","id":"a"}"#
    );
}

#[test]
fn marker_keys_survive_subscription_input_and_output() {
    let value = r#"[{"\u0024serde_json::private::RawValue":"false","n":1.2300e+4}]"#;
    let payload = format!(r#"{{"query":"{{x}}","variables":{{"x":{value}}}}}"#);
    let frame = format!(r#"{{"type":"subscribe","id":"a","payload":{payload}}}"#);
    let ClientMessage::Subscribe(op) = ClientMessage::decode(&frame).unwrap() else {
        panic!("expected subscribe");
    };
    assert_eq!(op.payload(), payload);
    assert_eq!(op.request().variables.raw("x"), Some(value));

    let body = format!(r#"{{"data":{{"x":{value}}},"errors":{value}}}"#);
    let next = ServerMessage::Next {
        id: "a",
        payload: Payload::parse(body.as_bytes()).unwrap(),
    };
    assert_eq!(
        next.encode(),
        format!(r#"{{"type":"next","id":"a","payload":{body}}}"#)
    );
    assert_eq!(errors(body.as_bytes()).unwrap().as_str(), value);
}

#[test]
fn frame_payloads_require_one_complete_value() {
    for invalid in ["", "{}", "[]", "true false", "null,1", "[]}", "[1,]"] {
        let payload = Payload::parse(invalid.as_bytes());
        assert_eq!(payload.is_ok(), matches!(invalid, "{}" | "[]"), "{invalid}");
    }
    assert!(Payload::parse(&[0xff]).is_err());
    assert!(errors(br#"{"errors":null}"#).is_err());
    assert!(errors(br#"{"errors":[],"errors":[]}"#).is_err());
}

#[test]
fn persisted_subscriptions_follow_document_policy() {
    let options = gqlift_server::http::RequestOptions::builder()
        .document_policy(gqlift_server::DocumentPolicy::TrustedOnly)
        .build();
    let message = r#"{"type":"subscribe","id":"1","payload":{"documentId":"x-app:1"}}"#;
    let ClientMessage::Subscribe(op) =
        ClientMessage::decode_with_options(message, options).unwrap()
    else {
        panic!()
    };
    assert_eq!(op.request().document_id.as_deref(), Some("x-app:1"));
    let text = r#"{"type":"subscribe","id":"1","payload":{"query":"{x}"}}"#;
    assert!(ClientMessage::decode_with_options(text, options).is_err());
}
