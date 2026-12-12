//! Input diagnostics and structured conversion causes.

use std::{borrow::Cow, fmt::Write as _};

use snafu::Snafu;

use crate::PathSegment;

/// Input failure. Variable failures prevent execution; argument failures affect
/// only the selected field and participate in normal output null propagation.
///
/// Built-in failures are described by an [`InputErrorKind`]; application input
/// failures use [`Self::invalid`] with their own code. Read the stable code with
/// [`Self::code`] and the nested input path with [`Self::path`].
#[derive(Clone, Debug)]
pub struct InputError {
    kind: InputErrorKind,
    path: Vec<PathSegment>,
    variable_type: Option<String>,
}

/// The reason an input value was rejected.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum InputErrorKind {
    /// A required input value is missing.
    Required,
    /// A non-null input cannot accept null.
    NonNull,
    /// The value does not name a member of the input enum.
    EnumValue,
    /// GraphQL Int values must be 32-bit signed integers.
    IntRange,
    /// The input object does not declare this field.
    UnknownField,
    /// Input object fields must be unique.
    DuplicateField,
    /// A one-of input requires exactly one non-null field.
    OneOf,
    /// The operation does not declare this variable.
    UnknownVariable,
    /// Variables must be provided as an object.
    VariablesObject,
    /// Input must be valid JSON.
    InvalidJson,
    /// The input default value is missing.
    MissingDefault,
    /// The value is outside the scalar's supported range.
    ScalarRange,
    /// The value has the wrong kind for a scalar.
    ScalarType,
    /// The operation plan does not match this schema.
    SchemaMismatch,
    /// The operation directive is not supported.
    UnsupportedOperationDirective,
    /// The value has the wrong input type, without further type information.
    Type,
    /// A known expected type does not accept the received value kind.
    TypeMismatch(Box<InputTypeMismatch>),
    /// A codec or input binding failed, retaining its original cause.
    Conversion {
        /// Stable diagnostic code supplied by the conversion.
        code: &'static str,
        /// Public conversion explanation and private original cause.
        source: crate::ResolverError,
    },
    /// An application-defined input failure.
    Invalid {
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

impl InputErrorKind {
    /// Stable public diagnostic code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Required => "input_required",
            Self::NonNull => "input_non_null",
            Self::EnumValue => "input_enum_value",
            Self::IntRange => "input_int_range",
            Self::UnknownField => "input_unknown_field",
            Self::DuplicateField => "input_duplicate_field",
            Self::OneOf => "input_one_of",
            Self::UnknownVariable => "input_unknown_variable",
            Self::VariablesObject => "variables_object",
            Self::InvalidJson => "invalid_json",
            Self::MissingDefault => "input_missing_default",
            Self::ScalarRange => "scalar_range",
            Self::ScalarType => "scalar_type",
            Self::SchemaMismatch => "schema_mismatch",
            Self::UnsupportedOperationDirective => "unsupported_operation_directive",
            Self::Type | Self::TypeMismatch(_) => "input_type",
            Self::Conversion { code, .. } | Self::Invalid { code } => code,
        }
    }

    /// Contextual reason, or a complete message for failures without a path.
    const fn reason(&self) -> Reason {
        match self {
            Self::Required => Reason::Contextual("was not provided"),
            Self::NonNull => Reason::Contextual("must not be null"),
            Self::EnumValue => Reason::Contextual("has an unknown enum value"),
            Self::IntRange => Reason::Contextual("must be a 32-bit signed integer"),
            Self::UnknownField => Reason::Contextual("contains an unknown field"),
            Self::DuplicateField => Reason::Contextual("contains a duplicate field"),
            Self::OneOf => Reason::Contextual("must provide exactly one non-null field"),
            Self::UnknownVariable => Reason::Contextual("was not declared by the operation"),
            Self::VariablesObject => Reason::Complete("Variables must be provided as an object."),
            Self::InvalidJson => Reason::Complete("Input must be valid JSON."),
            Self::MissingDefault => Reason::Contextual("is missing its default value"),
            Self::ScalarRange => Reason::Contextual("is outside the scalar's supported range"),
            Self::SchemaMismatch => {
                Reason::Complete("The operation plan does not match this schema.")
            }
            Self::UnsupportedOperationDirective => {
                Reason::Complete("The operation directive is not supported.")
            }
            Self::Type | Self::ScalarType | Self::TypeMismatch(_) | Self::Conversion { .. } => {
                Reason::Contextual("has an invalid value")
            }
            Self::Invalid { .. } => Reason::Contextual("is invalid"),
        }
    }

    /// Public explanation used when an argument failure becomes a field error.
    const fn public_reason(&self) -> &'static str {
        match self {
            Self::Required => "A required input value is missing.",
            Self::NonNull => "A non-null input cannot accept null.",
            Self::EnumValue => "The value does not name a member of the input enum.",
            Self::IntRange => "GraphQL Int values must be 32-bit signed integers.",
            Self::UnknownField => "The input object does not declare this field.",
            Self::DuplicateField => "Input object fields must be unique.",
            Self::OneOf => "A one-of input requires exactly one non-null field.",
            Self::UnknownVariable => "The operation does not declare this variable.",
            Self::VariablesObject => "Variables must be provided as an object.",
            Self::InvalidJson => "Input must be valid JSON.",
            Self::MissingDefault => "The input default value is missing.",
            Self::ScalarRange => "The value is outside the scalar's supported range.",
            Self::SchemaMismatch => "The operation plan does not match this schema.",
            Self::UnsupportedOperationDirective => "The operation directive is not supported.",
            Self::Type | Self::ScalarType | Self::TypeMismatch(_) | Self::Conversion { .. } => {
                "The value does not match the expected input type."
            }
            Self::Invalid { .. } => "The input value is invalid.",
        }
    }
}

enum Reason {
    Contextual(&'static str),
    Complete(&'static str),
}

impl From<InputErrorKind> for InputError {
    fn from(kind: InputErrorKind) -> Self {
        Self::new(kind)
    }
}

impl InputError {
    /// Construct a built-in failure without a path.
    #[must_use]
    pub const fn new(kind: InputErrorKind) -> Self {
        Self {
            kind,
            path: Vec::new(),
            variable_type: None,
        }
    }

    /// Construct an application-defined failure with its own stable code.
    #[must_use]
    pub const fn invalid(code: &'static str) -> Self {
        Self::new(InputErrorKind::Invalid { code })
    }

    /// The reason this input was rejected.
    #[must_use]
    pub const fn kind(&self) -> &InputErrorKind {
        &self.kind
    }

    /// Stable public diagnostic code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.kind.code()
    }

    /// Variable or argument name followed by nested fields and list indices.
    #[must_use]
    pub fn path(&self) -> &[PathSegment] {
        &self.path
    }

    pub(crate) const fn from_resolver(code: &'static str, source: crate::ResolverError) -> Self {
        Self::new(InputErrorKind::Conversion { code, source })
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
        failure.path = path;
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
            Value::JsonNumber(text) if text.contains(['.', 'e', 'E']) => "a float",
            Value::Int(_) | Value::IntegerText(_) | Value::JsonNumber(_) => "an integer",
            Value::Float(_) | Value::FloatLiteral(_) => "a float",
            Value::Boolean(_) => "a Boolean",
            Value::List(_) => "a list",
            Value::Object(_) => "an object",
            Value::Invalid => "an invalid input value",
            Value::Cached(_) => "a scalar value",
        };
        Self::new(InputErrorKind::TypeMismatch(Box::new(InputTypeMismatch {
            expected: crate::wiring::input::TypeDisplay(ty).to_string(),
            actual,
        })))
    }

    pub(crate) fn with_expected_type(mut self, ty: &dyn crate::wiring::input::TypeShape) -> Self {
        // Nullable coercion delegates to the inner type. Keep its nullability
        // at this level, without replacing a nested field's type.
        if self.path.is_empty()
            && let InputErrorKind::TypeMismatch(mismatch) = &mut self.kind
        {
            mismatch.expected = crate::wiring::input::TypeDisplay(ty).to_string();
        }
        self
    }

    pub(crate) fn for_variable(mut self, ty: &dyn crate::wiring::input::TypeShape) -> Self {
        self.variable_type = Some(crate::wiring::input::TypeDisplay(ty).to_string());
        self
    }

    /// Prepend an input field name or list index while retaining the cause.
    #[must_use]
    pub fn under(mut self, segment: PathSegment) -> Self {
        self.path.insert(0, segment);
        self
    }

    /// Translate a provider's lookup key to the bound variable name, preserving
    /// nested fields, list indices and the original cause.
    #[must_use]
    pub fn rebind_variable(mut self, key: &str, variable: &'static str) -> Self {
        let root = PathSegment::Field(variable);
        match self.path.first_mut() {
            Some(first) if first.field_name() == Some(key) => *first = root,
            _ => self.path.insert(0, root),
        }
        self
    }

    /// Public codec explanation, or the input diagnostic with type mismatch details.
    #[must_use]
    pub fn message(&self) -> Cow<'_, str> {
        match &self.kind {
            InputErrorKind::Conversion { source, .. } => Cow::Borrowed(source.message()),
            InputErrorKind::TypeMismatch(mismatch) => Cow::Owned(format!("{self} {mismatch}")),
            _ => Cow::Owned(self.to_string()),
        }
    }

    /// Append a public GraphQL input error with its code and optional
    /// `extensions.inputPath`. Conversion sources remain private.
    pub fn encode_into(&self, output: &mut Vec<u8>) {
        let mut buffer = crate::wiring::output::Buffer::unbounded(output);
        crate::json::input_error_into(&mut buffer, self).expect("unbounded buffer cannot fail");
    }

    /// Use the failure reason when an argument becomes a field error.
    /// Scalar conversion failures retain their shared payload and cause.
    #[must_use]
    pub fn resolver_error(&self) -> crate::ResolverError {
        match &self.kind {
            InputErrorKind::Conversion { source, .. } => source.clone(),
            InputErrorKind::TypeMismatch(mismatch) => {
                crate::ResolverError::new(mismatch.to_string(), self.code())
            }
            kind => crate::ResolverError::new(kind.public_reason(), self.code()),
        }
    }
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self.kind.reason() {
            Reason::Complete(message) => return f.write_str(message),
            Reason::Contextual(reason) => reason,
        };
        let mut path = self.path.as_slice();
        if let (Some(ty), [name, rest @ ..]) = (&self.variable_type, path) {
            match name {
                PathSegment::Index(index) => write!(f, "Variable at index {index}")?,
                field => write!(
                    f,
                    "Variable ${}",
                    field.field_name().expect("field segment")
                )?,
            }
            write!(f, " of type {ty}")?;
            path = rest;
        } else {
            f.write_str("Input")?;
        }
        write!(f, " {reason}")?;
        if !path.is_empty() {
            f.write_str(" at ")?;
            for (index, segment) in path.iter().enumerate() {
                match segment {
                    PathSegment::Index(index) => write!(f, "[{index}]")?,
                    field => {
                        if index != 0 {
                            f.write_char('.')?;
                        }
                        f.write_str(field.field_name().expect("field segment"))?;
                    }
                }
            }
        }
        f.write_char('.')
    }
}

impl std::error::Error for InputError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            InputErrorKind::TypeMismatch(mismatch) => Some(mismatch.as_ref()),
            InputErrorKind::Conversion { source, .. } => Some(source),
            _ => None,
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
impl crate::error::ResolverErrorConversion for EnumParseError {
    fn into_resolver_error(self) -> crate::ResolverError {
        crate::ResolverError::builder()
            .message(format!("Invalid value for enum {}.", self.enum_name))
            .code("enum_value")
            .source(self)
            .build()
    }
}
