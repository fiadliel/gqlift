//! Completed scalar output and primitive normalization.

use std::borrow::Cow;

use crate::{ResolverError, Result};

/// A normalized scalar or enum leaf retained for response encoding.
///
/// Text can borrow application or request storage. Lists and objects represent
/// opaque custom scalar contents; response topology belongs to the output shapes.
/// Normalization checks numeric ranges and finite floats before encoding.
///
/// This is the completion representation used by generated wiring. Transports
/// supply [`crate::input::Value`]; custom codecs exchange [`crate::scalar::Value`].
#[derive(Debug)]
pub enum Value<'a> {
    /// A GraphQL null.
    Null,
    /// A String or ID.
    Text(Cow<'a, str>),
    /// An enum value, retaining its GraphQL name for serialization.
    Enum(&'static str),
    /// A signed 32-bit GraphQL Int.
    Int(i32),
    /// A custom scalar's signed integer, without the GraphQL Int restriction.
    Int64(i64),
    /// A custom scalar's unsigned integer, without the GraphQL Int restriction.
    UInt64(u64),
    /// A finite GraphQL Float.
    Float(f64),
    /// A GraphQL Boolean.
    Boolean(bool),
    /// An opaque custom scalar's ordered values.
    List(Vec<Value<'a>>),
    /// An opaque custom scalar's object entries in serialization order.
    Object(Vec<(Cow<'a, str>, Value<'a>)>),
}

impl Value<'_> {
    /// Return text, integer, boolean, or enum output for transport metadata.
    /// Floats, objects, lists, and null have no supported text representation.
    #[must_use]
    pub fn primitive_text(&self) -> Option<String> {
        Some(match self {
            Self::Text(value) => value.to_string(),
            Self::Enum(value) => (*value).into(),
            Self::Int(value) => value.to_string(),
            Self::Int64(value) => value.to_string(),
            Self::UInt64(value) => value.to_string(),
            Self::Boolean(value) => value.to_string(),
            Self::Null | Self::Float(_) | Self::List(_) | Self::Object(_) => return None,
        })
    }
}

/// Converts a primitive or enum resolver output to a completed output leaf.
pub trait IntoValue<'a> {
    /// Normalizes the output, rejecting values GraphQL cannot represent.
    ///
    /// # Errors
    /// Returns an error for a nonfinite floating-point value.
    fn into_value(self) -> Result<Value<'a>>;
}

impl<'a> IntoValue<'a> for Cow<'a, str> {
    fn into_value(self) -> Result<Value<'a>> {
        Ok(Value::Text(self))
    }
}

impl<'a> IntoValue<'a> for i32 {
    fn into_value(self) -> Result<Value<'a>> {
        Ok(Value::Int(self))
    }
}

impl<'a> IntoValue<'a> for bool {
    fn into_value(self) -> Result<Value<'a>> {
        Ok(Value::Boolean(self))
    }
}

impl<'a> IntoValue<'a> for f64 {
    fn into_value(self) -> Result<Value<'a>> {
        if self.is_finite() {
            Ok(Value::Float(self))
        } else {
            Err(ResolverError::new(
                "Float values must be finite.",
                "nonfinite_float",
            ))
        }
    }
}

impl<'a, T: IntoValue<'a>> IntoValue<'a> for Option<T> {
    fn into_value(self) -> Result<Value<'a>> {
        self.map_or(Ok(Value::Null), IntoValue::into_value)
    }
}
