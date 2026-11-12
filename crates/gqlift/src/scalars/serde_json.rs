//! Serde JSON scalar values, available without feature flags.
//!
//! [`Json`] accepts any non-null JSON value. [`JsonObject`] accepts only objects.
//! Both implement [`Scalar`] directly, so resolvers use Serde JSON values.
//! Nested nulls are preserved; top-level nullability belongs to GraphQL wrappers.
//! Integers must fit the signed or unsigned 64-bit range, with no float fallback.
//! Duplicate keys and nonfinite floats are rejected with their container paths.
//! These codecs use the runtime's existing `serde_json` dependency.
//!
//! Object keys use Serde JSON's map order: sorted by default. Applications can
//! enable `serde_json/preserve_order` on their own dependency to retain insertion
//! order. Conversion accepts at most [`MAX_DEPTH`] nested containers, including
//! the root. Rejected over-limit inputs are discarded iteratively.
//!
//! [`Scalar::borrow`] clones recursively and cannot report a depth error. Keep
//! application-built values within [`MAX_DEPTH`] before borrowing either codec;
//! values returned by these codecs' parsers already satisfy that bound.

use std::borrow::Cow;

pub use ::serde_json::Value as Json;
/// A JSON object, also usable directly as a scalar codec.
pub type JsonObject = ::serde_json::Map<String, Json>;

use crate::{
    PathSegment,
    scalar::{self, Error, Kind, Scalar, Value},
};

/// Maximum number of nested JSON arrays and objects, including the root.
pub const MAX_DEPTH: usize = 128;

/// A JSON scalar exceeded [`MAX_DEPTH`] nested arrays or objects.
#[derive(Debug, snafu::Snafu)]
#[snafu(display("JSON scalar nesting exceeds {MAX_DEPTH} containers."))]
pub struct NestingLimit;

#[derive(Clone, Copy)]
enum Node<'a, 'input> {
    Wire(&'a Value<'input>),
    Json(&'a Json),
}

// Preflight borrows the tree and stops before recursion can exceed MAX_DEPTH.
// On failure the caller can dispose of the entire owned input iteratively.
fn validate_depth(node: Node<'_, '_>, depth: usize) -> Result<(), Error> {
    match node {
        Node::Wire(Value::List(_) | Value::Object(_))
        | Node::Json(Json::Array(_) | Json::Object(_))
            if depth == MAX_DEPTH =>
        {
            return Err(Error::Custom {
                source: Box::new(NestingLimit),
            });
        }
        Node::Wire(Value::List(values)) => {
            for (index, value) in values.iter().enumerate() {
                validate_depth(Node::Wire(value), depth + 1)
                    .map_err(|error| error.under(PathSegment::Index(index)))?;
            }
        }
        Node::Wire(Value::Object(fields)) => {
            for (key, value) in fields {
                validate_depth(Node::Wire(value), depth + 1)
                    .map_err(|error| error.under(PathSegment::OwnedField(key.to_string())))?;
            }
        }
        Node::Json(Json::Array(values)) => {
            for (index, value) in values.iter().enumerate() {
                validate_depth(Node::Json(value), depth + 1)
                    .map_err(|error| error.under(PathSegment::Index(index)))?;
            }
        }
        Node::Json(Json::Object(fields)) => {
            for (key, value) in fields {
                validate_depth(Node::Json(value), depth + 1)
                    .map_err(|error| error.under(PathSegment::OwnedField(key.clone())))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_checked(value: Value<'_>) -> Result<Json, Error> {
    if let Err(error) = validate_depth(Node::Wire(&value), 0) {
        discard_wire(value);
        return Err(error);
    }
    parse(value)
}

fn discard_wire(value: Value<'_>) {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::List(values) => pending.extend(values),
            Value::Object(fields) => pending.extend(fields.into_iter().map(|(_, value)| value)),
            _ => {}
        }
    }
}

fn serialize_checked(value: Json) -> Result<Value<'static>, Error> {
    if let Err(error) = validate_depth(Node::Json(&value), 0) {
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            match value {
                Json::Array(values) => pending.extend(values),
                Json::Object(fields) => pending.extend(fields.into_iter().map(|(_, value)| value)),
                _ => {}
            }
        }
        return Err(error);
    }
    serialize(value)
}

fn parse(value: Value<'_>) -> Result<Json, Error> {
    Ok(match value {
        Value::Null => Json::Null,
        Value::String(value) => Json::String(value.into_owned()),
        Value::Boolean(value) => Json::Bool(value),
        Value::Integer(value) => {
            if let Ok(value) = i64::try_from(value) {
                Json::from(value)
            } else if let Ok(value) = u64::try_from(value) {
                Json::from(value)
            } else {
                return Err(Error::IntegerEncodingRange { value });
            }
        }
        Value::Float(value) => {
            Json::Number(::serde_json::Number::from_f64(value).ok_or(Error::NonfiniteFloat)?)
        }
        Value::List(values) => Json::Array(
            values
                .into_iter()
                .enumerate()
                .map(|(index, value)| {
                    parse(value).map_err(|error| error.under(PathSegment::Index(index)))
                })
                .collect::<Result<_, _>>()?,
        ),
        Value::Object(fields) => {
            scalar::object_keys(&fields)?;
            Json::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| {
                        let value = parse(value).map_err(|error| {
                            error.under(PathSegment::OwnedField(key.to_string()))
                        })?;
                        Ok((key.into_owned(), value))
                    })
                    .collect::<Result<_, Error>>()?,
            )
        }
    })
}

fn serialize(value: Json) -> Result<Value<'static>, Error> {
    Ok(match value {
        Json::Null => Value::Null,
        Json::String(value) => Value::String(value.into()),
        Json::Bool(value) => Value::Boolean(value),
        Json::Number(value) => {
            if let Some(value) = value.as_i64() {
                Value::Integer(value.into())
            } else if let Some(value) = value.as_u64() {
                Value::Integer(value.into())
            } else {
                // Also handle applications enabling serde_json/arbitrary_precision:
                // never turn an out-of-range integer into a rounded float.
                let text = value.to_string();
                if !text.contains(['.', 'e', 'E']) {
                    let value = text
                        .parse::<i128>()
                        .map_err(|_| Error::IntegerTextEncodingRange { value: text })?;
                    return Err(Error::IntegerEncodingRange { value });
                }
                let value = value
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .ok_or(Error::NonfiniteFloat)?;
                Value::Float(value)
            }
        }
        Json::Array(values) => Value::List(
            values
                .into_iter()
                .enumerate()
                .map(|(index, value)| {
                    serialize(value).map_err(|error| error.under(PathSegment::Index(index)))
                })
                .collect::<Result<_, _>>()?,
        ),
        Json::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| {
                    let value = serialize(value)
                        .map_err(|error| error.under(PathSegment::OwnedField(key.clone())))?;
                    Ok((Cow::Owned(key), value))
                })
                .collect::<Result<_, Error>>()?,
        ),
    })
}

impl Scalar for Json {
    type Value<'a> = Self;

    fn parse(value: Value<'_>) -> Result<Self, Error> {
        if matches!(value, Value::Null) {
            return Err(Error::Null);
        }
        parse_checked(value)
    }

    fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
        if value.is_null() {
            return Err(Error::Null);
        }
        serialize_checked(value)
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
        value.clone()
    }
}

impl Scalar for JsonObject {
    type Value<'a> = Self;

    fn parse(value: Value<'_>) -> Result<Self, Error> {
        if !matches!(value, Value::Object(_)) {
            let actual = value.kind();
            discard_wire(value);
            return Err(Error::Type {
                expected: Kind::Object,
                actual,
            });
        }
        let Json::Object(fields) = parse_checked(value)? else {
            unreachable!("checked object kind")
        };
        Ok(fields)
    }

    fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
        serialize_checked(Json::Object(value))
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
        value.clone()
    }
}

#[cfg(test)]
mod tests {
    use ::serde_json::json;

    use super::*;

    #[test]
    fn json_preserves_nested_nulls_and_exact_integer_boundaries() {
        let value = json!({"items": [null, true, "text", i64::MIN, u64::MAX, -0.0]});
        let wire = Json::serialize(value.clone()).unwrap();
        assert_eq!(Json::parse(wire).unwrap(), value);
        let object = value.as_object().unwrap().clone();
        assert_eq!(
            JsonObject::parse(JsonObject::serialize(object.clone()).unwrap()).unwrap(),
            object
        );
        for value in [
            Value::Boolean(true),
            Value::String("text".into()),
            Value::Integer(42),
            Value::Float(1.25),
            Value::List(vec![Value::Null]),
        ] {
            let json = Json::parse(value.clone()).unwrap();
            assert_eq!(Json::serialize(json).unwrap(), value);
            assert!(JsonObject::parse(value).is_err());
        }
        std::assert_matches!(Json::parse(Value::Null), Err(Error::Null));
        std::assert_matches!(Json::serialize(Json::Null), Err(Error::Null));
    }

    #[test]
    fn invalid_json_retains_nested_paths() {
        for value in [
            Value::Integer(i128::MAX),
            Value::Integer(i128::from(i64::MIN) - 1),
            Value::Float(f64::INFINITY),
        ] {
            let error = Json::parse(Value::Object(vec![(
                "items".into(),
                Value::List(vec![value]),
            )]))
            .unwrap_err();
            assert_eq!(
                error.path_and_reason().0,
                [
                    PathSegment::OwnedField("items".into()),
                    PathSegment::Index(0)
                ]
            );
        }
        let error = Json::parse(Value::List(vec![Value::Object(vec![
            ("key".into(), Value::Null),
            ("key".into(), Value::Null),
        ])]))
        .unwrap_err();
        assert_eq!(error.code(), "scalar_duplicate_field");
        assert_eq!(
            error.path_and_reason().0,
            [PathSegment::Index(0), PathSegment::OwnedField("key".into())]
        );
    }

    #[test]
    fn arbitrary_precision_integer_errors_preserve_values_and_range_codes() {
        for text in [
            "18446744073709551616",
            "-9223372036854775809",
            "170141183460469231731687303715884105727",
            "170141183460469231731687303715884105728",
            "-170141183460469231731687303715884105729",
        ] {
            let number: ::serde_json::Number = text.parse().unwrap();
            let floating = number.is_f64();
            let result = Json::serialize(Json::Array(vec![Json::Number(number)]));
            if floating {
                // Without arbitrary_precision, Serde JSON has already converted
                // this input to a float; the codec preserves that representation.
                std::assert_matches!(
                    result.unwrap(),
                    Value::List(values) if matches!(values[0], Value::Float(_))
                );
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.code(), "scalar_range");
                let (path, reason) = error.path_and_reason();
                assert_eq!(path, [PathSegment::Index(0)]);
                match text.parse::<i128>() {
                    Ok(integer) => {
                        std::assert_matches!(
                            reason,
                            Error::IntegerEncodingRange { value } if *value == integer
                        );
                        let parsed = Json::parse(Value::Integer(integer)).unwrap_err();
                        assert_eq!(parsed.code(), error.code());
                        std::assert_matches!(
                            parsed,
                            Error::IntegerEncodingRange { value } if value == integer
                        );
                    }
                    Err(_) => {
                        std::assert_matches!(
                            reason,
                            Error::IntegerTextEncodingRange { value } if value == text
                        );
                    }
                }
            }
        }
    }

    fn nested(depth: usize) -> (Value<'static>, Json) {
        let mut wire = Value::Null;
        let mut json = Json::Null;
        for level in 0..depth {
            if level % 2 == 0 {
                wire = Value::List(vec![wire]);
                json = Json::Array(vec![json]);
            } else {
                wire = Value::Object(vec![("nested".into(), wire)]);
                json = Json::Object(JsonObject::from_iter([(String::from("nested"), json)]));
            }
        }
        (wire, json)
    }

    #[test]
    fn nesting_limit_applies_to_both_codecs_and_both_directions() {
        let (wire, json) = nested(MAX_DEPTH);
        assert_eq!(Json::parse(wire.clone()).unwrap(), json);
        assert_eq!(Json::serialize(json.clone()).unwrap(), wire);
        let Value::Object(fields) = wire else {
            panic!("object root")
        };
        let object = json.as_object().unwrap().clone();
        assert_eq!(JsonObject::parse(Value::Object(fields)).unwrap(), object);
        assert!(JsonObject::serialize(object).is_ok());

        let (wire, json) = nested(MAX_DEPTH + 1);
        let input_error = Json::parse(wire).unwrap_err();
        let output_error = Json::serialize(json).unwrap_err();
        for error in [&input_error, &output_error] {
            assert_eq!(error.path_and_reason().0.len(), MAX_DEPTH);
            let Error::Custom { source } = error.reason() else {
                panic!("nesting error")
            };
            assert!(source.downcast_ref::<NestingLimit>().is_some());
        }
        assert_eq!(
            input_error.path_and_reason().0,
            output_error.path_and_reason().0
        );

        let (wire, json) = nested(MAX_DEPTH + 2);
        assert!(JsonObject::parse(wire).is_err());
        let Json::Object(object) = json else {
            panic!("object root")
        };
        assert!(JsonObject::serialize(object).is_err());
    }

    #[test]
    fn very_deep_rejected_values_are_discarded_without_recursive_drop() {
        let (wire, json) = nested(20_000);
        assert!(Json::parse(wire).is_err());
        assert!(Json::serialize(json).is_err());
        let (wire, json) = nested(20_001);
        assert!(JsonObject::parse(wire).is_err());
        assert!(Json::serialize(json).is_err());
    }
}
