//! Native input encoding and typed decoding after validation.

use std::borrow::Cow;

use super::{Input, InputError, InputErrorKind, Value};
use crate::PathSegment;

/// Conversion of generated native variable fields to shared input values.
pub trait IntoInput<'a> {
    fn into_input(self) -> Value<'a>;
}
impl<'a> IntoInput<'a> for Cow<'a, str> {
    fn into_input(self) -> Value<'a> {
        Value::Text(self)
    }
}
impl<'a> IntoInput<'a> for i32 {
    fn into_input(self) -> Value<'a> {
        Value::Int(self.into())
    }
}
impl<'a> IntoInput<'a> for f64 {
    fn into_input(self) -> Value<'a> {
        Value::Float(self)
    }
}
impl<'a> IntoInput<'a> for bool {
    fn into_input(self) -> Value<'a> {
        Value::Boolean(self)
    }
}
impl<'a, T: IntoInput<'a>> IntoInput<'a> for Option<T> {
    fn into_input(self) -> Value<'a> {
        self.map_or(Value::Null, IntoInput::into_input)
    }
}
impl<'a, T: IntoInput<'a>> IntoInput<'a> for Vec<T> {
    fn into_input(self) -> Value<'a> {
        Value::List(self.into_iter().map(IntoInput::into_input).collect())
    }
}
impl<'a, T: IntoInput<'a>> IntoInput<'a> for Box<T> {
    fn into_input(self) -> Value<'a> {
        (*self).into_input()
    }
}

/// Typed decoding after shared validation; generated types match their descriptors.
pub trait Decode<'a>: Sized {
    fn decode(value: Value<'a>) -> Self;
}
impl<'a> Decode<'a> for Cow<'a, str> {
    fn decode(value: Value<'a>) -> Self {
        if let Value::Text(value) = value {
            value
        } else {
            panic!("validated text")
        }
    }
}
impl<'a> Decode<'a> for i32 {
    fn decode(value: Value<'a>) -> Self {
        if let Value::Int(value) = value {
            value.try_into().expect("validated Int range")
        } else {
            panic!("validated Int")
        }
    }
}
impl<'a> Decode<'a> for f64 {
    fn decode(value: Value<'a>) -> Self {
        if let Value::Float(value) | Value::FloatLiteral(value) = value {
            value
        } else {
            panic!("validated Float")
        }
    }
}
impl<'a> Decode<'a> for bool {
    fn decode(value: Value<'a>) -> Self {
        if let Value::Boolean(value) = value {
            value
        } else {
            panic!("validated Boolean")
        }
    }
}
impl<'a, T: Decode<'a>> Decode<'a> for Option<T> {
    fn decode(value: Value<'a>) -> Self {
        if matches!(value, Value::Null) {
            None
        } else {
            Some(T::decode(value))
        }
    }
}
impl<'a, T: Decode<'a>> Decode<'a> for Vec<T> {
    fn decode(value: Value<'a>) -> Self {
        if let Value::List(values) = value {
            values.into_iter().map(T::decode).collect()
        } else {
            panic!("validated list")
        }
    }
}
impl<'a, T: Decode<'a>> Decode<'a> for Box<T> {
    fn decode(value: Value<'a>) -> Self {
        Box::new(T::decode(value))
    }
}
/// Decode a nullable argument, retaining omission.
pub fn optional<'a, T: Decode<'a>>(value: Input<Value<'a>>) -> Input<T> {
    value.map(T::decode)
}
/// Decode a nullable argument whose schema default has removed omission.
///
/// # Errors
/// Returns an argument error if coercion left the argument missing.
pub fn defaulted<'a, T: Decode<'a>>(
    name: &'static str,
    value: Input<Value<'a>>,
) -> Result<Option<T>, InputError> {
    match value {
        Input::Value(value) => Ok(Some(T::decode(value))),
        Input::Null => Ok(None),
        Input::Missing => {
            Err(InputError::new(InputErrorKind::MissingDefault).under(PathSegment::Field(name)))
        }
    }
}
/// Decode a required argument after descriptor validation.
#[must_use]
pub fn required<'a, T: Decode<'a>>(value: Input<Value<'a>>) -> T {
    match value {
        Input::Value(value) => T::decode(value),
        _ => panic!("validated required argument"),
    }
}
