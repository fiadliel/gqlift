//! Compare the two lazy decoders at both observable failure boundaries.
use gqlift::input::{Input, Value, VariableValues};
use proptest::prelude::*;

use super::providers;

#[path = "raw_fields.rs"]
mod raw_fields;

fn names(vars: &dyn VariableValues) -> Vec<String> {
    let mut names = Vec::new();
    vars.visit_names(&mut |name| {
        names.push(name.to_owned());
        Ok(())
    })
    .unwrap();
    names.sort();
    names
}

// The old decoder parses small integers eagerly and normalizes exponent spelling.
// Reparse only the number spans, leaving keys, order and strings untouched.
fn normalize(value: &mut Value<'_>) {
    match value {
        Value::JsonNumber(raw) => {
            *value = serde_json::from_str::<Value>(raw).unwrap().into_owned();
        }
        Value::List(items) => items.iter_mut().for_each(normalize),
        Value::Object(fields) => {
            for (_, field) in fields {
                if let Input::Value(child) = field {
                    normalize(child);
                }
            }
        }
        _ => {}
    }
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Rejected,
    InvalidVariables(Vec<String>),
    Accepted,
}

fn compare(text: &str) -> Outcome {
    let (raw, hybrid) = match (
        raw_fields::fields(text),
        gqlift_server::JsonVariables::parse(text),
    ) {
        (Err(()), Err(_)) => return Outcome::Rejected,
        (Ok(raw), Ok(hybrid)) => (raw, hybrid),
        _ => panic!("parse disagreement on {text:?}"),
    };
    let mut keys = raw.keys().cloned().collect::<Vec<_>>();
    assert_eq!(keys, names(&hybrid), "{text:?}");
    keys.push("missing".into());
    let mut invalid = Vec::new();
    for key in keys {
        let field = raw.get(&key).copied();
        assert_eq!(field, hybrid.raw(&key), "{text:?}");
        let expected = match field {
            None => Ok(Input::Missing),
            Some("null") => Ok(Input::Null),
            Some(token) => serde_json::from_str::<Value>(token).map(Input::Value),
        };
        match (expected, hybrid.get(&key)) {
            (Ok(expected), Ok(mut actual)) => {
                if let Input::Value(value) = &mut actual {
                    normalize(value);
                }
                assert_eq!(
                    format!("{expected:?}"),
                    format!("{actual:?}"),
                    "{key:?} in {text:?}"
                );
            }
            (Err(_), Err(error)) => {
                assert_eq!(error.code(), "invalid_json");
                assert_eq!(
                    serde_json::to_value(error.path()).unwrap(),
                    serde_json::json!([key])
                );
                invalid.push(key);
            }
            _ => panic!("lookup disagreement for {key:?} in {text:?}"),
        }
    }
    if invalid.is_empty() {
        Outcome::Accepted
    } else {
        Outcome::InvalidVariables(invalid)
    }
}

#[test]
fn malformed_and_lazy_values() {
    for text in [
        "",
        "null",
        "[]",
        "{\"x\":\"\0\"}",
        r#"{"x":"\u+123"}"#,
        r#"{"x":"\q"}"#,
        r#"{"x":[1,,2]}"#,
        r#"{"x":true}{}"#,
        r#"{"x":01}"#,
        r#"{"x":1e-}"#,
        r#"{"x":NaN}"#,
        r#"{"\ud800":1}"#,
    ] {
        assert_eq!(compare(text), Outcome::Rejected, "{text:?}");
    }
    for text in [
        r#"{"ok":1,"x":"\ud800"}"#,
        r#"{"x":{"a":"\udc00","a":1},"ok":null}"#,
        r#"{"x":[{"\ud800":true}]}"#,
    ] {
        assert_eq!(compare(text), Outcome::InvalidVariables(vec!["x".into()]));
    }
    assert_eq!(compare(r#"{"x":"\ud800","\u0078":42}"#), Outcome::Accepted);
}

#[test]
fn mixed_nesting_limit() {
    for depth in 126..=129 {
        let mut value = "null".to_owned();
        for i in 0..depth {
            value = if i % 2 == 0 {
                format!("[{value}]")
            } else {
                format!(r#"{{"a":{value}}}"#)
            };
        }
        let expected = if depth < 128 {
            Outcome::Accepted
        } else {
            Outcome::InvalidVariables(vec!["x".into()])
        };
        assert_eq!(compare(&format!(r#"{{"x":{value},"ok":true}}"#)), expected);
    }
}

const SEEDS: &[&str] = &[
    r#"{"x":[null,true,false,{},[]],"y":"🦀"}"#,
    r#"{"x":{"a":1,"\u0061":2,"q":"\\\"\n\uD800\uDC00"}}"#,
    r#"{"x":[-0,1.20E+03,-2e-20,18446744073709551616]}"#,
    r#"{"x":{"$serde_json::private::Number":"42"}}"#,
    r#"{"x":{"$serde_json::private::RawValue":"false"}}"#,
];

proptest! {
    #![proptest_config(providers::property_config())]

    #[test]
    fn mutated_documents(seed in prop::sample::select(SEEDS),
        edits in prop::collection::vec((any::<usize>(), 0..5u8,
            prop_oneof![any::<char>(), prop::sample::select("{}[],:\"\\\0\n\t +-.e09".chars().collect::<Vec<_>>())]), 1..=4)) {
        let mut chars: Vec<_> = seed.chars().collect();
        for (index, op, ch) in edits {
            let i = index % (chars.len() + 1);
            match op {
                0 => chars.truncate(i),
                1 if i < chars.len() => { chars.remove(i); }
                2 if i < chars.len() => chars[i] = ch,
                3 if i + 1 < chars.len() => chars.swap(i, i + 1),
                _ => chars.insert(i, ch),
            }
        }
        compare(&chars.into_iter().collect::<String>());
    }

    #[test]
    fn escaped_units(parts in prop::collection::vec(prop_oneof![
        any::<u16>().prop_map(|u| format!(r"\u{u:04x}")),
        (0xd800u16..=0xdfff).prop_map(|u| format!(r"\u{u:04X}")),
        prop::sample::select(vec!["🦀", r"\n", r"\\", r#"\""#, r"\u00", r"\uZZZZ", r"\b"]).prop_map(str::to_owned),
    ], 1..12)) {
        let token = format!(r#""{}""#, parts.concat());
        let valid = serde_json::from_str::<String>(&token).is_ok();
        for body in [format!(r#"{{"x":{token}}}"#), format!(r#"{{"x":{{{token}:1}}}}"#), format!("{{{token}:null}}")] {
            prop_assert_eq!(compare(&body) == Outcome::Accepted, valid, "{}", body);
        }
    }

    #[test]
    fn numeric_fragments(token in "[0-9eE+.-]{1,32}") {
        let body = format!(r#"{{"x":[{token}]}}"#);
        prop_assert_eq!(compare(&body) == Outcome::Accepted, serde_json::from_str::<serde_json::Number>(&token).is_ok());
    }

    #[test]
    fn escaped_duplicates(width in 1usize..40, positions in prop::collection::vec(0usize..40, 1..12)) {
        let mut fields: Vec<_> = (0..width).map(|i| format!(r#""k{i}":{i}"#)).collect();
        for (i, pos) in positions.into_iter().enumerate() {
            fields.push(format!(r#""\u006b{}":[null,{i}]"#, pos % width));
        }
        let body = format!(r#"{{"x":false,"\u0078":{{{}}}}}"#, fields.join(","));
        prop_assert_eq!(compare(&body), Outcome::Accepted);
    }
}
