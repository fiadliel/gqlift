//! Input diagnostics and structured conversion causes.

use std::{borrow::Cow, fmt::Write as _};

use snafu::Snafu;

use crate::PathSegment;

/// Input failure. Variable failures prevent execution; argument failures affect
/// only the selected field and participate in normal output null propagation.
#[derive(Clone, Debug, Snafu)]
#[snafu(display("{}", self.description()))]
pub struct InputError {
    /// Stable public diagnostic code.
    pub code: &'static str,
    /// Variable or argument name followed by nested object fields and list indices.
    pub path: Vec<PathSegment>,
    /// Input failure reason or retained scalar conversion cause.
    pub(crate) source: InputFailure,
    pub(crate) variable_type: Option<String>,
}

impl InputError {
    /// Construct a diagnostic without a path or underlying conversion cause.
    #[must_use]
    pub fn new(code: &'static str) -> Self {
        Self {
            code,
            path: Vec::new(),
            source: InputFailure::from_code(code),
            variable_type: None,
        }
    }

    /// Retain a custom scalar conversion failure and its input path.
    #[must_use]
    pub fn from_scalar(error: crate::scalar::Error) -> Self {
        let (path, cause) = error.path_and_reason();
        Self {
            code: error.code(),
            path,
            source: crate::ResolverError::builder()
                .code(error.code())
                .message(cause.to_string())
                .source(error)
                .build()
                .into(),
            variable_type: None,
        }
    }

    pub(crate) fn type_mismatch(
        ty: &dyn crate::wiring::input::TypeShape,
        value: &crate::input::Value<'_>,
    ) -> Self {
        use crate::input::Value;

        let actual = match value {
            Value::Null => "null",
            Value::Text(_) | Value::StringLiteral(_) => "a string",
            Value::Enum(_) => "an enum value",
            Value::Int(_) | Value::IntegerText(_) => "an integer",
            Value::Float(_) | Value::FloatLiteral(_) => "a float",
            Value::Boolean(_) => "a Boolean",
            Value::List(_) => "a list",
            Value::Object(_) => "an object",
            Value::Invalid => "an invalid input value",
            Value::Cached(_) => "a scalar value",
        };
        Self {
            source: InputFailure::TypeMismatch {
                source: Box::new(TypeMismatch {
                    expected: crate::wiring::input::TypeDisplay(ty).to_string(),
                    actual,
                }),
            },
            ..Self::new("input_type")
        }
    }

    pub(crate) fn with_expected_type(mut self, ty: &dyn crate::wiring::input::TypeShape) -> Self {
        // Nullable coercion delegates to the inner type. Keep its nullability
        // in a mismatch at this level, without replacing a nested field's type.
        if self.path.is_empty()
            && let InputFailure::TypeMismatch { source } = &mut self.source
        {
            source.expected = crate::wiring::input::TypeDisplay(ty).to_string();
        }
        self
    }

    pub(crate) fn for_variable(mut self, ty: &dyn crate::wiring::input::TypeShape) -> Self {
        self.variable_type = Some(crate::wiring::input::TypeDisplay(ty).to_string());
        self
    }

    fn description(&self) -> String {
        let reason = match self.code {
            "input_required" => "was not provided",
            "input_non_null" => "must not be null",
            "input_type" | "scalar_type" => "has an invalid value",
            "input_enum_value" => "has an unknown enum value",
            "input_int_range" => "must be a 32-bit signed integer",
            "input_unknown_field" => "contains an unknown field",
            "input_duplicate_field" => "contains a duplicate field",
            "input_one_of" => "must provide exactly one non-null field",
            "input_unknown_variable" => "was not declared by the operation",
            "variables_object" => return "Variables must be provided as an object.".to_owned(),
            "invalid_json" => return "Input must be valid JSON.".to_owned(),
            _ => "is invalid",
        };
        let mut message = String::new();
        let mut path = self.path.as_slice();
        if let (Some(ty), [name, rest @ ..]) = (&self.variable_type, path) {
            match name {
                PathSegment::Index(index) => write!(message, "Variable at index {index}"),
                field => write!(
                    message,
                    "Variable ${}",
                    field.field_name().expect("field segment")
                ),
            }
            .unwrap();
            write!(message, " of type {ty}").unwrap();
            path = rest;
        } else {
            message.push_str("Input");
        }
        write!(message, " {reason}").unwrap();
        if !path.is_empty() {
            message.push_str(" at ");
            for (index, segment) in path.iter().enumerate() {
                match segment {
                    PathSegment::Index(index) => write!(message, "[{index}]").unwrap(),
                    field => {
                        if index != 0 {
                            message.push('.');
                        }
                        message.push_str(field.field_name().expect("field segment"));
                    }
                }
            }
        }
        message.push('.');
        message
    }

    /// Prepend an input field name or list index while retaining the cause.
    #[must_use]
    pub fn under(mut self, segment: PathSegment) -> Self {
        self.path.insert(0, segment);
        self
    }

    /// Public codec explanation, or the input diagnostic, path, and type mismatch details.
    #[must_use]
    pub fn message(&self) -> Cow<'_, str> {
        match &self.source {
            InputFailure::Resolver { source } => Cow::Borrowed(source.message()),
            InputFailure::TypeMismatch { .. } => Cow::Owned(format!("{self} {}", self.source)),
            _ => Cow::Owned(self.to_string()),
        }
    }

    /// Use the failure reason when an argument becomes a field error.
    /// Scalar conversion failures retain their shared payload and cause.
    #[must_use]
    pub fn resolver_error(&self) -> crate::ResolverError {
        match &self.source {
            InputFailure::Resolver { source } => source.clone(),
            reason => crate::ResolverError::new(reason.to_string(), self.code),
        }
    }
}

/// Reasons for input failures, beneath variable and path context.
#[derive(Clone, Debug, Snafu)]
pub(crate) enum InputFailure {
    #[snafu(display("A required input value is missing."))]
    Required,
    #[snafu(display("A non-null input cannot accept null."))]
    NonNull,
    #[snafu(display("The value does not match the expected input type."))]
    Type,
    #[snafu(transparent)]
    TypeMismatch { source: Box<TypeMismatch> },
    #[snafu(display("The value does not name a member of the input enum."))]
    EnumValue,
    #[snafu(display("GraphQL Int values must be 32-bit signed integers."))]
    IntRange,
    #[snafu(display("The input object does not declare this field."))]
    UnknownField,
    #[snafu(display("Input object fields must be unique."))]
    DuplicateField,
    #[snafu(display("A one-of input requires exactly one non-null field."))]
    OneOf,
    #[snafu(display("The operation does not declare this variable."))]
    UnknownVariable,
    #[snafu(display("Variables must be provided as an object."))]
    VariablesObject,
    #[snafu(display("Input must be valid JSON."))]
    InvalidJson,
    #[snafu(display("The input default value is missing."))]
    MissingDefault,
    #[snafu(display("The value is outside the scalar's supported range."))]
    ScalarRange,
    #[snafu(display("The operation plan does not match this schema."))]
    SchemaMismatch,
    #[snafu(display("The operation directive is not supported."))]
    UnsupportedOperationDirective,
    #[snafu(display("The input value is invalid."))]
    Other,
    #[snafu(transparent)]
    Resolver { source: crate::ResolverError },
}

/// Expected GraphQL type and received kind, boxed to keep input errors small.
#[derive(Clone, Debug, Snafu)]
#[snafu(display("Expected value of type {expected}, found {actual}."))]
pub(crate) struct TypeMismatch {
    expected: String,
    actual: &'static str,
}

impl InputFailure {
    fn from_code(code: &str) -> Self {
        match code {
            "input_required" => Self::Required,
            "input_non_null" => Self::NonNull,
            "input_type" | "scalar_type" => Self::Type,
            "input_enum_value" => Self::EnumValue,
            "input_int_range" => Self::IntRange,
            "input_unknown_field" => Self::UnknownField,
            "input_duplicate_field" => Self::DuplicateField,
            "input_one_of" => Self::OneOf,
            "input_unknown_variable" => Self::UnknownVariable,
            "variables_object" => Self::VariablesObject,
            "invalid_json" => Self::InvalidJson,
            "input_missing_default" => Self::MissingDefault,
            "scalar_range" => Self::ScalarRange,
            "schema_mismatch" => Self::SchemaMismatch,
            "unsupported_operation_directive" => Self::UnsupportedOperationDirective,
            _ => Self::Other,
        }
    }
}

/// A value that does not name a member of a generated GraphQL enum.
///
/// Converts to [`crate::ResolverError`] for `?` inside resolvers, with code
/// `enum_value` and a public message naming the enum. The rejected value stays
/// in the retained source error and is not included in the public message.
#[derive(Clone, Debug, PartialEq, Eq, Snafu)]
#[snafu(display("Unknown value {value:?} for enum {enum_name}."))]
pub struct EnumParseError {
    /// Original GraphQL enum type name.
    pub enum_name: &'static str,
    /// Rejected input, retained for application diagnostics.
    pub value: String,
}
impl EnumParseError {
    /// Retain an invalid enum name and its original input.
    #[must_use]
    pub fn new(enum_name: &'static str, value: &str) -> Self {
        EnumParseSnafu { enum_name, value }.build()
    }
}

#[diagnostic::do_not_recommend]
impl crate::error::__ResolverErrorConversion for EnumParseError {
    fn into_resolver_error(self) -> crate::ResolverError {
        crate::ResolverError::builder()
            .message(format!("Invalid value for enum {}.", self.enum_name))
            .code("enum_value")
            .source(self)
            .build()
    }
}
