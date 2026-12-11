//! Check JSON token coercion against exact integers independently of either provider.

use gqlift::{
    input::{Input, Value, VariableValues},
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
    let raw: gqlift_server::JsonVariables = serde_json::from_str(&body).unwrap();
    let dom: Json = serde_json::from_str(&body).unwrap();
    let fits_json = i64::try_from(n).is_ok() || u64::try_from(n).is_ok();
    for provider in [&raw as &dyn VariableValues, &dom] {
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

fn check_integral_float(n: i128, suffix: &str) {
    let body = format!(r#"{{"n":{n}{suffix}}}"#);
    let raw: gqlift_server::JsonVariables = serde_json::from_str(&body).unwrap();
    let dom: Json = serde_json::from_str(&body).unwrap();
    for provider in [&raw as &dyn VariableValues, &dom] {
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

#[test]
fn numeric_boundary_neighbors() {
    for boundary in BOUNDARIES {
        for offset in -1..=1 {
            for n in [boundary + offset, -boundary + offset] {
                check_integer(n);
                check_integral_float(n, ".0");
                check_integral_float(n, "e0");
            }
        }
    }
}

proptest! {
    #[test]
    fn numeric_integer_tokens(n in prop_oneof![
        any::<i128>(),
        (prop::sample::select(BOUNDARIES.to_vec()), -2048_i128..=2048, any::<bool>())
            .prop_map(|(boundary, offset, negative)| if negative { -boundary + offset } else { boundary + offset }),
    ]) {
        check_integer(n);
        check_integral_float(n, ".0");
        check_integral_float(n, "e0");
    }
}
