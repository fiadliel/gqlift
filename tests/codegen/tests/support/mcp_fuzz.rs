//! Compare ordinary MCP requests with equivalent last-key-wins requests.
use gqlift::ResolverContext;
use gqlift_mcp::{JsonRpcOutcome, McpServer, RequestMetadata};
use proptest::{prelude::*, test_runner::FileFailurePersistence};
use serde_json::Value;

use super::transport::{Api, mcp_server};

const META: &str = r#"{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}"#;

fn arguments() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i32>().prop_map(|n| format!(r#"{{"number":false,"nu\u006dber":{n}}}"#)),
        prop::collection::vec(".{0,12}", 0..5)
            .prop_map(|ids| serde_json::json!({"ids":ids}).to_string()),
        prop::sample::select(vec![
            "",
            "null",
            "{}",
            "[]",
            "false",
            r#"{"ids":[42]}"#,
            r#"{"weight":1e999}"#,
            r#"{"data":{"$serde_json::private::Number":"42"}}"#,
            r#"{"data":["\ud800\udc00",{"$serde_json::private::RawValue":"null"}]}"#,
            r#"{"data":"\ud800","data":0}"#,
            r#"{"number":1e-}"#,
        ])
        .prop_map(str::to_owned),
    ]
}

// Keep raw tokens so spelling, escapes and duplicates survive generation.
// An empty token omits the field, distinct from an explicit null.
fn object(fields: &[(&str, &str)], order: &[usize]) -> String {
    let members = order
        .iter()
        .map(|&i| fields[i])
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| format!(r#""{key}":{value}"#))
        .collect::<Vec<_>>();
    format!("{{{}}}", members.join(","))
}

fn requests() -> impl Strategy<Value = (String, String)> {
    let ids = prop::sample::select(vec![
        "1",
        "-0",
        "18446744073709551615",
        r#""a\u0062""#,
        "null",
        "",
        "1.5",
        r#"{"$serde_json::private::Number":"42"}"#,
    ]);
    let methods = prop::sample::select(vec![
        r#""tools\/call""#,
        r#""ping""#,
        r#""initialize""#,
        r#""server/discover""#,
        r#""tools/list""#,
        r#""unknown""#,
        "false",
        "",
    ]);
    let names = prop::sample::select(vec![
        r#""Insp\u0065ct""#,
        r#""missing""#,
        "null",
        "",
        "42",
        "[]",
    ]);
    let meta = prop::sample::select(vec![
        "",
        "[]",
        "{}",
        "null",
        r#"{"io.modelcontextprotocol/protocolVersion":"old","io.modelcontextprotocol/clientCapabilities":{}}"#,
    ]);
    // Favor valid tool calls so most cases get past envelope validation.
    (
        prop_oneof![4 => Just("7"), 1 => ids],
        prop_oneof![4 => Just(r#""tools/call""#), 1 => methods],
        prop_oneof![3 => Just(r#""Inspect""#), 1 => names],
        prop_oneof![5 => Just(META), 1 => meta],
        arguments(),
        prop_oneof![9 => Just(None), 1 => prop::sample::select(vec![Some(""), Some("[]"), Some("null"), Some("false")])],
        prop::sample::select(vec!["", "", "null"]),
        Just([0, 1, 2, 3]).prop_shuffle(),
        Just([0, 1, 2, 3, 4]).prop_shuffle(),
        prop::sample::select(vec![
            "jsonrpc",
            "id",
            "method",
            "params",
            "name",
            "_meta",
            "arguments",
            "protocolVersion",
        ]),
        prop::sample::select(vec![
            "false",
            "null",
            "[]",
            r#""other""#,
            r#"{"ignored":"\udc00"}"#,
        ]),
    )
        .prop_map(
            |(id, method, name, meta, args, malformed, result, inner, outer, key, shadow)| {
                let mut params = object(&[
                    ("name", name), ("_meta", meta), (r"argumen\u0074s", &args),
                    ("protocolVersion", r#""2025-11-25""#),
                ], &inner);
                // Only shadow a present field. A duplicate known field forces
                // the map parser even when both occurrences are well typed.
                let present = match key {
                    "id" => !id.is_empty(),
                    "method" => !method.is_empty(),
                    "params" => malformed != Some(""),
                    "name" => malformed.is_none() && !name.is_empty(),
                    "_meta" => malformed.is_none() && !meta.is_empty(),
                    "arguments" => malformed.is_none() && !args.is_empty(),
                    "protocolVersion" => malformed.is_none(),
                    _ => true,
                };
                let key = if present { key } else { "jsonrpc" };
                let nested = matches!(key, "name" | "_meta" | "arguments" | "protocolVersion");
                // Replace a same-length unknown key so even parse-error
                // locations stay identical for malformed JSON.
                let placeholder = "x".repeat(key.len());
                let prefix = format!(r#""{placeholder}":{shadow},"#);
                if nested { params.insert_str(1, &prefix); }
                let mut body = object(&[
                    ("jsonrpc", r#""2.0""#), (r"i\u0064", id), ("method", method),
                    ("params", malformed.unwrap_or(&params)), ("result", result),
                ], &outer);
                if !nested { body.insert_str(1, &prefix); }
                let duplicate = body.replacen(&format!(r#""{placeholder}":"#), &format!(r#""{key}":"#), 1);
                (body, duplicate)
            },
        )
}

#[derive(Debug, PartialEq)]
enum Reply {
    Accepted,
    ProtocolError(Value),
    Response(Value),
}

async fn observe(
    server: &McpServer<Api, (), ()>,
    body: &str,
    headers: &RequestMetadata<'_>,
) -> (Reply, Vec<String>) {
    let api = Api::default();
    let context = ResolverContext::new((), ());
    let reply = match server
        .handle_jsonrpc_with_metadata(body.as_bytes(), headers, &api, &context, None)
        .await
    {
        JsonRpcOutcome::Accepted => Reply::Accepted,
        JsonRpcOutcome::ProtocolError(value) => Reply::ProtocolError(value),
        JsonRpcOutcome::Response(value) => Reply::Response(value),
    };
    let encoded_api = Api::default();
    let encoded = match server
        .encode_jsonrpc_with_metadata(body.as_bytes(), headers, &encoded_api, &context, None)
        .await
    {
        JsonRpcOutcome::Accepted => Reply::Accepted,
        JsonRpcOutcome::ProtocolError(value) => Reply::ProtocolError(value),
        JsonRpcOutcome::Response(bytes) => {
            Reply::Response(gqlift::input::parse_json(&bytes).unwrap())
        }
    };
    assert_eq!(encoded, reply);
    let observed = api.0.into_inner().unwrap();
    assert_eq!(encoded_api.0.into_inner().unwrap(), observed);
    (reply, observed)
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn combined_matches_last_key_wins((ordinary, duplicate) in requests()) {
        let server = mcp_server();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        for headers in [RequestMetadata::default(), RequestMetadata {
            require_routing_headers: true,
            protocol_version: Some("2026-07-28"),
            method: Some("tools/call"),
            name: Some("Inspect"),
        }] {
            let actual = runtime.block_on(observe(&server, &ordinary, &headers));
            let expected = runtime.block_on(observe(&server, &duplicate, &headers));
            prop_assert_eq!(actual, expected, "headers: {:?}", headers);
        }
    }
}
