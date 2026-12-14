//! HTTP presentation of raw input errors using endpoint bindings.

use gqlift::{
    PathSegment,
    contract::OperationType,
    input::InputError,
    wiring::input::{Scalar, Type},
};
use http::StatusCode;

use super::{Endpoint, non_null};

/// Standard codes emitted by HTTP binding and input validation after JSON parsing.
/// Custom scalar validators and application policies can emit additional codes.
pub const INPUT_ERROR_CODES: &[&str] = &[
    "body_object",
    "input_required",
    "input_type",
    "input_non_null",
    "input_enum_value",
    "input_int_range",
    "input_unknown_parameter",
    "input_duplicate_parameter",
    "input_unknown_field",
    "input_one_of",
    "scalar_type",
    "invalid_json",
];

/// Select the REST status for a raw or HTTP-translated input error code.
///
/// Malformed JSON uses 400. Parsed inputs that violate the endpoint contract,
/// including unknown or repeated parameters and custom scalar validation, use 422.
#[must_use]
pub fn input_error_status(code: &str) -> StatusCode {
    match code {
        "invalid_json" => StatusCode::BAD_REQUEST,
        _ => StatusCode::UNPROCESSABLE_ENTITY,
    }
}

/// Public HTTP input details derived without modifying the underlying input error.
#[derive(Debug)]
pub struct InputDiagnostic {
    /// HTTP diagnostic code, including transport-specific translations.
    pub code: &'static str,
    /// Explanation using HTTP names and JSON types.
    pub detail: String,
    /// HTTP location, external field name, and any nested fields or indices.
    pub path: Vec<PathSegment>,
}

fn field_name(segment: &PathSegment) -> Option<&str> {
    match segment {
        PathSegment::Field(name) => Some(name),
        PathSegment::OwnedField(name) => Some(name),
        PathSegment::Index(_) => None,
    }
}

fn nested_type(mut ty: Type, path: &[PathSegment]) -> Option<Type> {
    for segment in path {
        ty = match (non_null(ty), segment) {
            (Type::List(item), PathSegment::Index(_)) => *item,
            (Type::Object(object), field) => {
                object()
                    .fields
                    .iter()
                    .find(|candidate| Some(candidate.name) == field_name(field))?
                    .ty
            }
            _ => return None,
        };
    }
    Some(non_null(ty))
}

fn expected(ty: Type) -> String {
    match non_null(ty) {
        Type::Scalar(Scalar::Int) => {
            "a 32-bit signed integer between -2147483648 and 2147483647".into()
        }
        Type::Scalar(Scalar::Float) => "a finite number".into(),
        Type::Scalar(Scalar::Boolean) => "true or false".into(),
        Type::Scalar(Scalar::String | Scalar::Id) => "a string".into(),
        Type::List(_) => "an array".into(),
        Type::Object(_) => "an object".into(),
        Type::Enum(definition) => format!(
            "one of {}",
            definition
                .values
                .iter()
                .map(|value| format!("{value:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Type::Custom(_) | Type::Nullable(_) => "a valid value".into(),
    }
}

fn subject(location: &str, name: &str, tail: &[PathSegment]) -> String {
    use std::fmt::Write;
    let mut name = name.to_owned();
    for segment in tail {
        match segment {
            PathSegment::Index(index) => write!(name, "[{index}]").expect("writing to String"),
            field => {
                name.push('.');
                name.push_str(field_name(field).expect("field segment"));
            }
        }
    }
    let kind = match location {
        "path" => "Path parameter",
        "query" => "Query parameter",
        "header" => "Request header",
        "argument" => "Argument",
        _ => "Body field",
    };
    format!("{kind} {name:?}")
}

fn detail(error: &InputError, subject: &str, ty: Option<Type>) -> String {
    match error.code() {
        "input_required" => format!("{subject} is required."),
        "input_non_null" => format!("{subject} must not be null."),
        "scalar_type" if matches!(ty, None | Some(Type::Custom(_))) => {
            format!("{subject}: {}", error.message())
        }
        "input_type" | "scalar_type" | "input_enum_value" | "input_int_range" => {
            format!(
                "{subject} must be {}.",
                ty.map_or_else(|| "a valid value".into(), expected)
            )
        }
        "input_duplicate_parameter" | "input_duplicate_field" => {
            format!("{subject} must be supplied only once.")
        }
        "input_unknown_field" => format!("{subject} is not allowed."),
        "input_one_of" => format!("{subject} must contain exactly one non-null field."),
        "invalid_json" => format!("{subject} must contain valid JSON."),
        _ => format!("{subject}: {}", error.message()),
    }
}

/// Describe a tool input failure using argument names and JSON types.
#[must_use]
pub fn argument_message(error: &InputError, variables: &[gqlift::contract::Variable]) -> String {
    let Some(name) = error.path().first().and_then(field_name) else {
        return error.message().into_owned();
    };
    if error.code() == "input_unknown_variable" {
        return format!("Unknown argument {name:?}.");
    }
    let tail = &error.path()[1..];
    let ty = variables
        .iter()
        .find(|variable| variable.name == name)
        .and_then(|variable| nested_type(variable.ty, tail));
    detail(error, &subject("argument", name, tail), ty)
}

impl super::ObjectInput {
    /// Strip the flat argument root before allocating a tool diagnostic.
    #[doc(hidden)]
    #[must_use]
    pub fn argument_tail(self, error: &InputError) -> Option<&[PathSegment]> {
        let (first, tail) = error.path().split_first()?;
        (field_name(first) == Some(self.name())).then_some(tail)
    }

    /// Return the message and input path for a tool with flat arguments.
    ///
    /// If the path starts with this variable's name, remove it so the path
    /// matches the fields the client sent. Otherwise, keep the original message
    /// and path.
    #[must_use]
    pub fn argument_diagnostic(self, error: &InputError) -> (String, &[PathSegment]) {
        let Some(tail) = self.argument_tail(error) else {
            return (error.message().into_owned(), error.path());
        };
        let label = tail.first().and_then(field_name).map_or_else(
            || "Arguments".into(),
            |name| subject("argument", name, &tail[1..]),
        );
        (
            detail(error, &label, nested_type(self.variable.ty, tail)),
            tail,
        )
    }
}

impl<O: OperationType> Endpoint<O> {
    /// Describe an input failure using HTTP locations and external binding names.
    /// The original code, variable path, type context, and private cause remain intact
    /// on `error` for other transports and application diagnostics.
    #[must_use]
    pub fn input_diagnostic(&self, error: &InputError) -> InputDiagnostic {
        let mut diagnostic = InputDiagnostic {
            code: error.code(),
            detail: error.message().into_owned(),
            path: error.path().to_vec(),
        };
        if error.code() == "variables_object" {
            diagnostic.code = "body_object";
            diagnostic.detail = "Request body must be a JSON object.".into();
        } else if error.code() == "input_unknown_parameter" {
            let location = error.path().first().and_then(field_name).unwrap_or("body");
            let name = error.path().get(1).and_then(field_name).unwrap_or("");
            diagnostic.detail = format!(
                "Unknown {location} {} {name:?}.",
                if location == "body" {
                    "field"
                } else {
                    "parameter"
                }
            );
        } else if let Some(parameter) = error.path().first().and_then(field_name).and_then(|name| {
            self.parameters
                .iter()
                .find(|parameter| parameter.variable.name == name)
        }) {
            let tail = &error.path()[1..];
            if parameter.source == gqlift_http_contract::Source::BodyRoot {
                let label = tail.first().and_then(field_name).map_or_else(
                    || "Request body".into(),
                    |name| subject("body", name, &tail[1..]),
                );
                diagnostic.detail = detail(error, &label, nested_type(parameter.variable.ty, tail));
                diagnostic.path[0] = PathSegment::Field("body");
                return diagnostic;
            }
            diagnostic.detail = detail(
                error,
                &subject(parameter.source.location(), &parameter.name, tail),
                nested_type(parameter.variable.ty, tail),
            );
            diagnostic.path[0] = PathSegment::OwnedField(parameter.name.clone());
            diagnostic
                .path
                .insert(0, PathSegment::Field(parameter.source.location()));
        }
        diagnostic
    }
}
