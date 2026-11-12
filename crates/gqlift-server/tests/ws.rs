//! Protocol validation and connection lifecycle without a runtime.

use gqlift_server::ws::{ClientMessage, Close, Connection, ServerMessage, errors};
use serde_json::{Value, json};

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
        r#"{"type":"subscribe","id":"1","payload":{"query":"{x}","extensions":false}}"#,
        r#"{"type":"ping","type":"pong"}"#,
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
    assert!(operation.payload.get().contains("\"extensions\""));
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
    let raw = serde_json::from_slice(response).unwrap();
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
