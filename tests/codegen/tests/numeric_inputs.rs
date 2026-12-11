//! Check JSON token coercion against exact integers independently of either provider.

#[path = "support/hybrid_fuzz.rs"]
mod hybrid_fuzz;
#[path = "support/providers.rs"]
mod providers;

use gqlift::{
    input::{Input, Value},
    scalars::{BoundedI64, BoundedU64, serde_json::Json},
    wiring::input::{NoCache, Scalar, Type, coerce_input, parse_custom_cached},
};
use proptest::prelude::*;

type Signed = BoundedI64<{ i64::MIN }, { i64::MAX }>;
type Unsigned = BoundedU64<0, { u64::MAX }>;

fn check_integer(n: i128) {
    // Construct the wire text directly. A JSON builder could lose precision
    // before either decoder gets the input.
    let body = format!(r#"{{"n":{n},"object":{{"items":[{n}]}}}}"#);
    let fits_json = i64::try_from(n).is_ok() || u64::try_from(n).is_ok();
    for provider in providers::Providers::parse(&body).all() {
        let Input::Value(value) = provider.get("n").unwrap() else {
            panic!("{n}")
        };
        let coerce = |scalar| {
            coerce_input(
                "n",
                &Type::Scalar(scalar),
                Input::Value(value.clone()),
                || Input::Missing,
            )
        };
        match i32::try_from(n) {
            Ok(_) => {
                assert!(matches!(coerce(Scalar::Int), Ok(Input::Value(Value::Int(i))) if i == n))
            }
            Err(_) => assert_eq!(coerce(Scalar::Int).unwrap_err().code(), "input_int_range"),
        }
        let expected = n.to_string().parse::<f64>().unwrap();
        assert!(
            matches!(coerce(Scalar::Float), Ok(Input::Value(Value::Float(f))) if f.to_bits() == expected.to_bits())
        );
        if fits_json {
            assert!(
                matches!(coerce(Scalar::Id), Ok(Input::Value(Value::Text(id))) if id == n.to_string())
            );
        } else {
            assert_eq!(coerce(Scalar::Id).unwrap_err().code(), "input_type");
        }
        assert_eq!(
            parse_custom_cached::<Signed>(value.clone(), &NoCache)
                .map(|v| v.get())
                .map_err(|e| e.code()),
            i64::try_from(n).map_err(|_| "scalar_range")
        );
        assert_eq!(
            parse_custom_cached::<Unsigned>(value, &NoCache)
                .map(|v| v.get())
                .map_err(|e| e.code()),
            u64::try_from(n).map_err(|_| "scalar_range")
        );
        let Input::Value(object) = provider.get("object").unwrap() else {
            panic!("{n}")
        };
        let nested = parse_custom_cached::<Json>(object, &NoCache);
        if fits_json {
            assert_eq!(nested.unwrap()["items"][0].to_string(), n.to_string());
        } else {
            let error = nested.unwrap_err();
            assert_eq!(error.code(), "scalar_range");
            assert_eq!(
                serde_json::to_value(error.path()).unwrap(),
                serde_json::json!(["items", 0])
            );
        }
    }
}

fn check_integral_float(n: i128, token: &str) {
    let body = format!(r#"{{"n":{token}}}"#);
    for provider in providers::Providers::parse(&body).all() {
        let input = provider.get("n").unwrap();
        let id = coerce_input("n", &Type::Scalar(Scalar::Id), input.clone(), || {
            Input::Missing
        });
        let Input::Value(value) = input else {
            panic!("{body}")
        };
        let signed = parse_custom_cached::<Signed>(value, &NoCache);
        if n.unsigned_abs() < (1 << 53) {
            assert!(matches!(id, Ok(Input::Value(Value::Text(id))) if id == n.to_string()));
            assert_eq!(i128::from(signed.unwrap().get()), n);
        } else {
            assert_eq!(id.unwrap_err().code(), "input_type");
            assert_eq!(signed.unwrap_err().code(), "scalar_type");
        }
    }
}

const BOUNDARIES: [i128; 5] = [0, 1 << 31, 1 << 53, 1 << 63, 1 << 64];

fn check_fraction(token: &str) {
    let body = format!(r#"{{"n":{token}}}"#);
    for provider in providers::Providers::parse(&body).all() {
        let input = provider.get("n").unwrap();
        let coerce =
            |scalar| coerce_input("n", &Type::Scalar(scalar), input.clone(), || Input::Missing);
        for scalar in [Scalar::Int, Scalar::Id] {
            assert_eq!(coerce(scalar).unwrap_err().code(), "input_type", "{token}");
        }
        let expected = token.parse::<f64>().unwrap();
        assert!(
            matches!(coerce(Scalar::Float), Ok(Input::Value(Value::Float(f))) if f.to_bits() == expected.to_bits())
        );
        let Input::Value(value) = input else {
            panic!("{token}")
        };
        assert_eq!(
            parse_custom_cached::<Signed>(value.clone(), &NoCache)
                .unwrap_err()
                .code(),
            "scalar_type"
        );
        assert_eq!(
            parse_custom_cached::<Unsigned>(value.clone(), &NoCache)
                .unwrap_err()
                .code(),
            "scalar_type"
        );
        let json = parse_custom_cached::<Json>(value, &NoCache).unwrap();
        assert_eq!(json.as_f64().unwrap().to_bits(), expected.to_bits());
    }
}

#[test]
fn fractional_tokens_that_round_to_integers() {
    for token in [
        "2147483647.00000001",
        "-2147483648.00000001",
        "9007199254740990.9",
        "0.99999999999999999",
        "100000000000000001e-17",
        "1.00000000000000001e+2",
        "1e-400",
    ] {
        check_fraction(token);
    }
}

#[test]
fn numeric_boundary_neighbors() {
    for (n, token) in [
        (0, "-0.0e-400"),
        (1, "10.00e-1"),
        (-12, "-1.20e+1"),
        (5, "0.00500e3"),
    ] {
        check_integral_float(n, token);
    }
    for boundary in BOUNDARIES {
        for offset in -1..=1 {
            for n in [boundary + offset, -boundary + offset] {
                check_integer(n);
                check_integral_float(n, &format!("{n}.0"));
                check_integral_float(n, &format!("{n}e0"));
            }
        }
    }
}

fn json_tree() -> impl Strategy<Value = Json> {
    let leaf = prop_oneof![
        Just(Json::Null),
        any::<bool>().prop_map(Json::from),
        any::<i64>().prop_map(Json::from),
        Just(serde_json::from_str("1.234567890123456789e-5").unwrap()),
        ".{0,10}".prop_map(Json::String),
    ];
    leaf.prop_recursive(4, 48, 5, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Json::Array),
            prop::collection::btree_map(".{0,8}", inner, 0..5)
                .prop_map(|m| Json::Object(m.into_iter().collect())),
        ]
    })
}

proptest! {
    #![proptest_config(providers::property_config())]

    #[test]
    fn fractional_boundary_neighbors(
        boundary in prop::sample::select(BOUNDARIES.to_vec()),
        offset in -4_i128..=4,
        negative in any::<bool>(),
        zeros in 0_usize..=24,
        digit in 1_u8..=9,
    ) {
        let whole = (boundary + offset).abs();
        let sign = if negative { "-" } else { "" };
        let fraction = format!("{}{digit}", "0".repeat(zeros));
        check_fraction(&format!("{sign}{whole}.{fraction}"));
        let digits = format!("{whole}{fraction}");
        check_fraction(&format!("{sign}{}e-{}", digits.trim_start_matches('0'), zeros + 1));
    }

    #[test]
    fn numeric_integer_tokens(n in prop_oneof![
        any::<i128>(),
        (prop::sample::select(BOUNDARIES.to_vec()), -2048_i128..=2048, any::<bool>())
            .prop_map(|(boundary, offset, negative)| if negative { -boundary + offset } else { boundary + offset }),
    ]) {
        check_integer(n);
        check_integral_float(n, &format!("{n}.0"));
        check_integral_float(n, &format!("{n}e0"));
    }

    #[test]
    fn hybrid_escaped_strings_match_serde(chars in prop::collection::vec(any::<char>(), 0..48)) {
        use gqlift::input::VariableValues;
        use providers::tokens::Hybrid;
        use std::fmt::Write;
        let expected = chars.iter().collect::<String>();
        let mut escaped = String::new();
        for unit in expected.encode_utf16() {
            write!(escaped, "\\u{unit:04x}").unwrap();
        }
        let body = format!(r#"{{"x":{{"{escaped}":"{escaped}"}}}}"#);
        let hybrid = Hybrid::parse(&body).unwrap();
        let Input::Value(Value::Object(fields)) = hybrid.get("x").unwrap() else { panic!("object") };
        prop_assert_eq!(fields[0].0.as_ref(), expected.as_str());
        let Input::Value(Value::Text(s)) = &fields[0].1 else { panic!("text") };
        prop_assert_eq!(s.as_ref(), expected.as_str());
    }

    #[test]
    fn hybrid_nested_tokens_match_raw_values(tree in json_tree(), pretty in any::<bool>()) {
        use gqlift::input::VariableValues;
        use providers::tokens::{Hybrid, Serde, Tokens};
        let object = serde_json::json!({"x": tree});
        let text = if pretty {
            serde_json::to_string_pretty(&object).unwrap()
        } else {
            object.to_string()
        };
        let raw = Tokens::<Serde>::parse(&text).unwrap();
        let hybrid = Hybrid::parse(&text).unwrap();
        prop_assert_eq!(
            format!("{:?}", hybrid.get("x").unwrap()),
            format!("{:?}", raw.get("x").unwrap())
        );
    }
}

#[test]
fn hybrid_unescapes_mixed_strings_and_rejects_unpaired_surrogates() {
    use gqlift::input::VariableValues;
    use providers::tokens::Hybrid;
    for token in [
        r#""a\"b\\c\/d\b\f\n\r\t""#,
        r#""🦀\u0000\u00E6\uD83D\uDe80終""#,
        r#""\uD800\uDC00\uDBFF\uDFFF""#,
        r#""\uD800""#,
        r#""\uDC00""#,
        r#""\uDC00\uD800""#,
        r#""\uD800\uD800""#,
        r#""\uD800\u0041""#,
    ] {
        let body = format!(r#"{{"x":{token}}}"#);
        let actual =
            Hybrid::parse(&body).and_then(|provider| match provider.get("x").map_err(|_| ())? {
                Input::Value(Value::Text(s)) => Ok(s.into_owned()),
                _ => panic!("expected string"),
            });
        assert_eq!(
            actual,
            serde_json::from_str::<String>(token).map_err(|_| ()),
            "{token}"
        );
    }
}

#[test]
fn token_providers_preserve_keys_and_number_spelling() {
    use gqlift::input::VariableValues;
    use providers::tokens::{Hybrid, Serde, Sonic, Tokens};
    let text = r#"{"x":{"$serde_json::private::Number":"42","$serde_json::private::RawValue":"false","n":1,"\u006e":1.2300e+4},"y":null,"z":"borrow"}"#;
    let serde = Tokens::<Serde>::parse(text).unwrap();
    let sonic = Tokens::<Sonic>::parse(text).unwrap();
    let hybrid = Hybrid::parse(text).unwrap();
    for provider in [&serde as &dyn VariableValues, &sonic, &hybrid] {
        let Input::Value(Value::Object(fields)) = provider.get("x").unwrap() else {
            panic!("object")
        };
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].0, "$serde_json::private::Number");
        assert!(matches!(&fields[0].1, Input::Value(Value::Text(s)) if s == "42"));
        assert_eq!(fields[1].0, "$serde_json::private::RawValue");
        assert!(matches!(&fields[1].1, Input::Value(Value::Text(s)) if s == "false"));
        assert_eq!(fields[2].0, "n");
        assert!(matches!(&fields[2].1, Input::Value(Value::JsonNumber(s)) if s == "1.2300e+4"));
        assert!(matches!(provider.get("y").unwrap(), Input::Null));
        assert!(matches!(provider.get("missing").unwrap(), Input::Missing));
        assert!(matches!(
            provider.get("z").unwrap(),
            Input::Value(Value::Text(std::borrow::Cow::Borrowed("borrow")))
        ));
    }
}

#[test]
fn token_providers_reject_malformed_or_too_deep_values() {
    use gqlift::input::VariableValues;
    use providers::tokens::{Hybrid, Serde, Sonic, Tokens};
    let deep = format!(r#"{{"x":{}1{}}}"#, "[".repeat(128), "]".repeat(128));
    for text in [
        "[]",
        r#"{"x":1} false"#,
        r#"{"x":1.}"#,
        r#"{"x":[1,]}"#,
        &deep,
    ] {
        assert!(
            Tokens::<Serde>::parse(text)
                .and_then(|v| v.get("x").map(drop).map_err(|_| ()))
                .is_err(),
            "{text}"
        );
        assert!(
            Tokens::<Sonic>::parse(text)
                .and_then(|v| v.get("x").map(drop).map_err(|_| ()))
                .is_err(),
            "{text}"
        );
        assert!(
            Hybrid::parse(text)
                .and_then(|v| v.get("x").map(drop).map_err(|_| ()))
                .is_err(),
            "{text}"
        );
    }
}

#[test]
fn hybrid_preserves_wide_objects_borrowing_and_depth_limits() {
    use gqlift::input::VariableValues;
    use providers::tokens::Hybrid;
    use std::borrow::Cow;

    let fields = (0..32)
        .map(|i| format!(r#""k{i}":{i}"#))
        .collect::<Vec<_>>()
        .join(", ");
    let text =
        format!(r#"{{"x": {{ {fields}, "k\u0030": 0.000e-12, "k31": "🦀\n" }}, "n": 123.45 }}"#);
    let provider = Hybrid::parse(&text).unwrap();
    let Input::Value(Value::Object(fields)) = provider.get("x").unwrap() else {
        panic!("object")
    };
    assert_eq!(fields.len(), 32);
    for (i, (key, _)) in fields.iter().enumerate() {
        assert_eq!(key, &format!("k{i}"));
    }
    assert!(matches!(
        fields[0].1,
        Input::Value(Value::JsonNumber(Cow::Borrowed("0.000e-12")))
    ));
    assert!(matches!(&fields[31].1, Input::Value(Value::Text(s)) if s == "🦀\n"));
    assert!(matches!(
        provider.get("n").unwrap(),
        Input::Value(Value::JsonNumber(Cow::Borrowed("123.45")))
    ));
    let deep = format!(r#"{{"x":{}true{}}}"#, "[".repeat(127), "]".repeat(127));
    assert!(Hybrid::parse(&deep).unwrap().get("x").is_ok());
    let invalid = r#"{"x":"\ud800"}"#;
    assert!(
        Hybrid::parse(invalid)
            .and_then(|v| v.get("x").map(drop).map_err(|_| ()))
            .is_err()
    );
}
