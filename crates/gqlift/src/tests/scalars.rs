//! Scalar normalization, caching, and completion.

use super::*;

#[test]
fn nonfinite_floats_are_field_errors() {
    assert!(f64::NAN.into_value().is_err());
    assert!(f64::INFINITY.into_value().is_err());
    assert!(f64::NEG_INFINITY.into_value().is_err());
    assert!(42.0.into_value().is_ok());
}

#[test]
fn float_typed_decoding_accepts_literal_and_normalized_values() {
    use input::Decode as _;
    assert_eq!(f64::decode(input::Value::FloatLiteral(1.25)), 1.25);
    assert_eq!(f64::decode(input::Value::Float(1.25)), 1.25);
}

struct Identity;
impl crate::scalar::Scalar for Identity {
    type Value<'a> = crate::scalar::Value<'a>;
    fn parse(
        value: crate::scalar::Value<'_>,
    ) -> std::result::Result<crate::scalar::Value<'_>, crate::scalar::Error> {
        Ok(value)
    }
    fn serialize(
        value: Self::Value<'_>,
    ) -> std::result::Result<crate::scalar::Value<'_>, crate::scalar::Error> {
        Ok(value)
    }
    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        value.as_borrowed()
    }
}

#[test]
fn custom_output_normalization_checks_values_and_retains_error_sources() {
    use output::Codec as _;

    use crate::scalar;
    type Codec = output::Custom<Identity>;
    let scalar::Value::Float(value) =
        <input::Custom<Identity> as input::Codec>::decode(input::Value::Float(-0.0)).unwrap()
    else {
        panic!("expected float");
    };
    assert!(value.is_sign_negative());
    assert_matches!(
        Codec::normalize(scalar::Value::Integer(i64::MIN.into())).unwrap(),
        Value::Int64(i64::MIN)
    );
    assert_matches!(
        Codec::normalize(scalar::Value::Integer(u64::MAX.into())).unwrap(),
        Value::UInt64(u64::MAX)
    );
    for value in [
        scalar::Value::Integer(i128::MAX),
        scalar::Value::Float(f64::NAN),
        scalar::Value::Float(f64::INFINITY),
    ] {
        let error = Codec::normalize(value).unwrap_err();
        assert!(
            std::error::Error::source(&error)
                .unwrap()
                .is::<scalar::Error>()
        );
    }
    let text = String::from("borrowed");
    let Value::Text(value) = Codec::normalize(scalar::Value::String(Cow::Borrowed(&text))).unwrap()
    else {
        panic!("expected text");
    };
    assert_eq!(value.as_ptr(), text.as_ptr());
}

#[test]
fn structured_output_normalization_encodes_objects_and_rejects_invalid_leaves() {
    use crate::{scalar, wiring::output::Codec as _};
    type Codec = output::Custom<Identity>;
    let text = String::from("borrowed");
    let structured = scalar::Value::Object(vec![(
        Cow::Borrowed("key\""),
        scalar::Value::List(vec![
            scalar::Value::Null,
            scalar::Value::String(Cow::Borrowed(&text)),
            scalar::Value::Integer(u64::MAX.into()),
        ]),
    )]);
    let normalized = Codec::normalize(structured).unwrap();
    let mut bytes = Vec::new();
    crate::json::scalar(&mut output::Buffer::unbounded(&mut bytes), &normalized).unwrap();
    let expected = serde_json::json!({"key\"":[null, text, u64::MAX]});
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
        expected
    );
    assert_eq!(
        Codec::normalize(scalar::Value::Null).unwrap_err().code(),
        Some("scalar_null")
    );
    let duplicate = scalar::Value::Object(vec![
        (Cow::Borrowed("x"), scalar::Value::Null),
        (Cow::Borrowed("x"), scalar::Value::Integer(1)),
    ]);
    assert_eq!(
        Codec::normalize(duplicate).unwrap_err().code(),
        Some("scalar_duplicate_field")
    );
    for value in [
        scalar::Value::Float(f64::NAN),
        scalar::Value::Integer(i128::MAX),
    ] {
        let error = Codec::normalize(scalar::Value::List(vec![value])).unwrap_err();
        assert_matches!(
            std::error::Error::source(&error)
                .unwrap()
                .downcast_ref::<scalar::Error>(),
            Some(scalar::Error::At {
                segment: PathSegment::Index(0),
                ..
            })
        );
    }
}

struct CachedScalar(scalar::Value<'static>);

impl<'a> input::ScalarCache<'a> for CachedScalar {
    fn validate(
        &mut self,
        _: &input::CustomScalar,
        _: input::Value<'a>,
    ) -> std::result::Result<input::Value<'a>, input::InputError> {
        unreachable!()
    }

    fn serialize(
        &self,
        _: input::ScalarRef,
    ) -> std::result::Result<scalar::Value<'a>, input::InputError> {
        input::serialize_custom_cached::<Identity>(self.0.clone())
    }
}

fn cached_ref() -> input::Value<'static> {
    input::Value::Cached(input::ScalarRef {
        column: 0,
        index: 0,
    })
}

#[test]
fn cached_scalar_depth_includes_the_surrounding_literal() {
    use output::Codec as _;

    use crate::scalars::serde_json::MAX_DEPTH;
    let nested = |n| {
        (0..n).fold(scalar::Value::Integer(1), |value, _| {
            scalar::Value::List(vec![value])
        })
    };
    let literal = || {
        input::Value::Object(vec![(
            Cow::Borrowed("nested"),
            input::Input::Value(cached_ref()),
        )])
    };
    input::parse_custom_cached::<Identity>(literal(), &CachedScalar(nested(MAX_DEPTH - 1)))
        .unwrap();
    let error = input::parse_custom_cached::<Identity>(literal(), &CachedScalar(nested(MAX_DEPTH)))
        .unwrap_err();
    assert_eq!(error.path().len(), MAX_DEPTH);
    assert_eq!(error.path()[0], PathSegment::Field("nested"));
    output::Custom::<Identity>::normalize(nested(MAX_DEPTH)).unwrap();
    assert!(output::Custom::<Identity>::normalize(nested(MAX_DEPTH + 1)).is_err());
}

#[test]
fn structured_input_conversion_rejects_invalid_values_and_keeps_nested_paths() {
    use crate::scalar;
    let duplicate = scalar::Value::Object(vec![
        (Cow::Borrowed("x"), scalar::Value::Null),
        (Cow::Borrowed("x"), scalar::Value::Integer(1)),
    ]);
    let error = <input::Custom<Identity> as input::Codec>::encode(duplicate).unwrap_err();
    assert_eq!(error.code(), "scalar_duplicate_field");
    assert_eq!(error.path(), vec![PathSegment::Field("x")]);
    let value = input::Value::Object(vec![(
        Cow::Borrowed("items"),
        input::Input::Value(input::Value::List(vec![input::Value::Float(f64::NAN)])),
    )]);
    let error = input::validate::<Identity>(value).unwrap_err();
    assert_eq!(error.code(), "nonfinite_float");
    assert_eq!(
        error.path(),
        vec![PathSegment::Field("items"), PathSegment::Index(0)]
    );
    let duplicate = input::Value::Object(vec![
        (Cow::Borrowed("x"), input::Input::Null),
        (
            Cow::Borrowed("x"),
            input::Input::Value(input::Value::Int(1)),
        ),
    ]);
    assert_eq!(
        input::validate::<Identity>(duplicate).unwrap_err().code(),
        "scalar_duplicate_field"
    );
    let root_null =
        <input::Custom<Identity> as input::Codec>::encode(scalar::Value::Null).unwrap_err();
    assert_eq!(root_null.code(), "scalar_null");
    let serialized = scalar::Value::Object(vec![(
        Cow::Borrowed("nested"),
        scalar::Value::List(vec![scalar::Value::Float(f64::NAN)]),
    )]);
    let error = input::parse_custom_cached::<Identity>(cached_ref(), &CachedScalar(serialized))
        .unwrap_err();
    assert_eq!(error.code(), "nonfinite_float");
    assert_eq!(
        error.path(),
        vec![PathSegment::Field("nested"), PathSegment::Index(0)]
    );

    let error = scalar::Error::Range {
        value: 100,
        minimum: -90,
        maximum: 90,
    }
    .under(PathSegment::Index(1))
    .under(PathSegment::Field("coordinates"));
    assert_eq!(error.to_string(), "Scalar container conversion failed.");
    let input = input::InputError::from_scalar(error);
    assert_eq!(input.message(), "Integer 100 is outside -90 through 90.");
    let cause = std::error::Error::source(&input).unwrap();
    assert_eq!(cause.to_string(), input.message());
    assert!(cause.source().unwrap().is::<scalar::Error>());
    assert_eq!(
        input.path(),
        vec![PathSegment::Field("coordinates"), PathSegment::Index(1)]
    );

    let enum_value = input::Value::List(vec![input::Value::Enum(Cow::Borrowed("SYMBOL"))]);
    assert_eq!(
        input::validate::<Identity>(enum_value).unwrap_err().path(),
        vec![PathSegment::Index(0)]
    );
}

fn complete_scalar<'a, S: output::Inline<'a>>(
    result: Result<S::Input>,
) -> (output::CompletionStatus, Vec<FieldError>, serde_json::Value) {
    let mut cell = output::cell::<S>(result);
    let mut errors = Vec::new();
    let mut cx = Completion::builder().errors(&mut errors).build();
    let status = cx.field("alias", |cx| {
        cell.complete(0, cx, |_, _| output::CompletionStatus::Complete)
    });
    let mut bytes = Vec::new();
    cell.write(0, &mut output::Buffer::unbounded(&mut bytes), |_, _| Ok(()))
        .unwrap();
    (status, errors, serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn scalar_shapes_share_nullability_and_error_policy_with_inline_roots() {
    for required in [false, true] {
        for (result, expected_error, expected_value) in [
            (Ok(Some(42.0)), None, serde_json::json!(42.0)),
            (
                Ok(None),
                required.then_some((
                    "required_field_null",
                    "Cannot return null for a non-nullable field.",
                )),
                serde_json::Value::Null,
            ),
            (
                Ok(Some(f64::NAN)),
                Some(("nonfinite_float", "Float values must be finite.")),
                serde_json::Value::Null,
            ),
            (
                Err(ResolverError::from_code("resolver_failure")),
                Some(("resolver_failure", "resolver_failure")),
                serde_json::Value::Null,
            ),
        ] {
            // A resolver for a required field cannot return None. Publish a null
            // through the nullable input family to exercise the shared boundary.
            let (status, errors, value) = if required {
                struct RequiredOptional;
                output::impl_into_value_codec!(RequiredOptional, 'a => Option<f64>);
                complete_scalar::<Scalar<RequiredOptional>>(result)
            } else {
                complete_scalar::<Nullable<Scalar<output::Float>>>(result)
            };
            assert_eq!(
                status,
                if required && expected_error.is_some() {
                    output::CompletionStatus::PropagateNull
                } else {
                    output::CompletionStatus::Complete
                }
            );
            assert_eq!(value, expected_value);
            assert_eq!(errors.len(), usize::from(expected_error.is_some()));
            if let Some((code, message)) = expected_error {
                assert_eq!(errors[0].error.code(), Some(code));
                assert_eq!(errors[0].message(), message);
                assert_eq!(errors[0].path, ["alias"]);
            }
        }
    }
}

#[test]
fn text_normalization_retains_borrowed_and_owned_buffers() {
    let borrowed = String::from("borrowed");
    let owned = String::from("owned \"text\"\n☃");
    let pointer = owned.as_ptr();
    let inputs = [Cow::Borrowed(borrowed.as_str()), Cow::Owned(owned)];
    for (input, expected) in inputs.into_iter().zip([borrowed.as_ptr(), pointer]) {
        let mut clean = true;
        let output::Node::Value(Value::Text(text)) =
            Scalar::<output::Text>::publish(input, &mut (), &mut Vec::new(), &mut clean)
        else {
            panic!("text was not retained");
        };
        assert!(clean);
        assert_eq!(text.as_ptr(), expected);
    }
}
