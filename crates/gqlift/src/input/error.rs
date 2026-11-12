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
    /// Shared public failure with the optional structured conversion cause.
    pub(crate) source: crate::ResolverError,
    pub(crate) variable_type: Option<String>,
}
impl InputError {
    /// Construct a diagnostic without a path or underlying conversion cause.
    #[must_use]
    pub fn new(code: &'static str) -> Self {
        Self {
            code,
            path: Vec::new(),
            source: crate::ResolverError::from_code(code),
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
                .build(),
            variable_type: None,
        }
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

    /// Public codec explanation, or the input diagnostic and path for kernel errors.
    #[must_use]
    pub fn message(&self) -> Cow<'_, str> {
        if std::error::Error::source(&self.source).is_some() {
            Cow::Borrowed(self.source.message())
        } else {
            Cow::Owned(self.to_string())
        }
    }

    /// Share the failure payload when an argument becomes a field error.
    #[must_use]
    pub fn resolver_error(&self) -> crate::ResolverError {
        self.source.clone()
    }
}

/// A value that does not name a member of a generated GraphQL enum.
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
