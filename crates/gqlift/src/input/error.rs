//! Input diagnostics and structured conversion causes.

use std::{borrow::Cow, fmt::Write as _};

use snafu::Snafu;

use crate::PathSegment;

/// The input path and declared variable type shared by input failures.
#[derive(Clone, Debug, Default)]
pub struct InputContext {
    path: Vec<PathSegment>,
    variable_type: Option<String>,
}

/// Input failure. Variable failures prevent execution; argument failures affect
/// only the selected field and participate in normal output null propagation.
/// Each variant describes a failure; only conversion and type mismatch failures
/// have underlying causes. Use [`Self::code`] and [`Self::path`] for metadata.
#[derive(Clone, Debug, Snafu)]
pub enum InputError {
    /// A required input value is missing.
    #[snafu(display("{}", context.describe("was not provided")))]
    Required {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// A non-null input cannot accept null.
    #[snafu(display("{}", context.describe("must not be null")))]
    NonNull {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The value does not name a member of the input enum.
    #[snafu(display("{}", context.describe("has an unknown enum value")))]
    EnumValue {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// GraphQL Int values must be 32-bit signed integers.
    #[snafu(display("{}", context.describe("must be a 32-bit signed integer")))]
    IntRange {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The input object does not declare this field.
    #[snafu(display("{}", context.describe("contains an unknown field")))]
    UnknownField {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// Input object fields must be unique.
    #[snafu(display("{}", context.describe("contains a duplicate field")))]
    DuplicateField {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// A one-of input requires exactly one non-null field.
    #[snafu(display("{}", context.describe("must provide exactly one non-null field")))]
    OneOf {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The operation does not declare this variable.
    #[snafu(display("{}", context.describe("was not declared by the operation")))]
    UnknownVariable {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// Variables must be provided as an object.
    #[snafu(display("Variables must be provided as an object."))]
    VariablesObject {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// Input must be valid JSON.
    #[snafu(display("Input must be valid JSON."))]
    InvalidJson {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The input default value is missing.
    #[snafu(display("{}", context.describe("is missing its default value")))]
    MissingDefault {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The value is outside the scalar's supported range.
    #[snafu(display("{}", context.describe("is outside the scalar's supported range")))]
    ScalarRange {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The operation plan does not match this schema.
    #[snafu(display("The operation plan does not match this schema."))]
    SchemaMismatch {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The operation directive is not supported.
    #[snafu(display("The operation directive is not supported."))]
    UnsupportedOperationDirective {
        /// Input path and declared variable type.
        context: InputContext,
    },
    /// The value has the wrong input type, without further type information.
    #[snafu(display("{}", context.describe("has an invalid value")))]
    Type {
        /// Input path and declared variable type.
        context: InputContext,
        /// Stable diagnostic code (`input_type` or `scalar_type`).
        code: &'static str,
    },
    /// A known expected type does not accept the received value kind.
    #[snafu(display("{}", context.describe("has an invalid value")))]
    TypeMismatch {
        /// Input path and declared variable type.
        context: InputContext,
        /// Expected GraphQL type and actual input kind.
        source: Box<InputTypeMismatch>,
    },
    /// A codec or input binding failed, retaining its original cause.
    #[snafu(display("{}", context.describe("has an invalid value")))]
    Conversion {
        /// Input path and declared variable type.
        context: InputContext,
        /// Stable diagnostic code supplied by the conversion.
        code: &'static str,
        /// Public conversion explanation and private original cause.
        source: crate::ResolverError,
    },
    /// An application-defined input failure.
    #[snafu(display("{}", context.describe("is invalid")))]
    Invalid {
        /// Input path and declared variable type.
        context: InputContext,
        /// Application diagnostic code.
        code: &'static str,
    },
}

/// Expected GraphQL type and received kind, boxed to keep input errors small.
#[derive(Clone, Debug, Snafu)]
#[snafu(display("Expected value of type {expected}, found {actual}."))]
pub struct InputTypeMismatch {
    /// Expected GraphQL type, including list and nullability markers.
    pub expected: String,
    /// Received kind, such as `an integer`, without disclosing the value.
    pub actual: &'static str,
}

impl InputError {
    /// Construct a failure without a path or underlying conversion cause.
    #[must_use]
    pub fn new(code: &'static str) -> Self {
        let context = InputContext::default();
        match code {
            "input_required" => Self::Required { context },
            "input_non_null" => Self::NonNull { context },
            "input_enum_value" => Self::EnumValue { context },
            "input_int_range" => Self::IntRange { context },
            "input_unknown_field" => Self::UnknownField { context },
            "input_duplicate_field" => Self::DuplicateField { context },
            "input_one_of" => Self::OneOf { context },
            "input_unknown_variable" => Self::UnknownVariable { context },
            "variables_object" => Self::VariablesObject { context },
            "invalid_json" => Self::InvalidJson { context },
            "input_missing_default" => Self::MissingDefault { context },
            "scalar_range" => Self::ScalarRange { context },
            "schema_mismatch" => Self::SchemaMismatch { context },
            "unsupported_operation_directive" => Self::UnsupportedOperationDirective { context },
            "input_type" | "scalar_type" => Self::Type { context, code },
            _ => Self::Invalid { context, code },
        }
    }

    /// Stable public diagnostic code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Required { .. } => "input_required",
            Self::NonNull { .. } => "input_non_null",
            Self::EnumValue { .. } => "input_enum_value",
            Self::IntRange { .. } => "input_int_range",
            Self::UnknownField { .. } => "input_unknown_field",
            Self::DuplicateField { .. } => "input_duplicate_field",
            Self::OneOf { .. } => "input_one_of",
            Self::UnknownVariable { .. } => "input_unknown_variable",
            Self::VariablesObject { .. } => "variables_object",
            Self::InvalidJson { .. } => "invalid_json",
            Self::MissingDefault { .. } => "input_missing_default",
            Self::ScalarRange { .. } => "scalar_range",
            Self::SchemaMismatch { .. } => "schema_mismatch",
            Self::UnsupportedOperationDirective { .. } => "unsupported_operation_directive",
            Self::TypeMismatch { .. } => "input_type",
            Self::Type { code, .. }
            | Self::Conversion { code, .. }
            | Self::Invalid { code, .. } => code,
        }
    }

    /// Variable or argument name followed by nested fields and list indices.
    #[must_use]
    pub fn path(&self) -> &[PathSegment] {
        &self.context().path
    }

    fn context(&self) -> &InputContext {
        match self {
            Self::Required { context, .. }
            | Self::NonNull { context, .. }
            | Self::EnumValue { context, .. }
            | Self::IntRange { context, .. }
            | Self::UnknownField { context, .. }
            | Self::DuplicateField { context, .. }
            | Self::OneOf { context, .. }
            | Self::UnknownVariable { context, .. }
            | Self::VariablesObject { context, .. }
            | Self::InvalidJson { context, .. }
            | Self::MissingDefault { context, .. }
            | Self::ScalarRange { context, .. }
            | Self::SchemaMismatch { context, .. }
            | Self::UnsupportedOperationDirective { context, .. }
            | Self::Type { context, .. }
            | Self::TypeMismatch { context, .. }
            | Self::Conversion { context, .. }
            | Self::Invalid { context, .. } => context,
        }
    }

    fn context_mut(&mut self) -> &mut InputContext {
        match self {
            Self::Required { context, .. }
            | Self::NonNull { context, .. }
            | Self::EnumValue { context, .. }
            | Self::IntRange { context, .. }
            | Self::UnknownField { context, .. }
            | Self::DuplicateField { context, .. }
            | Self::OneOf { context, .. }
            | Self::UnknownVariable { context, .. }
            | Self::VariablesObject { context, .. }
            | Self::InvalidJson { context, .. }
            | Self::MissingDefault { context, .. }
            | Self::ScalarRange { context, .. }
            | Self::SchemaMismatch { context, .. }
            | Self::UnsupportedOperationDirective { context, .. }
            | Self::Type { context, .. }
            | Self::TypeMismatch { context, .. }
            | Self::Conversion { context, .. }
            | Self::Invalid { context, .. } => context,
        }
    }

    pub(crate) fn from_resolver(code: &'static str, source: crate::ResolverError) -> Self {
        Self::Conversion {
            context: InputContext::default(),
            code,
            source,
        }
    }

    /// Retain a custom scalar conversion failure and its input path.
    #[must_use]
    pub fn from_scalar(error: crate::scalar::Error) -> Self {
        let (path, cause) = error.path_and_reason();
        let mut failure = Self::from_resolver(
            error.code(),
            crate::ResolverError::builder()
                .code(error.code())
                .message(cause.to_string())
                .source(error)
                .build(),
        );
        failure.context_mut().path = path;
        failure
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
        Self::TypeMismatch {
            context: InputContext::default(),
            source: Box::new(InputTypeMismatch {
                expected: crate::wiring::input::TypeDisplay(ty).to_string(),
                actual,
            }),
        }
    }

    pub(crate) fn with_expected_type(mut self, ty: &dyn crate::wiring::input::TypeShape) -> Self {
        // Nullable coercion delegates to the inner type. Keep its nullability
        // at this level, without replacing a nested field's type.
        if self.path().is_empty()
            && let Self::TypeMismatch { source, .. } = &mut self
        {
            source.expected = crate::wiring::input::TypeDisplay(ty).to_string();
        }
        self
    }

    pub(crate) fn for_variable(mut self, ty: &dyn crate::wiring::input::TypeShape) -> Self {
        self.context_mut().variable_type = Some(crate::wiring::input::TypeDisplay(ty).to_string());
        self
    }

    /// Prepend an input field name or list index while retaining the cause.
    #[must_use]
    pub fn under(mut self, segment: PathSegment) -> Self {
        self.context_mut().path.insert(0, segment);
        self
    }

    /// Public codec explanation, or the input diagnostic with type mismatch details.
    #[must_use]
    pub fn message(&self) -> Cow<'_, str> {
        match self {
            Self::Conversion { source, .. } => Cow::Borrowed(source.message()),
            Self::TypeMismatch { source, .. } => Cow::Owned(format!("{self} {source}")),
            _ => Cow::Owned(self.to_string()),
        }
    }

    /// Use the failure reason when an argument becomes a field error.
    /// Scalar conversion failures retain their shared payload and cause.
    #[must_use]
    pub fn resolver_error(&self) -> crate::ResolverError {
        if let Self::Conversion { source, .. } = self {
            return source.clone();
        }
        let reason = match self {
            Self::Required { .. } => "A required input value is missing.",
            Self::NonNull { .. } => "A non-null input cannot accept null.",
            Self::EnumValue { .. } => "The value does not name a member of the input enum.",
            Self::IntRange { .. } => "GraphQL Int values must be 32-bit signed integers.",
            Self::UnknownField { .. } => "The input object does not declare this field.",
            Self::DuplicateField { .. } => "Input object fields must be unique.",
            Self::OneOf { .. } => "A one-of input requires exactly one non-null field.",
            Self::UnknownVariable { .. } => "The operation does not declare this variable.",
            Self::VariablesObject { .. } => "Variables must be provided as an object.",
            Self::InvalidJson { .. } => "Input must be valid JSON.",
            Self::MissingDefault { .. } => "The input default value is missing.",
            Self::ScalarRange { .. } => "The value is outside the scalar's supported range.",
            Self::SchemaMismatch { .. } => "The operation plan does not match this schema.",
            Self::UnsupportedOperationDirective { .. } => {
                "The operation directive is not supported."
            }
            Self::Type { .. } => "The value does not match the expected input type.",
            Self::Invalid { .. } => "The input value is invalid.",
            Self::TypeMismatch { source, .. } => {
                return crate::ResolverError::new(source.to_string(), self.code());
            }
            Self::Conversion { .. } => {
                unreachable!("conversion errors return their retained resolver error")
            }
        };
        crate::ResolverError::new(reason, self.code())
    }
}

impl InputContext {
    fn describe(&self, reason: &str) -> String {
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
impl crate::error::ResolverErrorConversion for EnumParseError {
    fn into_resolver_error(self) -> crate::ResolverError {
        crate::ResolverError::builder()
            .message(format!("Invalid value for enum {}.", self.enum_name))
            .code("enum_value")
            .source(self)
            .build()
    }
}
