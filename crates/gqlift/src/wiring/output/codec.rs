//! Scalar codecs and validation before response encoding.

use std::{borrow::Cow, marker::PhantomData};

use super::Value;
use crate::{PathSegment, ResolverError};

/// Scalar and enum input family, separate from each request's borrowing lifetime.
pub trait Codec {
    type Input<'a>: Send;
    fn normalize(value: Self::Input<'_>) -> Result<Value<'_>, ResolverError>;
}

/// Implement a leaf codec using the existing primitive normalization contract.
#[doc(hidden)] // macro_export places this helper at the crate root.
#[macro_export]
macro_rules! __gqlift_impl_into_value_codec {
    ($codec:ty, $lifetime:lifetime => $input:ty) => {
        impl $crate::wiring::output::Codec for $codec {
            type Input<$lifetime> = $input;
            fn normalize(
                value: Self::Input<'_>,
            ) -> ::std::result::Result<$crate::wiring::output::Value<'_>, $crate::ResolverError>
            {
                $crate::wiring::output::IntoValue::into_value(value)
            }
        }
    };
}
pub use crate::__gqlift_impl_into_value_codec as impl_into_value_codec;
/// String and ID input codec.
pub struct Text;

/// Signed GraphQL Int input codec.
pub struct Int;
/// Finite GraphQL Float input codec.
pub struct Float;
/// Boolean input codec.
pub struct Boolean;
impl_into_value_codec!(Text, 'a => Cow<'a, str>);
impl_into_value_codec!(Int, 'a => i32);
impl_into_value_codec!(Float, 'a => f64);
impl_into_value_codec!(Boolean, 'a => bool);

/// Adapter from a typed custom scalar to the common output shape.
pub struct Custom<C>(PhantomData<fn() -> C>);

impl<C: crate::scalar::Scalar> Codec for Custom<C> {
    type Input<'a> = C::Value<'a>;
    fn normalize(value: Self::Input<'_>) -> Result<Value<'_>, ResolverError> {
        let result = C::serialize(value).and_then(|value| {
            if matches!(value, crate::scalar::Value::Null) {
                return Err(crate::scalar::Error::Null);
            }
            normalize_custom(value)
        });
        result.map_err(|error| {
            ResolverError::builder()
                .code(error.code())
                .message(error.reason().to_string())
                .source(error)
                .build()
        })
    }
}
// Validate the entire opaque leaf before any bytes can be written. Nested
// failures remain scalar failures, so completion nulls the whole field.
fn normalize_custom(value: crate::scalar::Value<'_>) -> Result<Value<'_>, crate::scalar::Error> {
    normalize_custom_at(value, 0)
}

fn normalize_custom_at(
    value: crate::scalar::Value<'_>,
    depth: usize,
) -> Result<Value<'_>, crate::scalar::Error> {
    use crate::scalar::{self, Error};
    Ok(match value {
        scalar::Value::Null => Value::Null,
        scalar::Value::String(value) => Value::Text(value),
        scalar::Value::Integer(value) => {
            if let Ok(value) = i64::try_from(value) {
                Value::Int64(value)
            } else if let Ok(value) = u64::try_from(value) {
                Value::UInt64(value)
            } else {
                return Err(Error::IntegerEncodingRange { value });
            }
        }
        scalar::Value::Float(value) if value.is_finite() => Value::Float(value),
        scalar::Value::Float(_) => return Err(Error::NonfiniteFloat),
        scalar::Value::Boolean(value) => Value::Boolean(value),
        scalar::Value::List(values) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                });
            }
            Value::List(
                values
                    .into_iter()
                    .enumerate()
                    .map(|(index, value)| {
                        normalize_custom_at(value, depth + 1)
                            .map_err(|error| error.under(PathSegment::Index(index)))
                    })
                    .collect::<Result<_, _>>()?,
            )
        }
        scalar::Value::Object(fields) => {
            if depth == crate::scalars::serde_json::MAX_DEPTH {
                return Err(Error::Custom {
                    source: Box::new(crate::scalars::serde_json::NestingLimit),
                });
            }
            scalar::object_keys(&fields)?;
            Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| {
                        let value = normalize_custom_at(value, depth + 1).map_err(|error| {
                            error.under(PathSegment::OwnedField(key.to_string()))
                        })?;
                        Ok((key, value))
                    })
                    .collect::<Result<_, Error>>()?,
            )
        }
    })
}
