//! Custom leaf descriptors and typed conversion through input containers.

use std::{borrow::Cow, marker::PhantomData};

use super::{Input, InputError, InputErrorKind, ScalarCache, Value};
use crate::{PathSegment, scalar};

/// A named custom scalar's shared coercion callback.
#[derive(Clone, Copy, Debug)]
pub struct CustomScalar {
    pub name: &'static str,
    pub validate: for<'a> fn(Value<'a>) -> Result<Value<'a>, InputError>,
}

fn scalar_value<'a>(
    value: Value<'a>,
    scalars: &impl ScalarCache<'a>,
) -> Result<scalar::Value<'a>, InputError> {
    scalar_value_at(value, scalars, 0)
}

fn scalar_value_at<'a>(
    value: Value<'a>,
    scalars: &impl ScalarCache<'a>,
    depth: usize,
) -> Result<scalar::Value<'a>, InputError> {
    Ok(match value.resolve_number() {
        Value::Cached(reference) => {
            let value = scalars.serialize(reference)?;
            // A cached subtree shares the surrounding literal's nesting limit.
            validate_serialized_at(&value, depth).map_err(InputError::from_scalar)?;
            value
        }
        Value::Null => scalar::Value::Null,
        Value::Text(value) | Value::StringLiteral(value) => scalar::Value::String(value),
        Value::Int(value) => scalar::Value::Integer(value),
        Value::IntegerText(value) | Value::JsonNumber(value) => scalar::Value::Integer(
            value
                .parse()
                .map_err(|_| InputError::new(InputErrorKind::ScalarRange))?,
        ),
        Value::Float(value) | Value::FloatLiteral(value) => {
            if !value.is_finite() {
                return Err(InputError::from_scalar(scalar::Error::NonfiniteFloat));
            }
            scalar::Value::Float(value)
        }
        Value::Boolean(value) => scalar::Value::Boolean(value),
        Value::List(values) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(InputError::from_scalar(scalar::Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                }));
            }
            scalar::Value::List(
                values
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| {
                        scalar_value_at(value, scalars, depth + 1)
                            .map_err(|error| error.under(PathSegment::Index(index)))
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        Value::Object(fields) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(InputError::from_scalar(scalar::Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                }));
            }
            scalar::object_keys(&fields).map_err(InputError::from_scalar)?;
            let mut values = Vec::with_capacity(fields.len());
            for (key, value) in fields {
                let value = match value {
                    Input::Missing => continue,
                    Input::Null => scalar::Value::Null,
                    Input::Value(value) => scalar_value_at(value, scalars, depth + 1)
                        .map_err(|error| error.under(PathSegment::OwnedField(key.to_string())))?,
                };
                values.push((key, value));
            }
            scalar::Value::Object(values)
        }
        _ => return Err(InputError::new(InputErrorKind::ScalarType)),
    })
}

fn parse<C: scalar::Scalar>(value: Value<'_>) -> Result<C::Value<'_>, InputError> {
    parse_custom_cached::<C>(value, &super::cache::NoCache)
}

/// Consume a wire scalar once, resolving references inside newly constructed literals.
pub fn parse_custom_cached<'a, C: scalar::Scalar>(
    value: Value<'a>,
    scalars: &impl ScalarCache<'a>,
) -> Result<C::Value<'a>, InputError> {
    if matches!(value, Value::Null) {
        return Err(InputError::from_scalar(scalar::Error::Null));
    }
    let value = value.resolve_number();
    if let Value::Float(value) = value {
        if !value.is_finite() {
            return Err(InputError::from_scalar(scalar::Error::NonfiniteFloat));
        }
        return C::parse_number(value).map_err(InputError::from_scalar);
    }
    C::parse(scalar_value(value, scalars)?).map_err(InputError::from_scalar)
}

/// Serialize a cached variable when it is embedded inside a new scalar literal.
pub fn serialize_custom_cached<C: scalar::Scalar>(
    value: C::Value<'_>,
) -> Result<scalar::Value<'_>, InputError> {
    let value = C::serialize(value).map_err(InputError::from_scalar)?;
    if matches!(value, scalar::Value::Null) {
        return Err(InputError::from_scalar(scalar::Error::Null));
    }
    Ok(value)
}

fn validate_serialized_at(value: &scalar::Value<'_>, depth: usize) -> Result<(), scalar::Error> {
    match value {
        scalar::Value::Float(value) if !value.is_finite() => {
            return Err(scalar::Error::NonfiniteFloat);
        }
        scalar::Value::List(values) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(scalar::Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                });
            }
            for (index, value) in values.iter().enumerate() {
                validate_serialized_at(value, depth + 1)
                    .map_err(|error| error.under(PathSegment::Index(index)))?;
            }
        }
        scalar::Value::Object(fields) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(scalar::Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                });
            }
            scalar::object_keys(fields)?;
            for (key, value) in fields {
                validate_serialized_at(value, depth + 1)
                    .map_err(|error| error.under(PathSegment::OwnedField(key.to_string())))?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn wire(value: scalar::Value<'_>) -> Result<Value<'_>, InputError> {
    wire_at(value, 0)
}

fn wire_at(value: scalar::Value<'_>, depth: usize) -> Result<Value<'_>, InputError> {
    Ok(match value {
        scalar::Value::Null => Value::Null,
        scalar::Value::String(value) => Value::Text(value),
        scalar::Value::Integer(value) => Value::Int(value),
        scalar::Value::Float(value) if value.is_finite() => Value::Float(value),
        scalar::Value::Float(_) => {
            return Err(InputError::from_scalar(scalar::Error::NonfiniteFloat));
        }
        scalar::Value::Boolean(value) => Value::Boolean(value),
        scalar::Value::List(values) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(InputError::from_scalar(scalar::Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                }));
            }
            Value::List(
                values
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| {
                        wire_at(value, depth + 1)
                            .map_err(|error| error.under(PathSegment::Index(index)))
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        scalar::Value::Object(fields) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(InputError::from_scalar(scalar::Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                }));
            }
            scalar::object_keys(&fields).map_err(InputError::from_scalar)?;
            Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| {
                        let value = wire_at(value, depth + 1).map_err(|error| {
                            error.under(PathSegment::OwnedField(key.to_string()))
                        })?;
                        Ok((key, Input::Value(value)))
                    })
                    .collect::<Result<_, InputError>>()?,
            )
        }
    })
}

// Normalize integer digits once while retaining transport/literal float kinds.
fn prepare(value: &mut Value<'_>, depth: usize) -> Result<(), InputError> {
    if depth == crate::scalars::serde_json::MAX_DEPTH
        && matches!(value, Value::List(_) | Value::Object(_))
    {
        return Err(InputError::from_scalar(scalar::Error::Custom {
            source: Box::new(crate::scalars::serde_json::NestingLimit),
        }));
    }
    if matches!(value, Value::JsonNumber(_)) {
        *value = std::mem::replace(value, Value::Invalid).resolve_number();
    }
    match value {
        Value::IntegerText(text) | Value::JsonNumber(text) => {
            *value = Value::Int(
                text.parse()
                    .map_err(|_| InputError::new(InputErrorKind::ScalarRange))?,
            );
        }
        Value::List(values) => {
            for (index, value) in values.iter_mut().enumerate() {
                prepare(value, depth + 1)
                    .map_err(|error| error.under(PathSegment::Index(index)))?;
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                if let Input::Value(value) = value {
                    prepare(value, depth + 1)
                        .map_err(|error| error.under(PathSegment::OwnedField(key.to_string())))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

// Container storage is copied for validation; text and keys retain their buffers.
fn borrowed<'a>(value: &'a Value<'_>) -> Value<'a> {
    match value {
        Value::Null => Value::Null,
        Value::Text(text) => Value::Text(Cow::Borrowed(text)),
        Value::StringLiteral(text) => Value::StringLiteral(Cow::Borrowed(text)),
        Value::Enum(text) => Value::Enum(Cow::Borrowed(text)),
        Value::IntegerText(text) => Value::IntegerText(Cow::Borrowed(text)),
        Value::JsonNumber(text) => Value::JsonNumber(Cow::Borrowed(text)),
        Value::Int(value) => Value::Int(*value),
        Value::Float(value) => Value::Float(*value),
        Value::FloatLiteral(value) => Value::FloatLiteral(*value),
        Value::Boolean(value) => Value::Boolean(*value),
        Value::List(values) => Value::List(values.iter().map(borrowed).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, value)| (Cow::Borrowed(key.as_ref()), value.as_ref().map(borrowed)))
                .collect(),
        ),
        Value::Invalid => Value::Invalid,
        Value::Cached(reference) => Value::Cached(*reference),
    }
}

/// Validate a custom leaf, preserving float literal kinds and borrowed text.
pub fn validate<C: scalar::Scalar>(mut value: Value<'_>) -> Result<Value<'_>, InputError> {
    prepare(&mut value, 0)?;
    // Standalone coercion retains wire values. Generated binding uses typed
    // scalar columns and consumes the wire value through parse_custom_cached.
    parse::<C>(borrowed(&value))?;
    Ok(value)
}

/// Typed conversion adapter for standalone wire values and generated native inputs.
///
/// `decode` accepts wire values, not binding-local `Value::Cached` references.
/// Those require `CachedDecode` with the originating store; mixing the protocols
/// is an internal binding invariant violation.
pub trait Codec<'a> {
    type Native;
    type Coerced;
    fn encode(value: Self::Native) -> Result<Value<'a>, InputError>;
    fn decode(value: Value<'a>) -> Result<Self::Coerced, InputError>;
}

/// Adapter for existing built-in and enum conversion traits.
pub struct Builtin<N, V = N>(PhantomData<fn() -> (N, V)>);
impl<'a, N: super::IntoInput<'a>, V: super::Decode<'a>> Codec<'a> for Builtin<N, V> {
    type Native = N;
    type Coerced = V;
    fn encode(value: N) -> Result<Value<'a>, InputError> {
        Ok(value.into_input())
    }
    fn decode(value: Value<'a>) -> Result<V, InputError> {
        Ok(V::decode(value))
    }
}

/// Typed custom leaf conversion.
pub struct Custom<C>(PhantomData<fn() -> C>);
impl<'a, C: scalar::Scalar> Codec<'a> for Custom<C> {
    type Native = C::Value<'a>;
    type Coerced = C::Value<'a>;
    fn encode(value: Self::Native) -> Result<Value<'a>, InputError> {
        let value = C::serialize(value).map_err(InputError::from_scalar)?;
        if matches!(value, scalar::Value::Null) {
            return Err(InputError::from_scalar(scalar::Error::Null));
        }
        wire(value)
    }
    fn decode(value: Value<'a>) -> Result<Self::Coerced, InputError> {
        parse::<C>(value)
    }
}

/// Typed list conversion with index paths on scalar failures.
pub struct List<C>(PhantomData<fn() -> C>);
impl<'a, C: Codec<'a>> Codec<'a> for List<C> {
    type Native = Vec<C::Native>;
    type Coerced = Vec<C::Coerced>;
    fn encode(value: Self::Native) -> Result<Value<'a>, InputError> {
        // Result collection loses the exact lower size hint; reserve the known
        // length so a successful list does not grow its output incrementally.
        let mut values = Vec::with_capacity(value.len());
        for (index, value) in value.into_iter().enumerate() {
            values.push(C::encode(value).map_err(|error| error.under(PathSegment::Index(index)))?);
        }
        Ok(Value::List(values))
    }
    fn decode(value: Value<'a>) -> Result<Self::Coerced, InputError> {
        let Value::List(values) = value else {
            return Err(InputError::new(InputErrorKind::Type));
        };
        let mut decoded = Vec::with_capacity(values.len());
        for (index, value) in values.into_iter().enumerate() {
            decoded.push(C::decode(value).map_err(|error| error.under(PathSegment::Index(index)))?);
        }
        Ok(decoded)
    }
}

/// Typed nullable list-item conversion.
pub struct Nullable<C>(PhantomData<fn() -> C>);
impl<'a, C: Codec<'a>> Codec<'a> for Nullable<C> {
    type Native = Option<C::Native>;
    type Coerced = Option<C::Coerced>;
    fn encode(value: Self::Native) -> Result<Value<'a>, InputError> {
        value.map_or(Ok(Value::Null), C::encode)
    }
    fn decode(value: Value<'a>) -> Result<Self::Coerced, InputError> {
        if matches!(value, Value::Null) {
            Ok(None)
        } else {
            C::decode(value).map(Some)
        }
    }
}

/// Indirection for recursive generated input objects.
pub struct Boxed<C>(PhantomData<fn() -> C>);
impl<'a, C: Codec<'a>> Codec<'a> for Boxed<C> {
    type Native = Box<C::Native>;
    type Coerced = Box<C::Coerced>;
    fn encode(value: Self::Native) -> Result<Value<'a>, InputError> {
        C::encode(*value)
    }
    fn decode(value: Value<'a>) -> Result<Self::Coerced, InputError> {
        C::decode(value).map(Box::new)
    }
}

/// Convert one native field, preserving presence and attaching its name on error.
pub fn encode_with<'a, C: Codec<'a>>(
    name: &'static str,
    value: Input<C::Native>,
) -> Result<Input<Value<'a>>, InputError> {
    match value {
        Input::Missing => Ok(Input::Missing),
        Input::Null => Ok(Input::Null),
        Input::Value(value) => C::encode(value)
            .map(Input::Value)
            .map_err(|error| error.under(PathSegment::Field(name))),
    }
}

/// Decode one validated argument or object field through a typed codec.
pub fn decode_with<'a, C: Codec<'a>>(
    name: &'static str,
    value: Input<Value<'a>>,
) -> Result<Input<C::Coerced>, InputError> {
    match value {
        Input::Missing => Ok(Input::Missing),
        Input::Null => Ok(Input::Null),
        Input::Value(value) => C::decode(value)
            .map(Input::Value)
            .map_err(|error| error.under(PathSegment::Field(name))),
    }
}

/// Decode a required field through its codec.
pub fn required_with<'a, C: Codec<'a>>(
    name: &'static str,
    value: Input<Value<'a>>,
) -> Result<C::Coerced, InputError> {
    match decode_with::<C>(name, value)? {
        Input::Value(value) => Ok(value),
        _ => Err(InputError::new(InputErrorKind::Required).under(PathSegment::Field(name))),
    }
}

/// Decode a nullable field with a default through its codec.
pub fn defaulted_with<'a, C: Codec<'a>>(
    name: &'static str,
    value: Input<Value<'a>>,
) -> Result<Option<C::Coerced>, InputError> {
    match decode_with::<C>(name, value)? {
        Input::Value(value) => Ok(Some(value)),
        Input::Null => Ok(None),
        Input::Missing => {
            Err(InputError::new(InputErrorKind::MissingDefault).under(PathSegment::Field(name)))
        }
    }
}
