//! Scalar codecs, bounded strings, and checked numeric value types.
//!
//! Numeric types, string codecs, and [`serde_json`] codecs require no
//! feature flags. Optional integrations live in submodules enabled by the `jiff`,
//! `regexp`, and `uuid` features.

#[cfg(feature = "jiff")]
pub mod jiff;
#[cfg(feature = "regexp")]
pub mod regexp;
pub mod serde_json;
mod string;
#[cfg(feature = "uuid")]
pub mod uuid;

pub use std::num::NonZeroU32;
pub use string::{BoundedString, MaxLengthString, MinLengthString};

use crate::scalar::{Error, Scalar, Value};

/// A custom scalar codec that accepts any string, including the empty string.
///
/// Bind it with `.scalar("FieldSelectionSet", "::gqlift::scalars::String")`.
/// Resolver values use `Cow<'a, str>` and preserve borrowed input.
pub type String = BoundedString<0, { usize::MAX }>;

// At 2^53 adjacent integers can already round to the same float.
pub(crate) fn safe_integer(value: f64) -> bool {
    value.abs() < 9_007_199_254_740_992.0 && value.fract() == 0.0
}

fn integer_number(value: f64) -> Result<Value<'static>, Error> {
    if !value.is_finite() {
        return Err(Error::NonfiniteFloat);
    }
    if safe_integer(value) {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "Only safe integral floats reach this conversion."
        )]
        Ok(Value::Integer(value as i128))
    } else {
        Err(Error::Type {
            expected: crate::scalar::Kind::Integer,
            actual: crate::scalar::Kind::Float,
        })
    }
}

impl Scalar for NonZeroU32 {
    type Value<'a> = Self;

    fn parse(value: Value<'_>) -> Result<Self, Error> {
        let integer = value.integer()?;
        u32::try_from(integer)
            .ok()
            .and_then(Self::new)
            .ok_or(Error::Range {
                value: integer,
                minimum: 1,
                maximum: u32::MAX.into(),
            })
    }

    fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
        Ok(Value::Integer(value.get().into()))
    }

    fn parse_number<'a>(value: f64) -> Result<Self::Value<'a>, Error> {
        Self::parse(integer_number(value)?)
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
        *value
    }
}

macro_rules! bounded_integer {
    ($name:ident, $integer:ty, $description:literal) => {
        #[doc = concat!(
                    $description,
                    "\n\nIf `MIN > MAX`, parsing a value fails compilation:\n\n",
                    "```compile_fail,E0080\n",
                    "use gqlift::{scalar::{Scalar, Value}, scalars::", stringify!($name), "};\n\n",
                    "let _ = ", stringify!($name), "::<32, 3>::parse(Value::Integer(10));\n",
                    "```",
                )]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name<const MIN: $integer, const MAX: $integer>($integer);

        impl<const MIN: $integer, const MAX: $integer> $name<MIN, MAX> {
            /// Inclusive lower bound.
            pub const MIN: $integer = MIN;
            /// Inclusive upper bound.
            pub const MAX: $integer = MAX;

            /// Construct a value within the inclusive bounds.
            ///
            /// If `MIN > MAX`, construction fails compilation:
            #[doc = concat!(
                        "\n```compile_fail,E0080\n",
                        "use gqlift::scalars::", stringify!($name), ";\n\n",
                        "let _ = ", stringify!($name), "::<32, 3>::new(10);\n",
                        "```",
                    )]
            #[must_use]
            pub const fn new(value: $integer) -> Option<Self> {
                const { assert!(MIN <= MAX, "MIN must be less than or equal to MAX") };
                if value >= MIN && value <= MAX {
                    Some(Self(value))
                } else {
                    None
                }
            }

            /// Return the underlying integer.
            #[must_use]
            pub const fn get(self) -> $integer {
                self.0
            }
        }

        impl<const MIN: $integer, const MAX: $integer> TryFrom<$integer> for $name<MIN, MAX> {
            type Error = Error;
            fn try_from(value: $integer) -> Result<Self, Error> {
                Self::new(value).ok_or(Error::Range {
                    value: value.into(),
                    minimum: MIN.into(),
                    maximum: MAX.into(),
                })
            }
        }

        impl<const MIN: $integer, const MAX: $integer> Scalar for $name<MIN, MAX> {
            type Value<'a> = Self;

            fn parse(value: Value<'_>) -> Result<Self, Error> {
                const { assert!(MIN <= MAX, "MIN must be less than or equal to MAX") };
                let integer = value.integer()?;
                let value = <$integer>::try_from(integer).map_err(|_| Error::Range {
                    value: integer,
                    minimum: MIN.into(),
                    maximum: MAX.into(),
                })?;
                Self::try_from(value)
            }

            fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
                Ok(Value::Integer(value.get().into()))
            }

            fn parse_number<'a>(value: f64) -> Result<Self::Value<'a>, Error> {
                Self::parse(integer_number(value)?)
            }

            fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
                *value
            }
        }
    };
}

bounded_integer!(
    BoundedU32,
    u32,
    "An unsigned 32-bit integer with inclusive constant bounds."
);
bounded_integer!(
    BoundedI32,
    i32,
    "A signed 32-bit integer with inclusive constant bounds."
);
bounded_integer!(
    BoundedU64,
    u64,
    "An unsigned 64-bit integer with inclusive constant bounds."
);
bounded_integer!(
    BoundedI64,
    i64,
    "A signed 64-bit integer with inclusive constant bounds."
);

#[cfg(test)]
mod tests {
    use super::*;
    use std::assert_matches;

    #[test]
    fn bounded_numeric_construction_checks_endpoints_and_storage_bounds() {
        for value in [1, i128::from(u32::MAX)] {
            assert_eq!(
                NonZeroU32::parse(Value::Integer(value)).unwrap().get(),
                u32::try_from(value).unwrap()
            );
        }
        for value in [i128::MIN, -1, 0, i128::from(u32::MAX) + 1, i128::MAX] {
            assert_matches!(
                NonZeroU32::parse(Value::Integer(value)),
                Err(Error::Range { .. })
            );
        }
        assert_matches!(
            NonZeroU32::parse(Value::Float(1.5)),
            Err(Error::Type { .. })
        );
        for value in [-5, 5] {
            assert_eq!(BoundedI32::<-5, 5>::new(value).unwrap().get(), value);
        }
        for value in [-6, 6] {
            assert!(BoundedI32::<-5, 5>::new(value).is_none());
        }
        assert_eq!(BoundedU32::<5, 5>::new(5).unwrap().get(), 5);
        assert_eq!(
            BoundedI64::<{ i64::MIN }, { i64::MAX }>::parse(Value::Integer(i64::MIN.into()))
                .unwrap()
                .get(),
            i64::MIN
        );
        assert_eq!(
            BoundedU64::<0, { u64::MAX }>::parse(Value::Integer(u64::MAX.into()))
                .unwrap()
                .get(),
            u64::MAX
        );
    }
}
