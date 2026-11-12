//! UUID string codecs (`uuid` feature).
//!
//! [`Uuid`] and [`NonNilUuid`] implement [`Scalar`] directly, so resolver values
//! are the UUID crate's own types. `Uuid` accepts every 128-bit value, including
//! the nil (all-zero) and max (all-one) UUIDs. `NonNilUuid` excludes only nil;
//! neither codec restricts the UUID version or variant.
//!
//! Inputs accept hexadecimal digits in either case, in hyphenated, simple,
//! `urn:uuid:…`, or `{…}` form, using [`Uuid::parse_str`]. Outputs always use
//! lowercase hyphenated strings. Other wire kinds are rejected.
//!
//! Register these codecs explicitly, for example
//! `.scalar("UUID", "::gqlift::scalars::uuid::Uuid")` or
//! `.scalar("NonNilUUID", "::gqlift::scalars::uuid::NonNilUuid")`.
//! The integration enables only the dependency's `std` feature. Applications
//! can enable UUID generation features on their own `uuid` dependency.

pub use ::uuid::{NonNilUuid, Uuid};

use crate::scalar::{Error, Kind, Scalar, Value};

impl Scalar for Uuid {
    type Value<'a> = Self;

    fn parse(value: Value<'_>) -> Result<Self, Error> {
        let Value::String(value) = value else {
            return Err(Error::Type {
                expected: Kind::String,
                actual: value.kind(),
            });
        };
        Self::parse_str(&value).map_err(|source| Error::Custom {
            source: Box::new(source),
        })
    }

    fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
        Ok(Value::String(
            value
                .hyphenated()
                .encode_lower(&mut Uuid::encode_buffer())
                .to_owned()
                .into(),
        ))
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
        *value
    }
}

impl Scalar for NonNilUuid {
    type Value<'a> = Self;

    fn parse(value: Value<'_>) -> Result<Self, Error> {
        Self::try_from(Uuid::parse(value)?).map_err(|source| Error::Custom {
            source: Box::new(source),
        })
    }

    fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
        Uuid::serialize(value.get())
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
        *value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANONICAL: &str = "550e8400-e29b-41d4-a716-446655440000";

    #[test]
    fn accepted_text_forms_normalize_and_round_trip() {
        let expected = Uuid::parse_str(CANONICAL).unwrap();
        for input in [
            CANONICAL,
            "550E8400-E29B-41D4-A716-446655440000",
            "550e8400e29b41d4a716446655440000",
            "urn:uuid:550e8400-e29b-41d4-a716-446655440000",
            "{550e8400-e29b-41d4-a716-446655440000}",
        ] {
            let value = Uuid::parse(Value::String(input.into())).unwrap();
            assert_eq!(value, expected);
            let wire = Uuid::serialize(Uuid::borrow(&value)).unwrap();
            assert_eq!(wire, Value::String(CANONICAL.into()));
            assert_eq!(Uuid::parse(wire).unwrap(), value);

            let value = NonNilUuid::parse(Value::String(input.into())).unwrap();
            assert_eq!(value.get(), expected);
            let wire = NonNilUuid::serialize(NonNilUuid::borrow(&value)).unwrap();
            assert_eq!(wire, Value::String(CANONICAL.into()));
            assert_eq!(NonNilUuid::parse(wire).unwrap(), value);
        }
    }

    #[test]
    fn non_nil_excludes_only_the_all_zero_uuid() {
        for value in [Uuid::nil(), Uuid::max(), Uuid::from_u128(1)] {
            let wire = Uuid::serialize(value).unwrap();
            assert_eq!(Uuid::parse(wire.clone()).unwrap(), value);
            if value.is_nil() {
                let error = NonNilUuid::parse(wire).unwrap_err();
                assert_eq!(error.code(), "scalar_value");
                let Error::Custom { source } = error else {
                    panic!("expected a UUID error")
                };
                assert!(source.is::<::uuid::Error>());
            } else {
                let non_nil = NonNilUuid::parse(wire.clone()).unwrap();
                assert_eq!(non_nil.get(), value);
                assert_eq!(NonNilUuid::serialize(non_nil).unwrap(), wire);
            }
        }
        for input in [
            "00000000000000000000000000000000",
            "urn:uuid:00000000-0000-0000-0000-000000000000",
            "{00000000-0000-0000-0000-000000000000}",
        ] {
            assert!(NonNilUuid::parse(Value::String(input.into())).is_err());
        }
    }

    #[test]
    fn malformed_strings_retain_the_uuid_error() {
        for input in [
            "",
            "not a uuid",
            "é",
            "550e8400-e29b-41d4-a716-44665544000g",
            "550e8400-e29b-41d4-a716-44665544000",
            " 550e8400-e29b-41d4-a716-446655440000",
            "550e8400-e29b-41d4-a716-446655440000\n",
        ] {
            for error in [
                Uuid::parse(Value::String(input.into())).unwrap_err(),
                NonNilUuid::parse(Value::String(input.into())).unwrap_err(),
            ] {
                assert_eq!(error.code(), "scalar_value");
                let Error::Custom { source } = error else {
                    panic!("expected a UUID error for {input:?}")
                };
                assert!(source.is::<::uuid::Error>());
            }
        }
    }

    #[test]
    fn non_string_wire_kinds_are_rejected() {
        for value in [
            Value::Null,
            Value::Integer(1),
            Value::Float(1.0),
            Value::Boolean(true),
            Value::List(vec![]),
            Value::Object(vec![]),
        ] {
            let actual = value.kind();
            for error in [
                Uuid::parse(value.clone()).unwrap_err(),
                NonNilUuid::parse(value).unwrap_err(),
            ] {
                std::assert_matches!(error, Error::Type {
                    expected: Kind::String,
                    actual: kind,
                } if kind == actual);
            }
        }
        assert_eq!(Uuid::parse_number(1.0).unwrap_err().code(), "scalar_type");
        assert_eq!(
            NonNilUuid::parse_number(1.0).unwrap_err().code(),
            "scalar_type"
        );
    }
}
