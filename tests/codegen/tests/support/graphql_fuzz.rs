//! Exercise the same raw variables and extensions through three public decoders.
use gqlift::input::{VariableValues, parse_json};
use gqlift_server::{
    http::{MediaType, Request, get_envelope},
    ws::{ClientMessage, Close},
};
use proptest::{prelude::*, test_runner::FileFailurePersistence};
use serde_json::Value;

#[path = "raw_fields.rs"]
mod raw_fields;

const MEDIA: MediaType = MediaType::Graphql;

// Do not normalize the values through a JSON tree on the way to GET.
fn parameter(text: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::new();
    for byte in text.bytes() {
        write!(encoded, "%{byte:02X}").unwrap();
    }
    encoded
}

fn observe(request: &Request<'_>) -> Vec<(String, String)> {
    assert_eq!(request.query.as_deref(), Some("{x}"));
    let mut fields = Vec::new();
    request
        .variables
        .visit_names(&mut |name| {
            fields.push((
                name.to_owned(),
                request.variables.raw(name).unwrap().to_owned(),
            ));
            Ok(())
        })
        .unwrap();
    fields.sort();
    fields
}

fn compare(variables: &str, extensions: &str) {
    let body = format!(r#"{{"query":"{{x}}","variables":{variables},"extensions":{extensions}}}"#);
    let params = format!(
        "query=%7Bx%7D&variables={}&extensions={}",
        parameter(variables),
        parameter(extensions)
    );
    let frame = format!(r#"{{"type":"subscribe","id":"1","payload":{body}}}"#);
    let post = Request::decode(body.as_bytes(), MEDIA);
    let get = get_envelope(&params, MEDIA)
        .and_then(|bytes| Request::decode(&bytes, MEDIA).map(|r| observe(&r)));
    let ws = ClientMessage::decode(&frame);

    // Independent owned parser checks every occurrence, even keys which lose
    // to later values. GET syntax errors belong to the URL parameter (422).
    let parsed = parse_json(body.as_bytes());
    let valid_shape = parsed.as_ref().is_ok_and(|doc| {
        ["variables", "extensions"]
            .iter()
            .all(|key| doc[key].is_null() || doc[key].is_object())
    });
    if valid_shape {
        let fields = observe(&post.unwrap());
        assert_eq!(get.unwrap(), fields);
        let expected = if variables.trim() == "null" {
            Vec::new()
        } else {
            raw_fields::fields(variables)
                .unwrap()
                .into_iter()
                .map(|(key, value)| (key, value.to_owned()))
                .collect()
        };
        assert_eq!(fields, expected);
        if parse_json(frame.as_bytes()).is_ok() {
            let ClientMessage::Subscribe(op) = ws.unwrap() else {
                panic!("expected subscribe")
            };
            assert_eq!(observe(op.request()), fields);
            return;
        }
    } else {
        assert_eq!(
            post.unwrap_err().status.as_u16(),
            if parsed.is_err() { 400 } else { 422 }
        );
        let invalid_parameter = [variables, extensions]
            .iter()
            .any(|v| parse_json(v.as_bytes()).is_err());
        assert_eq!(
            get.unwrap_err().status.as_u16(),
            if parsed.is_err() && !invalid_parameter {
                400
            } else {
                422
            }
        );
    }
    assert_eq!(ws.unwrap_err(), Close::INVALID);
}

#[test]
fn marker_keys_keep_original_spelling_in_variables_and_extensions() {
    let json =
        r#"{"x":0,"\u0078": { "\u0024serde_json::private::RawValue": "false", "n": 1.2300e+4 }}"#;
    compare(json, json);
    compare(r#"{"x":[{"$serde_json::private::RawValue":null}]}"#, "null");
}

#[test]
fn envelope_depth_counts_every_container() {
    for depth in 123..=128 {
        let object = format!(
            r#"{{"x":{}0{},"x":false}}"#,
            "[".repeat(depth),
            "]".repeat(depth)
        );
        compare(&object, "null");
        compare("null", &object);
    }
}

#[test]
fn quoted_delimiters_and_escapes_do_not_change_depth() {
    let quoted = serde_json::to_string(&r#"[[{\"]}\\\uD800"#.repeat(150)).unwrap();
    let flat = r#"{"x":[]}"#.to_owned();
    let rows = vec![flat; 150].join(",");
    compare(&format!(r#"{{"x":{quoted},"rows":[{rows}]}}"#), "null");
    for depth in [124, 125, 126] {
        let quoted = serde_json::to_string(&r#"[[{\"]}\\"#.repeat(150)).unwrap();
        let value = format!(
            r#"{{"quoted":{quoted},"a":{}0{}}}"#,
            "[".repeat(depth),
            "]".repeat(depth)
        );
        compare(&value, "null");
    }
}

fn token() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i128>().prop_map(|n| n.to_string()),
        ".{0,16}".prop_map(|s| Value::String(s).to_string()),
        prop::sample::select(vec![
            "null",
            "true",
            "1.00000000000000000001",
            "1e999",
            "-0",
            "1e-",
            "01",
            r#""\ud800""#,
            r#""\udc00""#,
            r#""\uDFFF""#,
            r#""\\ud800""#,
            r#""\ud800\udc00""#,
            r#""\q""#,
            r#"{"$serde_json::private::Number":"42"}"#,
            r#"{"$serde_json::private::RawValue":"false"}"#,
            r#"{"ignored":["\ud800"]}"#,
            "[1,]",
            "[]",
        ])
        .prop_map(str::to_owned),
    ]
}

fn field() -> impl Strategy<Value = String> {
    prop_oneof![
        1 => token(),
        1 => Just("null".to_owned()),
        5 => (token(), token(), any::<bool>()).prop_map(|(first, last, duplicate)| {
            let key = if duplicate { r"\u0078" } else { "y" };
            format!(r#"{{"x":{first},"{key}":{last}}}"#)
        }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn graphql_envelopes(variables in field(), extensions in field()) {
        compare(&variables, &extensions);
    }
}
