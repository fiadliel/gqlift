//! Compare indexed REST input with full validation followed by raw field capture.
use axum::body::Bytes;
use gqlift::input::VariableValues;
use gqlift_server::{IndexedJson, JsonVariables, validate_json};
use proptest::{prelude::*, test_runner::FileFailurePersistence};

fn names(vars: &dyn VariableValues) -> Vec<String> {
    let mut keys = Vec::new();
    vars.visit_names(&mut |key| {
        keys.push(key.to_owned());
        Ok(())
    })
    .unwrap();
    keys.sort();
    keys
}

fn compare(bytes: &[u8]) {
    let indexed = IndexedJson::parse(Bytes::copy_from_slice(bytes));
    if let Err(expected) = validate_json(bytes) {
        let actual = indexed.unwrap_err();
        assert_eq!(actual.to_string(), expected.to_string());
        assert_eq!(actual.classify(), expected.classify());
        return;
    }
    let indexed = indexed.unwrap();
    assert_eq!(indexed.as_bytes(), bytes);
    let Ok(reference) = JsonVariables::parse(std::str::from_utf8(bytes).unwrap()) else {
        assert!(indexed.validate().is_err());
        return;
    };
    indexed.validate().unwrap();
    let mut keys = names(&reference);
    assert_eq!(names(&indexed), keys);
    keys.push("missing".into());
    for name in keys {
        // Debug preserves number spelling, object ordering and null vs missing.
        let expected = reference.get(&name).unwrap();
        let actual = indexed.get(&name).unwrap();
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"), "{name:?}");
    }
}

#[test]
fn depth_budget_includes_the_root_and_overwritten_values() {
    for depth in [125, 126, 127, 128] {
        for (open, leaf, close) in [
            ("[", "0", "]"),
            (r#"{"v":"#, "true", "}"),
            ("[", "18446744073709551616", "]"),
        ] {
            let nested = format!("{}{leaf}{}", open.repeat(depth), close.repeat(depth));
            for suffix in ["", r#","x":false"#] {
                let input = format!(r#"{{"x":{nested}{suffix}}}"#);
                compare(input.as_bytes());
                assert_eq!(IndexedJson::parse(Bytes::from(input)).is_ok(), depth <= 126);
            }
        }
    }
}

const SEEDS: &[&str] = &[
    r#"{"ids":["a","🦀"],"number":-1,"weight":1.2e+3}"#,
    r#"{"data":{"x":[false,null,true,{}]},"d\u0061ta":"\ud800\udc00"}"#,
    r#"{"$serde_json::private::RawValue":"12","data":{"$serde_json::private::Number":"42"}}"#,
    " \n{ \"\" : 1, \"foo\" : [ 0 ] }\t",
    "{}",
    "[]",
    "false",
];

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource("proptest-regressions"))),
        ..ProptestConfig::default()
    })]
    #[test]
    fn mutated_documents(seed in prop::sample::select(SEEDS),
        edits in prop::collection::vec((any::<usize>(), 0..4u8,
            prop_oneof![any::<u8>(), prop::sample::select(b"{}[],:\"\\\0\n\t\r\x0b +-.e09".to_vec())]), 1..=4)) {
        let mut bytes = seed.as_bytes().to_vec();
        for (index, op, byte) in edits {
            let i = index % (bytes.len() + 1);
            match op {
                0 => bytes.truncate(i),
                1 if i < bytes.len() => {bytes.remove(i);}
                2 if i < bytes.len() => bytes[i] = byte,
                _ => bytes.insert(i, byte),
            }
        }
        compare(&bytes);
    }

    #[test]
    fn fields(entries in prop::collection::vec((
        prop::sample::select(vec!["x", r"\u0078", "", r#"\"\\"#, "🦀", "data", "$serde_json::private::Number"]),
        prop_oneof![
            any::<i64>().prop_map(|n| n.to_string()),
            ".{0,24}".prop_map(|s| serde_json::to_string(&s).unwrap()),
            prop::sample::select(vec!["null","true","false","-0","1.20E+03","18446744073709551616",
                r#"[1,{"y":true,"y":false}]"#, r#""\uD800\uDC00""#]).prop_map(str::to_owned),
        ]), 0..12)) {
        let members = entries.iter().map(|(key,value)| format!(r#""{key}" : {value}"#)).collect::<Vec<_>>();
        let body = format!(" \r{{\n{}\t}} ", members.join(" ,\n"));
        compare(body.as_bytes());
    }
}
