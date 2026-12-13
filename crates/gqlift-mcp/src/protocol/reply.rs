use std::io::{self, Write};

use gqlift::{
    contract::ExecutionError,
    execution::ExecutionBudget,
    input::parse_json,
    wiring::output::{self, Aborted, Buffer},
};
use serde_json::{Value, json};

use crate::{
    ToolOutput,
    jsonrpc::{INTERNAL_ERROR, JsonRpcOutcome, ok_response, response_error},
};

fn format_tool_success(output: ToolOutput) -> Result<Value, serde_json::Error> {
    let text = String::from_utf8(output.body).map_err(serde::de::Error::custom)?;
    let parsed = parse_json(text.as_bytes())?;
    // Move both large values directly into the response. json! would
    // serialize them again, copying the entire result tree.
    let content = Value::Object(serde_json::Map::from_iter([
        ("type".into(), Value::from("text")),
        ("text".into(), Value::String(text)),
    ]));
    Ok(Value::Object(serde_json::Map::from_iter([
        ("resultType".into(), Value::from("complete")),
        ("content".into(), Value::Array(vec![content])),
        ("structuredContent".into(), parsed),
    ])))
}

// Defer successful tool formatting until the caller chooses a tree or bytes.
// All other replies share the same protocol and error handling.
pub(crate) enum Dispatch {
    Tool { id: Value, output: ToolOutput },
    Ready(JsonRpcOutcome),
}

fn encoding_error(id: &Value) -> JsonRpcOutcome {
    response_error(
        id,
        INTERNAL_ERROR,
        "The tool response could not be encoded.",
    )
}

impl Dispatch {
    pub(crate) fn into_value(self, budget: Option<&ExecutionBudget>) -> JsonRpcOutcome {
        match self {
            Self::Ready(outcome) => outcome,
            Self::Tool { id, output } => match format_tool_success(output) {
                Ok(result) => tool_value(&id, result, budget),
                Err(_) => encoding_error(&id),
            },
        }
    }

    pub(crate) fn into_bytes(self, budget: Option<&ExecutionBudget>) -> JsonRpcOutcome<Vec<u8>> {
        let outcome = match self {
            Self::Ready(outcome) => outcome,
            Self::Tool { id, output } => {
                let limit = budget.map_or(usize::MAX, ExecutionBudget::max_response_bytes);
                match encode_tool_success(&id, output.body, limit) {
                    Ok(bytes) => {
                        if let Some(budget) = budget {
                            budget.record_response_bytes(bytes.len());
                        }
                        return JsonRpcOutcome::Response(bytes);
                    }
                    Err(error) => match (budget, error.io_error_kind()) {
                        (Some(budget), Some(io::ErrorKind::FileTooLarge)) => {
                            limit_error(&id, budget)
                        }
                        _ => encoding_error(&id),
                    },
                }
            }
        };
        match outcome {
            JsonRpcOutcome::Accepted => JsonRpcOutcome::Accepted,
            JsonRpcOutcome::ProtocolError(error) => JsonRpcOutcome::ProtocolError(error),
            JsonRpcOutcome::Response(value) => {
                JsonRpcOutcome::Response(value.to_string().into_bytes())
            }
        }
    }
}

// Apply the same cap when writing raw JSON to HTTP or counting the compact
// serialization of a normalized Value. Escaped text and IDs count in full.
struct Capped<W> {
    inner: W,
    remaining: usize,
}

impl<W: Write> Write for Capped<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let written = self.inner.write(bytes)?;
        self.remaining -= written;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn limit_error(id: &Value, budget: &ExecutionBudget) -> JsonRpcOutcome {
    let source = ExecutionError::Fields {
        errors: vec![gqlift::FieldError {
            error: budget.response_limit_exceeded(),
            path: Vec::new(),
            locations: Vec::new(),
        }],
    };
    // A correlated limit diagnostic must still be deliverable at a zero cap.
    tool_error(id, None, |out| {
        write_execution_error(out, &source, (&[], None))
    })
}

fn tool_value(id: &Value, result: Value, budget: Option<&ExecutionBudget>) -> JsonRpcOutcome {
    let outcome = ok_response(id, result);
    if let (Some(budget), JsonRpcOutcome::Response(value)) = (budget, &outcome) {
        let limit = budget.max_response_bytes();
        let mut writer = Capped {
            inner: io::sink(),
            remaining: limit,
        };
        if let Err(error) = serde_json::to_writer(&mut writer, value) {
            return match error.io_error_kind() {
                Some(io::ErrorKind::FileTooLarge) => limit_error(id, budget),
                _ => encoding_error(id),
            };
        }
        budget.record_response_bytes(limit - writer.remaining);
    }
    outcome
}

fn encode_tool_success(id: &Value, body: Vec<u8>, limit: usize) -> serde_json::Result<Vec<u8>> {
    let text = String::from_utf8(body).map_err(serde::de::Error::custom)?;
    // Custom executors can return arbitrary bytes. Require exactly one valid
    // JSON value before splicing it into the envelope.
    gqlift_server::validate_json(text.as_bytes())?;
    // Reserve the raw value and closing braces up front so escaping cannot
    // consume their budget. Reject early if the two copies alone exceed it.
    let tail = text.len() + 2;
    let remaining = limit
        .checked_sub(tail)
        .filter(|&n| n >= text.len())
        .ok_or_else(|| serde_json::Error::io(io::ErrorKind::FileTooLarge.into()))?;
    let mut bytes = Capped {
        inner: Vec::with_capacity(limit.min(160usize.saturating_add(text.len().saturating_mul(2)))),
        remaining,
    };
    bytes
        .write_all(br#"{"jsonrpc":"2.0","id":"#)
        .map_err(serde_json::Error::io)?;
    serde_json::to_writer(&mut bytes, id)?;
    bytes
        .write_all(br#","result":{"resultType":"complete","content":[{"type":"text","text":"#)
        .map_err(serde_json::Error::io)?;
    serde_json::to_writer(&mut bytes, &text)?;
    bytes
        .write_all(br#"}],"structuredContent":"#)
        .map_err(serde_json::Error::io)?;
    let mut bytes = bytes.inner;
    bytes.reserve_exact(tail);
    bytes.extend_from_slice(text.as_bytes());
    bytes.extend_from_slice(b"}}");
    Ok(bytes)
}

// The inner JSON is embedded verbatim as text before JSON-RPC escaping.
// Its size is a lower bound on the final reply. Stop building it at the
// cap, then let tool_value count the exact escaped envelope including ID.
pub(super) fn tool_error(
    id: &Value,
    budget: Option<&ExecutionBudget>,
    encode: impl FnOnce(&mut Buffer<'_>) -> Result<(), Aborted>,
) -> JsonRpcOutcome {
    let mut payload = Vec::new();
    let mut out = match budget {
        Some(budget) => Buffer::bounded(&mut payload, budget.max_response_bytes()),
        None => Buffer::unbounded(&mut payload),
    };
    if encode(&mut out).is_err() {
        return limit_error(
            id,
            budget.expect("only bounded diagnostic writes can abort"),
        );
    }
    let text = String::from_utf8(payload).expect("public error JSON is UTF-8");
    let mut result = json!({
        "resultType": "complete",
        "content": [{"type": "text"}],
        "isError": true,
    });
    result["content"][0]["text"] = Value::String(text);
    tool_value(id, result, budget)
}

pub(super) fn write_not_found(out: &mut Buffer<'_>, message: &str) -> Result<(), Aborted> {
    out.extend_from_slice(
        br#"{"error":"not_found","errors":[{"extensions":{"code":"not_found"},"message":"#,
    )?;
    out.write_str(message)?;
    out.extend_from_slice(b"}]}")
}

pub(super) fn write_execution_error(
    out: &mut Buffer<'_>,
    error: &ExecutionError,
    (variables, root): (
        &[gqlift::contract::Variable],
        Option<gqlift_openapi::ObjectInput>,
    ),
) -> Result<(), Aborted> {
    match error {
        ExecutionError::Input { source } => {
            out.extend_from_slice(br#"{"error":"invalid_input","errors":[{"extensions":{"code":"#)?;
            out.write_str(source.code())?;
            // Write the path before formatting a message that may repeat a
            // large, client-supplied argument name.
            let path = root.and_then(|root| root.argument_tail(source)).unwrap_or_else(|| source.path());
            if !path.is_empty() {
                out.extend_from_slice(br#","inputPath":"#)?;
                output::path_into(out, path)?;
            }
            out.extend_from_slice(br#"},"message":"#)?;
            let message = match root {
                Some(root) => root.argument_diagnostic(source).0,
                None => gqlift_openapi::argument_message(source, variables),
            };
            out.write_str(&message)?;
            out.extend_from_slice(b"}]}")
        }
        ExecutionError::Request { source } => {
            out.extend_from_slice(br#"{"error":"request_rejected","errors":["#)?;
            output::request_error_into(out, source)?;
            out.extend_from_slice(b"]}")
        }
        ExecutionError::Fields { errors } => {
            out.extend_from_slice(br#"{"error":"execution_failed","errors":"#)?;
            output::errors_into(out, errors)?;
            out.push(b'}')
        }
        _ => out.extend_from_slice(br#"{"error":"internal_error","errors":[{"message":"Tool execution failed.","extensions":{"code":"internal_error"}}]}"#),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool_reply(body: &[u8]) -> Dispatch {
        Dispatch::Tool {
            id: json!("key\"\n\\🌱"),
            output: ToolOutput {
                body: body.to_vec(),
                cache_policy: gqlift::CachePolicy::Unspecified,
                typename: None,
                is_null: false,
            },
        }
    }

    #[test]
    fn encoded_success_matches_value_and_preserves_original_text() {
        for text in [
            "null",
            "true",
            "1.25e+123",
            "18446744073709551616",
            r#""a\"b\\c\n\u0000🌱""#,
            r#" [ {"$serde_json::private::Number":"42"},{"$serde_json::private::RawValue":"false"} ] "#,
            r#"{"x":0,"\u0078":1}"#,
        ] {
            let JsonRpcOutcome::Response(bytes) = tool_reply(text.as_bytes()).into_bytes(None)
            else {
                panic!()
            };
            let JsonRpcOutcome::Response(expected) = tool_reply(text.as_bytes()).into_value(None)
            else {
                panic!()
            };
            let actual = parse_json(&bytes).unwrap();
            assert_eq!(actual["result"]["content"][0]["text"], text);
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn budgets_count_final_tool_replies_including_escaped_ids_and_text() {
        use gqlift::execution::ExecutionLimits;
        let raw = br#" { "x":"\n\u0000\\\"", "x":1 } "#;
        for direct in [true, false] {
            let encode = |budget| {
                let reply = tool_reply(raw);
                if direct {
                    let JsonRpcOutcome::Response(bytes) = reply.into_bytes(budget) else {
                        panic!()
                    };
                    bytes
                } else {
                    let JsonRpcOutcome::Response(value) = reply.into_value(budget) else {
                        panic!()
                    };
                    serde_json::to_vec(&value).unwrap()
                }
            };
            let baseline = encode(None);
            assert!(parse_json(&baseline).unwrap()["result"]["structuredContent"].is_object());
            let exact = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_response_bytes(baseline.len())
                    .build(),
            );
            let tight = ExecutionBudget::new(
                ExecutionLimits::builder()
                    .max_response_bytes(baseline.len() - 1)
                    .build(),
            );
            assert_eq!(encode(Some(&exact)), baseline);
            assert_eq!(exact.stats().response_bytes, baseline.len());
            assert!(!exact.stats().stopped);
            let error = parse_json(&encode(Some(&tight))).unwrap();
            assert!(tight.stats().stopped);
            assert_eq!(tight.stats().response_bytes, 0);
            assert_eq!(error["id"], "key\"\n\\🌱");
            assert_eq!(error["result"]["isError"], true);
            assert!(error["result"].get("structuredContent").is_none());
        }
    }

    #[test]
    fn tool_field_errors_keep_locations_paths_and_public_extensions() {
        let field = gqlift::FieldError {
            error: gqlift::ResolverError::builder()
                .message("Unavailable")
                .code("offline")
                .extension("retry", true)
                .source(std::io::Error::other("private host"))
                .build(),
            locations: vec![gqlift::Location { line: 2, column: 7 }],
            path: vec![
                gqlift::PathSegment::Field("items"),
                gqlift::PathSegment::Index(1),
            ],
        };
        let JsonRpcOutcome::Response(reply) = tool_error(&Value::Null, None, |out| {
            write_execution_error(
                out,
                &ExecutionError::Fields {
                    errors: vec![field.clone(), field],
                },
                (&[], None),
            )
        }) else {
            panic!()
        };
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let entry = json!({"message":"Unavailable","extensions":{"code":"offline","retry":true},
            "locations":[{"line":2,"column":7}],"path":["items",1]});
        assert_eq!(
            parse_json(text.as_bytes()).unwrap(),
            json!({"error":"execution_failed","errors":[entry,entry]})
        );
    }

    #[test]
    fn invalid_output_returns_correlated_internal_error() {
        let deep = format!("{}0{}", "[".repeat(128), "]".repeat(128));
        for body in [
            b"".as_slice(),
            b"\xff",
            br#""\ud800""#,
            br#"null,"extra":true"#,
            deep.as_bytes(),
        ] {
            let JsonRpcOutcome::Response(bytes) = tool_reply(body).into_bytes(None) else {
                panic!()
            };
            let response = parse_json(&bytes).unwrap();
            assert_eq!(response["error"]["code"], INTERNAL_ERROR);
            assert_eq!(
                response["error"]["message"],
                "The tool response could not be encoded."
            );
            let JsonRpcOutcome::Response(value) = tool_reply(body).into_value(None) else {
                panic!()
            };
            assert_eq!(value, response);
            assert_eq!(response["id"], "key\"\n\\🌱");
            assert!(response.get("result").is_none());
        }
    }

    #[test]
    fn structured_tool_results_preserve_marker_objects() {
        let text =
            r#"[{"$serde_json::private::Number":"42"},{"$serde_json::private::RawValue":"false"}]"#;
        let output = ToolOutput {
            body: text.as_bytes().to_vec(),
            cache_policy: gqlift::CachePolicy::Unspecified,
            typename: None,
            is_null: false,
        };
        let result = format_tool_success(output).unwrap();
        let response = ok_response(&json!(1), result);
        let JsonRpcOutcome::Response(body) = response else {
            panic!("expected response")
        };
        assert_eq!(body["result"]["content"][0]["text"], text);
        assert_eq!(body["result"]["structuredContent"].to_string(), text);
    }
}
