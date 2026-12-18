//! Input coercion and argument binding.

use super::*;

#[test]
fn input_as_deref_preserves_presence_and_borrows_the_value() {
    use crate::input::Input;

    assert_eq!(Input::<String>::Missing.as_deref(), Input::Missing);
    assert_eq!(Input::<String>::Null.as_deref(), Input::Null);
    let name = Input::Value(Cow::Borrowed("Ada"));
    assert_eq!(name.as_deref(), Input::Value("Ada"));
    let bytes = Input::Value(vec![1, 2]);
    assert_eq!(bytes.as_deref(), Input::Value(&[1, 2][..]));
}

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
