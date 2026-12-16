use std::{assert_matches, borrow::Cow};

use gqlift_loader as loading;

use super::*;
use crate::wiring::{
    input,
    output::{self, Completion, IntoValue, Nullable, Scalar, Shape, Value},
};

#[test]
fn programmatic_nesting_limits_apply_before_binding_and_encoding() {
    use std::result::Result;

    use crate::input::{Input, InputError, VariableValues};
    struct Provider;
    impl VariableValues for Provider {
        fn validate(&self) -> Result<(), InputError> {
            Ok(())
        }
        fn visit_names(
            &self,
            visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
        ) -> Result<(), InputError> {
            visit("value")
        }
        fn get(&self, _: &str) -> Result<Input<input::Value<'_>>, InputError> {
            Ok(Input::Value((0..129).fold(input::Value::Null, |v, _| {
                input::Value::List(vec![v])
            })))
        }
    }
    let variable = input::Variable {
        name: "value",
        ty: input::Type::Scalar(input::Scalar::Int),
        default: input::Expr::Missing,
    };
    let error = input::decode_variables(&[variable], &Provider).unwrap_err();
    assert_eq!(error.code(), "input_depth");
    assert_eq!(error.path(), &[PathSegment::OwnedField("value".into())]);
    let mut json = serde_json::Value::Null;
    let mut extension = ExtensionValue::Null;
    for _ in 0..128 {
        json = serde_json::Value::Array(vec![json]);
        extension = ExtensionValue::List(vec![extension]);
    }
    assert!(matches!(input::from_json(&json), input::Value::List(_)));
    let too_deep = serde_json::Value::Array(vec![json]);
    assert!(matches!(input::from_json(&too_deep), input::Value::Invalid));
    let variables = serde_json::Value::Object([("value".into(), too_deep)].into_iter().collect());
    assert_eq!(
        VariableValues::get(&variables, "value").unwrap_err().code(),
        "input_depth"
    );
    let error = ResolverError::builder()
        .message("test")
        .extension("ok", extension.clone())
        .extension("deep", ExtensionValue::List(vec![extension]))
        .build();
    assert!(matches!(error.extensions()["ok"], ExtensionValue::List(_)));
    assert_eq!(error.extensions()["deep"], ExtensionValue::Null);
    error.encode_into(&mut Vec::new());
}

#[test]
fn encoded_response_body_str_borrows_unicode_and_checks_modified_bytes() {
    let mut response = operation::EncodedResponse {
        body: "{\"data\":\"こんにちは\"}".as_bytes().to_vec(),
        status: operation::ExecutionStatus::Success,
        cache_policy: CachePolicy::NoStore,
        vary: Vary::new(),
    };
    let body = response.body_str().unwrap();
    assert_eq!(body, "{\"data\":\"こんにちは\"}");
    assert_eq!(body.as_ptr(), response.body.as_ptr());
    response.body = vec![0xff];
    assert_eq!(response.body_str().unwrap_err().valid_up_to(), 0);
}

#[test]
fn repeated_directive_iteration_outlives_the_borrowed_view() {
    use wiring::directives::{Application, Repeated};

    struct Detail(String);
    let applications = [
        Some(Detail("first".into())),
        None,
        Some(Detail("second".into())),
    ]
    .map(|directive| Application {
        directive,
        source: None,
        is_extension: false,
        extension: None,
    });
    let mut values = {
        let repeated = Repeated::new(&applications, |value| value.directive.as_ref());
        IntoIterator::into_iter(&repeated)
    };
    let first = values.next().unwrap();
    assert!(std::ptr::eq(
        first,
        applications[0].directive.as_ref().unwrap(),
    ));
    assert_eq!(first.0, "first");
    assert_eq!(values.next().unwrap().0, "second");
    assert!(values.next().is_none());
}

#[test]
fn encoding_returns_field_error_status_including_null_data() {
    use operation::ExecutionStatus;

    struct Data;
    impl execution::Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut output::Buffer<'_>,
        ) -> std::result::Result<(), output::Aborted> {
            output.extend_from_slice(br#"{"errors":["nested"]}"#)
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<FieldError>,
            _on_error: crate::execution::ErrorBehavior,
        ) -> output::CompletionStatus {
            output::CompletionStatus::Complete
        }
    }

    for completion_status in [
        output::CompletionStatus::Complete,
        output::CompletionStatus::PropagateNull,
    ] {
        for has_errors in [false, true] {
            let errors = if has_errors {
                vec![FieldError {
                    error: ResolverError::builder().message("failed").build(),
                    path: vec![PathSegment::Field("value")],
                    locations: Vec::new(),
                }]
            } else {
                Vec::new()
            };
            let response = wiring::completed(Data, errors, completion_status);
            let mut bytes = Vec::new();
            let status = response.encode_into(&mut bytes).unwrap();
            assert_eq!(
                status.status,
                if has_errors {
                    ExecutionStatus::FieldErrors
                } else {
                    ExecutionStatus::Success
                }
            );
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["data"].is_null(), completion_status.propagates_null());
            assert_eq!(body.get("errors").is_some(), has_errors);
        }
    }
}

#[test]
fn patch_inputs_reject_null_with_a_lazy_error() {
    use input::Input;

    let unexpected_null = || panic!("only explicit null should construct an error");
    assert_eq!(
        Input::<String>::Missing.reject_null(unexpected_null),
        Ok(None)
    );
    let input = Input::Value(String::from("Ada"));
    assert_eq!(
        input
            .as_ref()
            .map(String::as_str)
            .reject_null(unexpected_null),
        Ok(Some("Ada"))
    );
    assert_eq!(
        input.reject_null(unexpected_null),
        Ok(Some(String::from("Ada")))
    );

    let error = String::from("name cannot be cleared");
    assert_eq!(
        Input::<String>::Null.reject_null(move || error),
        Err(String::from("name cannot be cleared"))
    );
}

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

#[test]
fn null_input_errors_end_at_the_contextual_message() {
    use std::error::Error as _;

    let error = input::InputError::new(input::InputErrorKind::NonNull)
        .under(PathSegment::Field("name"))
        .for_variable(&input::Type::Scalar(input::Scalar::String));
    assert_matches!(error.kind(), input::InputErrorKind::NonNull);
    assert_eq!(error.code(), "input_non_null");
    assert_eq!(
        error.to_string(),
        "Variable $name of type String! must not be null."
    );
    assert!(error.source().is_none());
    assert_eq!(error.message(), error.to_string());
    assert_eq!(error.resolver_error().code(), Some("input_non_null"));
    assert_eq!(
        error.resolver_error().message(),
        "A non-null input cannot accept null."
    );
}

#[test]
fn input_failures_add_readable_reasons_and_preserve_codes() {
    use std::error::Error as _;

    for (kind, code, message) in [
        (
            input::InputErrorKind::Type,
            "input_type",
            "The value does not match the expected input type.",
        ),
        (
            input::InputErrorKind::Required,
            "input_required",
            "A required input value is missing.",
        ),
    ] {
        let error = input::InputError::new(kind)
            .under(PathSegment::Field("name"))
            .for_variable(&input::Type::Scalar(input::Scalar::String));
        assert_eq!(error.code(), code);
        assert!(error.to_string().contains("Variable $name"));
        assert!(error.source().is_none());
        let resolver = error.resolver_error();
        assert_eq!(resolver.code(), Some(code));
        assert_eq!(resolver.message(), message);
    }
}

#[test]
fn generated_arguments_reuse_only_direct_present_variables() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use input::{Argument, Expr, Input, Object, ObjectField, Scalar, Type, Value, Variable};

    static VISITS: AtomicUsize = AtomicUsize::new(0);
    fn object() -> &'static Object {
        VISITS.fetch_add(1, Ordering::Relaxed);
        &Object {
            name: "Options",
            fields: &[ObjectField {
                name: "limit",
                ty: Type::Scalar(Scalar::Int),
                default: Expr::Int("7"),
            }],
            one_of: false,
        }
    }

    let mut variables = input::bind_variables(
        &[Variable {
            name: "options",
            ty: Type::Nullable(&Type::Object(object)),
            default: Expr::Missing,
        }],
        vec![Input::Value(Value::Object(vec![]))],
    )
    .unwrap();
    let bind = |expr, variables: &mut [_]| {
        input::bind_argument_expressions_cached(
            &[Argument {
                name: "input",
                ty: Type::Object(object),
                value: Expr::Missing,
                default: Expr::Object(&[]),
            }],
            &[expr],
            variables,
            &mut input::NoCache,
        )
    };
    let check_limit = |result: Vec<Input<Value<'_>>>| {
        assert_matches!(&result[0], Input::Value(Value::Object(fields))
            if matches!(fields[0].1, Input::Value(Value::Int(7))));
    };
    VISITS.store(0, Ordering::Relaxed);
    let Input::Value(Value::Object(fields)) = &variables[0] else {
        unreachable!()
    };
    let original = fields.as_ptr();
    check_limit(bind(Expr::Variable(0), &mut variables).unwrap());
    let last = bind(Expr::LastVariable(0), &mut variables).unwrap();
    assert_matches!(&last[0], Input::Value(Value::Object(fields)) if fields.as_ptr() == original);
    check_limit(last);
    assert_matches!(variables[0], Input::Missing);
    assert_eq!(VISITS.load(Ordering::Relaxed), 0);

    check_limit(bind(Expr::Variable(0), &mut [Input::Missing]).unwrap());
    let nested = Expr::Object(&[("limit", Expr::LastVariable(0))]);
    check_limit(bind(nested, &mut [Input::Missing]).unwrap());
    let error = bind(Expr::LastVariable(0), &mut [Input::Null]).unwrap_err();
    assert_eq!(error.code(), "input_non_null");
    assert_eq!(error.path(), &[PathSegment::OwnedField("input".into())]);
}

#[test]
fn argument_binding_stops_evaluating_after_the_first_error() {
    use input::{Argument, Expr, Input, Scalar, Type};

    let required = |name| Argument {
        name,
        ty: Type::Scalar(Scalar::Int),
        value: Expr::Missing,
        default: Expr::Missing,
    };
    let mut evaluated = 0;
    let values = [Input::Null, Input::Missing]
        .into_iter()
        .inspect(|_| evaluated += 1);
    let error = input::bind_evaluated_arguments(
        &[required("first"), required("second")],
        values,
        &mut input::NoCache,
    )
    .unwrap_err();
    assert_eq!(evaluated, 1);
    assert_eq!(error.code(), "input_non_null");
    assert_eq!(error.path(), &[PathSegment::OwnedField("first".into())]);
}

#[test]
fn input_type_mismatches_retain_expected_and_received_types() {
    use std::error::Error as _;

    use input::{Scalar, Type};

    for (ty, value, reason) in [
        (
            Type::Scalar(Scalar::Int),
            serde_json::json!("private value"),
            "Expected value of type Int!, found a string.",
        ),
        (
            Type::Scalar(Scalar::Float),
            serde_json::json!(true),
            "Expected value of type Float!, found a Boolean.",
        ),
        (
            Type::Scalar(Scalar::Boolean),
            serde_json::json!(3),
            "Expected value of type Boolean!, found an integer.",
        ),
        (
            Type::Enum(&input::Enum {
                name: "Status",
                values: &["ACTIVE"],
            }),
            serde_json::json!(3),
            "Expected value of type Status!, found an integer.",
        ),
        (
            Type::Nullable(&Type::List(&Type::Scalar(Scalar::Int))),
            serde_json::json!({}),
            "Expected value of type [Int!], found an object.",
        ),
        (
            Type::Scalar(Scalar::Id),
            serde_json::json!(3),
            "Expected value of type ID!, found an integer.",
        ),
    ] {
        let variables = [input::Variable {
            name: "n",
            ty,
            default: input::Expr::Missing,
        }];
        let supplied = serde_json::json!({"n": value});
        let error =
            input::decode_endpoint_variables_cached(&variables, &supplied, &mut input::NoCache)
                .unwrap_err();
        assert_eq!(error.code(), "input_type");
        assert_eq!(error.path(), vec![PathSegment::OwnedField("n".to_owned())]);
        assert_eq!(error.source().unwrap().to_string(), reason);
        assert!(error.message().ends_with(reason));
        assert_eq!(error.resolver_error().message(), reason);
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
fn resolver_result_adapters_support_question_mark_and_retain_parse_errors() {
    fn parse_count(text: &str) -> Result<u32> {
        let count = text
            .parse::<u32>()
            .resolver_err("Invalid count.", String::from("invalid_count"))?;
        Ok(count)
    }

    assert_eq!(parse_count("42").unwrap(), 42);
    let error = parse_count("private input").unwrap_err();
    assert_eq!(error.message(), "Invalid count.");
    assert_eq!(error.code(), Some("invalid_count"));
    assert!(
        std::error::Error::source(&error)
            .unwrap()
            .is::<std::num::ParseIntError>()
    );
    let mut encoded = Vec::new();
    error.encode_into(&mut encoded);
    assert_eq!(
        encoded,
        br#"{"message":"Invalid count.","extensions":{"code":"invalid_count"}}"#,
    );
}

#[test]
fn resolver_result_adapters_redact_backend_details_and_accept_boxed_sources() {
    let source: Box<dyn std::error::Error + Send + Sync> =
        Box::new(std::io::Error::other("private database address"));
    let error = Err::<(), _>(source).internal().unwrap_err();
    assert_eq!(error.message(), "Internal server error.");
    assert_eq!(error.code(), Some("internal_error"));
    let source = std::error::Error::source(&error).unwrap();
    assert!(source.is::<std::io::Error>());
    assert_eq!(source.to_string(), "private database address");
    let mut encoded = Vec::new();
    error.encode_into(&mut encoded);
    assert_eq!(
        encoded,
        br#"{"message":"Internal server error.","extensions":{"code":"internal_error"}}"#,
    );

    let value = String::from("profile");
    let pointer = value.as_ptr();
    let result: std::io::Result<String> = Ok(value);
    let value = result.internal().unwrap();
    assert_eq!(value.as_ptr(), pointer);
}

#[test]
fn field_error_chains_keep_path_context_without_repeating_the_public_message() {
    let failure = ResolverError::builder()
        .message("Profile is unavailable")
        .source(std::io::Error::other("backend disconnected"))
        .build();
    let error = FieldError {
        error: failure.clone(),
        path: vec![
            PathSegment::Field("people"),
            PathSegment::Index(2),
            PathSegment::Field("name"),
        ],
        locations: Vec::new(),
    };
    assert!(std::ptr::eq(failure.extensions(), error.error.extensions()));
    let cause = std::error::Error::source(&failure).unwrap();
    assert!(cause.downcast_ref::<std::io::Error>().is_some());
    assert!(std::ptr::eq(
        cause,
        std::error::Error::source(&error.error).unwrap(),
    ));
    let chain = snafu::ErrorCompat::iter_chain(&error)
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert_eq!(
        chain,
        [
            "GraphQL field error at [Field(\"people\"), Index(2), Field(\"name\")]",
            "Profile is unavailable",
            "backend disconnected",
        ]
    );
}

#[test]
fn missing_loader_records_have_readable_messages_and_stable_codes() {
    use futures_util::FutureExt;
    struct Missing;
    impl loading::Source for Missing {
        type Error = ResolverError;
        type Context = ();
        type Key = u8;
        type Value = ();
        fn fetch(
            &self,
            (): &(),
            _: &[u8],
        ) -> impl Future<Output = loading::SourceRows<u8, (), Self::Error>> {
            std::future::ready(Ok(Vec::new()))
        }
    }
    let loader = loading::Loader::new(Missing);
    let result = loading::drive(loader.load(1), &loader, &())
        .now_or_never()
        .expect("ready source must complete");
    let Err(error) = result else {
        panic!("missing key should fail")
    };
    let error = ResolverError::from(error);
    assert_eq!(error.code(), Some("missing_record"));
    assert_eq!(error.message(), "The requested record was not found.");
}

#[test]
fn loader_error_conversion_preserves_backend_metadata_and_lifecycle_codes() {
    use gqlift_loader::LoadError;
    let original = ResolverError::builder()
        .message("The directory is unavailable.")
        .code("directory_unavailable")
        .extension("retryable", true)
        .source(std::io::Error::other("private backend cause"))
        .build();
    let converted = ResolverError::from(LoadError::Backend(std::sync::Arc::new(original.clone())));
    assert!(std::ptr::eq(original.extensions(), converted.extensions()));
    assert!(std::ptr::eq(
        std::error::Error::source(&original).unwrap(),
        std::error::Error::source(&converted).unwrap(),
    ));
    for (failure, code, message) in [
        (
            LoadError::<ResolverError>::MissingRecord,
            "missing_record",
            "The requested record was not found.",
        ),
        (
            LoadError::Cancelled,
            "driver_cancelled",
            "The request was cancelled.",
        ),
        (
            LoadError::Misuse("No active driver."),
            "loader_misuse",
            "Internal server error.",
        ),
    ] {
        let mapped = ResolverError::from(failure.clone());
        assert_eq!(mapped.code(), Some(code));
        assert_eq!(mapped.message(), message);
        // ! sources receive the same lifecycle mapping.
        let infallible: LoadError<!> = match failure {
            LoadError::<ResolverError>::MissingRecord => LoadError::MissingRecord,
            LoadError::Cancelled => LoadError::Cancelled,
            LoadError::Misuse(message) => LoadError::Misuse(message),
            _ => unreachable!("only known lifecycle errors are tested"),
        };
        let mapped = ResolverError::from(infallible);
        assert_eq!(mapped.code(), Some(code));
        assert_eq!(mapped.message(), message);
    }
}

#[test]
fn loader_error_conversion_supports_custom_backends_and_question_mark() {
    use std::sync::Arc;

    use futures_util::FutureExt;

    #[derive(Debug, snafu::Snafu)]
    #[snafu(display("private backend cause"))]
    struct BackendFailure;

    impl IntoResolverError for BackendFailure {
        fn into_resolver_error(self: Arc<Self>) -> ResolverError {
            ResolverError::builder()
                .message("Database unavailable")
                .code("database_unavailable")
                .extension("retryable", true)
                .source(self)
                .build()
        }
    }

    struct Database;
    impl loading::Source for Database {
        type Context = ();
        type Key = u8;
        type Value = ();
        type Error = BackendFailure;

        fn fetch(
            &self,
            (): &(),
            _: &[u8],
        ) -> impl Future<Output = loading::SourceRows<u8, (), Self::Error>> {
            std::future::ready(Err(BackendFailure))
        }
    }

    async fn resolve(loader: &loading::Loader<Database>) -> Result<loading::Loaded<()>> {
        let value = loader.load(1).await?;
        Ok(value)
    }

    let loader = loading::Loader::new(Database);
    let (first, second) = loading::drive(
        async {
            (
                resolve(&loader).await.unwrap_err(),
                resolve(&loader).await.unwrap_err(),
            )
        },
        &loader,
        &(),
    )
    .now_or_never()
    .expect("ready source must complete");
    for error in [&first, &second] {
        assert_eq!(error.message(), "Database unavailable");
        assert_eq!(error.code(), Some("database_unavailable"));
        assert_eq!(
            error.extensions().get("retryable"),
            Some(&ExtensionValue::Boolean(true))
        );
    }
    let cause = |error: &ResolverError| {
        std::error::Error::source(error)
            .unwrap()
            .downcast_ref::<Arc<BackendFailure>>()
            .unwrap()
            .clone()
    };
    assert!(Arc::ptr_eq(&cause(&first), &cause(&second)));
    assert_eq!(cause(&first).to_string(), "private backend cause");
}

#[test]
fn loader_error_conversion_supports_borrowed_opaque_backends() {
    use std::sync::Arc;

    // Intentionally no Clone, Display, Debug, or Error implementations.
    struct BackendFailure<'a>(&'a str);
    impl IntoResolverError for BackendFailure<'_> {
        fn into_resolver_error(self: Arc<Self>) -> ResolverError {
            ResolverError::new(self.0.to_owned(), "application_failure")
        }
    }

    let message = String::from("Public explanation");
    let failure = loading::LoadError::Backend(Arc::new(BackendFailure(&message)));
    let mapped = ResolverError::from(failure.clone());
    assert_eq!(mapped.message(), message);
    assert_eq!(mapped.code(), Some("application_failure"));

    let contextual = ResolverError::from_load_error(failure, |cause| {
        ResolverError::new(
            format!("Could not load user: {}", cause.0),
            "user_unavailable",
        )
    });
    assert_eq!(
        contextual.message(),
        "Could not load user: Public explanation"
    );
    assert_eq!(contextual.code(), Some("user_unavailable"));
}

#[test]
fn loader_misuse_details_stay_in_the_source_chain() {
    let error = ResolverError::from(loading::LoadError::<ResolverError>::Misuse(
        "private driver detail",
    ));
    assert_eq!(
        std::error::Error::source(&error).unwrap().to_string(),
        "private driver detail"
    );
    let mut bytes = Vec::new();
    error.encode_into(&mut bytes);
    assert!(
        !String::from_utf8(bytes)
            .unwrap()
            .contains("private driver detail")
    );
}

#[test]
fn input_error_conversions_keep_private_causes_and_encode_only_public_details() {
    use std::error::Error as _;

    use crate::input::InputError;
    let original = InputError::from_resolver(
        "invalid_key",
        ResolverError::builder()
            .message("Invalid key")
            .code("invalid_key")
            .source(std::io::Error::other("private key"))
            .build(),
    )
    .under(PathSegment::Index(2))
    .under(PathSegment::Field("keys"));
    let operation = operation::Error::from(original.clone());
    let endpoint = contract::ExecutionError::from(original.clone());
    let subscription = subscription::Error::from(original);
    for source in [operation.source(), endpoint.source(), subscription.source()] {
        let input = source.unwrap().downcast_ref::<InputError>().unwrap();
        assert_eq!(
            input.source().unwrap().source().unwrap().to_string(),
            "private key"
        );
        let mut bytes = Vec::new();
        input.encode_into(&mut bytes);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            serde_json::json!({
                "message": "Invalid key", "extensions": {"code":"invalid_key","inputPath":["keys",2]}
            })
        );
    }
}

#[test]
fn loader_error_conversion_helper_keeps_standard_lifecycle_mapping() {
    for (failure, code, message) in [
        (
            loading::LoadError::<()>::MissingRecord,
            "missing_record",
            "The requested record was not found.",
        ),
        (
            loading::LoadError::Cancelled,
            "driver_cancelled",
            "The request was cancelled.",
        ),
        (
            loading::LoadError::Misuse("No active driver."),
            "loader_misuse",
            "Internal server error.",
        ),
    ] {
        let error = ResolverError::from_load_error(failure, |_| {
            panic!("lifecycle failures must not invoke the backend mapping")
        });
        assert_eq!(error.code(), Some(code));
        assert_eq!(error.message(), message);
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

#[test]
fn error_builder_replaces_extensions_and_completed_errors_share_the_payload() {
    let error = ResolverError::builder()
        .code("initial")
        .extension("code", "replacement")
        .extension("retryable", false)
        .message(String::from("public message"))
        .code(String::from("backend"))
        .extension("retryable", true)
        .build();
    assert!(std::error::Error::source(&error).is_none());
    let cloned = error.clone();
    assert!(std::ptr::eq(error.message(), cloned.message()));
    assert!(std::ptr::eq(error.extensions(), cloned.extensions()));
    assert_eq!(error.extensions().len(), 2);
    assert_eq!(error.code(), Some("backend"));
    assert_eq!(
        error.extensions()["retryable"],
        ExtensionValue::Boolean(true)
    );
}

#[test]
fn plain_errors_omit_optional_members_and_backend_causes() {
    let plain = ResolverError::builder().message("public message").build();
    assert!(std::error::Error::source(&plain).is_none());
    assert!(plain.extensions().is_empty());
    assert_eq!(plain.code(), None);
    let mut bytes = Vec::new();
    crate::json::errors(
        &mut bytes,
        &[FieldError {
            error: ResolverError::builder()
                .message("public message")
                .source(std::io::Error::other("private cause"))
                .build(),
            path: vec![PathSegment::Field("alias")],
            locations: Vec::new(),
        }],
    );
    assert_eq!(bytes, br#"[{"message":"public message","path":["alias"]}]"#);
}

#[test]
fn invalidation_preserves_pending_consumers_and_releases_unobserved_generations() {
    use std::{
        future::poll_fn,
        sync::{
            Arc, Mutex, Weak,
            atomic::{AtomicUsize, Ordering},
        },
        task::Poll,
    };

    use futures_util::FutureExt;
    struct Changing {
        calls: AtomicUsize,
        values: Mutex<Vec<Weak<usize>>>,
    }
    impl loading::Source for Changing {
        type Error = ResolverError;
        type Context = ();
        type Key = u8;
        type Value = Arc<usize>;
        fn fetch(
            &self,
            (): &(),
            keys: &[u8],
        ) -> impl Future<Output = loading::SourceRows<u8, Arc<usize>, Self::Error>> {
            assert_eq!(keys, &[1]);
            let value = Arc::new(self.calls.fetch_add(1, Ordering::Relaxed));
            self.values.lock().unwrap().push(Arc::downgrade(&value));
            std::future::ready(Ok(vec![(1, Ok(value))]))
        }
    }
    for after_completion in [false, true] {
        for abandon_all in [false, true] {
            let loader = loading::Loader::new(Changing {
                calls: AtomicUsize::new(0),
                values: Mutex::new(Vec::new()),
            });
            loading::drive(
                async {
                    assert!(!loader.invalidate(&1));
                    let mut first = Box::pin(loader.load(1));
                    let mut sibling = Box::pin(loader.load(1));
                    poll_fn(|cx| {
                        assert!(first.as_mut().poll(cx).is_pending());
                        assert!(sibling.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                    if after_completion {
                        poll_fn(|_| {
                            if loader.source.calls.load(Ordering::Relaxed) > 0 {
                                Poll::Ready(())
                            } else {
                                Poll::Pending
                            }
                        })
                        .await;
                    }
                    assert!(loader.invalidate(&1));
                    if abandon_all {
                        drop(first);
                        drop(sibling);
                        assert!(!loader.has_pending());
                    } else {
                        let first = first.await.unwrap();
                        assert_eq!(**first, 0);
                        drop(first);
                        assert!(loader.source.values.lock().unwrap()[0].upgrade().is_some());
                        let sibling = sibling.await.unwrap();
                        assert_eq!(**sibling, 0);
                        drop(sibling);
                    }
                    // Dropping both readers before dispatch removes the invalidated
                    // generation without fetching it. Otherwise its value must be gone.
                    let prior_fetches = usize::from(after_completion || !abandon_all);
                    assert_eq!(loader.source.calls.load(Ordering::Relaxed), prior_fetches);
                    if prior_fetches != 0 {
                        assert!(loader.source.values.lock().unwrap()[0].upgrade().is_none());
                    }
                    let fresh = loader.load(1).await.unwrap();
                    assert_eq!(**fresh, prior_fetches);
                    assert!(loader.invalidate(&1));
                    drop(fresh);
                    assert!(
                        loader.source.values.lock().unwrap()[prior_fetches]
                            .upgrade()
                            .is_none()
                    );
                },
                &loader,
                &(),
            )
            .now_or_never()
            .unwrap();
        }
    }
}

#[test]
fn enum_coercion_distinguishes_wire_strings_from_quoted_literals() {
    use input::{Input, Type, Value};
    static STATUS: input::Enum = input::Enum {
        name: "Status",
        values: &["ACTIVE", "archived"],
    };
    let coerce = |value| {
        input::coerce_input("status", &Type::Enum(&STATUS), Input::Value(value), || {
            Input::Missing
        })
    };
    assert_matches!(
        coerce(Value::Text("ACTIVE".into())).unwrap(),
        Input::Value(Value::Enum(_))
    );
    assert!(coerce(Value::Enum("archived".into())).is_ok());
    assert_eq!(
        coerce(Value::StringLiteral("ACTIVE".into()))
            .unwrap_err()
            .code(),
        "input_type"
    );
    assert_eq!(
        coerce(Value::Text("ARCHIVED".into())).unwrap_err().code(),
        "input_enum_value"
    );
    let text = input::coerce_input(
        "text",
        &Type::Scalar(input::Scalar::String),
        Input::Value(Value::Enum("ACTIVE".into())),
        || Input::Missing,
    );
    assert_eq!(text.unwrap_err().code(), "input_type");
}

#[test]
fn encode_into_budgeted_discards_partial_output_and_records_response_bytes() {
    use execution::{ExecutionBudget, ExecutionLimits};
    use operation::ExecutionStatus;

    struct Data(&'static str);
    impl execution::Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut output::Buffer<'_>,
        ) -> std::result::Result<(), output::Aborted> {
            let mut writer = output::ObjectWriter::new(output);
            writer.field("value", |buf| buf.write_str(self.0))?;
            writer.finish()
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<FieldError>,
            _on_error: crate::execution::ErrorBehavior,
        ) -> output::CompletionStatus {
            output::CompletionStatus::Complete
        }
    }

    let response = wiring::completed(
        Data("hello world"),
        Vec::new(),
        output::CompletionStatus::Complete,
    );
    // Exact JSON is `{"data":{"value":"hello world"}}` (32 bytes).
    let ok_budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(32).build());
    let mut bytes = b"prefix:".to_vec();
    let result = response
        .encode_into_budgeted(Some(&ok_budget), &mut bytes)
        .unwrap();
    assert_eq!(result.status, ExecutionStatus::Success);
    assert_eq!(ok_budget.stats().response_bytes, 32);
    assert!(!ok_budget.stats().stopped);
    assert_eq!(&bytes, br#"prefix:{"data":{"value":"hello world"}}"#);

    let tight_budget =
        ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(31).build());
    let mut bytes = b"prefix:".to_vec();
    let result = response
        .encode_into_budgeted(Some(&tight_budget), &mut bytes)
        .unwrap();
    assert_eq!(result.status, ExecutionStatus::FieldErrors);
    assert_eq!(result.cache_policy, CachePolicy::NoStore);
    assert!(tight_budget.stats().stopped);
    let payload: serde_json::Value =
        serde_json::from_slice(bytes.strip_prefix(b"prefix:").unwrap()).unwrap();
    assert!(payload["data"].is_null());
    assert_eq!(
        payload["errors"][0]["extensions"]["code"],
        "execution_limit"
    );
    assert_eq!(
        payload["errors"][0]["extensions"]["resource"],
        "response_bytes"
    );
    assert_eq!(payload["errors"][0]["extensions"]["limit"], "31");

    #[cfg(feature = "operation-directives")]
    {
        // A policy rejection has no data and must retain request-error status.
        let rejected = wiring::context_rejected::<Data>(
            ResolverError::builder()
                .message("denied".repeat(200))
                .code("denied")
                .build(),
        );
        let budget =
            ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(64).build());
        let mut bytes = b"prefix:".to_vec();
        let result = rejected
            .encode_into_budgeted(Some(&budget), &mut bytes)
            .unwrap();
        assert_eq!(result.status, ExecutionStatus::RequestError);
        assert_eq!(result.cache_policy, CachePolicy::NoStore);
        assert!(budget.stats().stopped);
        assert_eq!(budget.stats().response_bytes, 0);
        let payload: serde_json::Value =
            serde_json::from_slice(bytes.strip_prefix(b"prefix:").unwrap()).unwrap();
        assert!(payload.get("data").is_none());
        assert_eq!(
            payload["errors"][0]["extensions"]["resource"],
            "response_bytes"
        );
    }

    // Aborted responses also enforce `max_response_bytes`.
    let aborted =
        wiring::aborted::<Data>(ResolverError::builder().message("a".repeat(200)).build());
    let aborted_budget =
        ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(50).build());
    let mut bytes = Vec::new();
    let result = aborted
        .encode_into_budgeted(Some(&aborted_budget), &mut bytes)
        .unwrap();
    assert_eq!(result.status, ExecutionStatus::FieldErrors);
    assert!(aborted_budget.stats().stopped);
    let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        payload["errors"][0]["extensions"]["resource"],
        "response_bytes"
    );
}

#[test]
fn encode_endpoint_into_overflow_truncates_and_returns_execution_limit() {
    use contract::{ExecutionError, Operation, OperationType, ResponseFields};
    use execution::{ExecutionBudget, ExecutionLimits};

    struct Op;
    static CONTRACT: Operation = Operation {
        name: "Op",
        description: None,
        kind: operation::Kind::Query,
        request_policy: false,
        variables: &[],
        documentation: contract::Documentation::EMPTY,
        scalars: &[],
        fields: &[],
    };
    impl OperationType for Op {
        const CONTRACT: &'static Operation = &CONTRACT;
        type Inputs<'a> = ();
        fn decode(
            _: &(impl crate::contract::EndpointInput + ?Sized),
        ) -> std::result::Result<(), input::InputError> {
            Ok(())
        }
    }
    struct Data(&'static str);
    impl ResponseFields for Data {
        type Op = Op;
        const CONTRACT: &'static Operation = &CONTRACT;
        fn encode_field(
            &self,
            _: &str,
            _: &mut output::Buffer<'_>,
        ) -> Option<std::result::Result<(), output::Aborted>> {
            None
        }
    }
    impl execution::Completed<'_> for Data {
        fn encode_data(
            &self,
            output: &mut output::Buffer<'_>,
        ) -> std::result::Result<(), output::Aborted> {
            let mut writer = output::ObjectWriter::new(output);
            writer.field("value", |buf| buf.write_str(self.0))?;
            writer.finish()
        }
        fn take_errors(
            &mut self,
            _: &mut Vec<FieldError>,
            _on_error: crate::execution::ErrorBehavior,
        ) -> output::CompletionStatus {
            output::CompletionStatus::Complete
        }
    }

    let response = wiring::completed(
        Data("hello world"),
        Vec::new(),
        output::CompletionStatus::Complete,
    );
    let budget = ExecutionBudget::new(ExecutionLimits::builder().max_response_bytes(10).build());
    let mut bytes = b"keep:".to_vec();
    let error = response
        .encode_endpoint_into(
            crate::contract::EndpointEncoding::builder(&mut bytes)
                .encoding_budget(&budget)
                .build(),
        )
        .unwrap_err();
    assert_eq!(&bytes, b"keep:");
    assert!(budget.stats().stopped);
    match error {
        ExecutionError::Fields { errors } => {
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].error.code(), Some("execution_limit"));
            assert_eq!(
                errors[0].error.extensions().get("resource"),
                Some(&ExtensionValue::String("response_bytes".into()))
            );
        }
        other => panic!("expected ExecutionError::Fields, got {other:?}"),
    }
}
