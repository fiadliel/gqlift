//! Borrowed string codecs with inclusive character-count bounds.

use std::{borrow::Cow, fmt};

use crate::scalar::{Error, Kind, Scalar, Value};

/// A codec that validates string length on input and output.
///
/// To require between 3 and 32 characters, register the codec with
/// `.scalar("Username", "::gqlift::scalars::BoundedString<3, 32>")`.
/// The codec uses `Cow<'a, str>` and preserves borrowed input.
///
/// Both bounds are inclusive. Length counts Unicode scalar values, matching
/// JSON Schema length semantics. For example, `é` counts as one character;
/// `e` followed by a combining accent counts as two.
///
/// If `MAX` is `usize::MAX`, the generated schema omits `maxLength`. If `MIN`
/// is zero, it omits `minLength`.
///
/// If `MIN > MAX`, parsing or serializing a value fails compilation:
///
/// ```compile_fail,E0080
/// use gqlift::{scalar::{Scalar, Value}, scalars::BoundedString};
///
/// let _ = BoundedString::<32, 3>::parse(Value::String("name".into()));
/// ```
pub struct BoundedString<const MIN: usize, const MAX: usize>;

/// A string codec that requires at least `MIN` Unicode characters.
///
/// An alias for [`BoundedString`] with no upper bound in the generated schema.
pub type MinLengthString<const MIN: usize> = BoundedString<MIN, { usize::MAX }>;

/// A string codec that allows at most `MAX` Unicode characters.
///
/// An alias for [`BoundedString`] with a minimum length of zero.
pub type MaxLengthString<const MAX: usize> = BoundedString<0, MAX>;

impl<const MIN: usize, const MAX: usize> BoundedString<MIN, MAX> {
    /// Inclusive lower bound in Unicode characters.
    pub const MIN: usize = MIN;
    /// Inclusive upper bound in Unicode characters.
    pub const MAX: usize = MAX;
}

#[derive(Debug)]
struct LengthMismatch {
    length: usize,
    minimum: usize,
    maximum: usize,
}

impl fmt::Display for LengthMismatch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self.minimum, self.maximum) {
            (minimum, usize::MAX) => write!(
                formatter,
                "String length {} is less than {minimum} Unicode character{}.",
                self.length,
                if minimum == 1 { "" } else { "s" },
            ),
            (0, maximum) => write!(
                formatter,
                "String length {} is greater than {maximum} Unicode character{}.",
                self.length,
                if maximum == 1 { "" } else { "s" },
            ),
            (minimum, maximum) => write!(
                formatter,
                "String length {} is outside {minimum} through {maximum} Unicode characters.",
                self.length,
            ),
        }
    }
}

impl std::error::Error for LengthMismatch {}

impl<const MIN: usize, const MAX: usize> Scalar for BoundedString<MIN, MAX> {
    type Value<'a> = Cow<'a, str>;

    fn parse(value: Value<'_>) -> Result<Self::Value<'_>, Error> {
        const { assert!(MIN <= MAX, "MIN must be less than or equal to MAX") };
        let Value::String(value) = value else {
            return Err(Error::Type {
                expected: Kind::String,
                actual: value.kind(),
            });
        };
        if MIN == 0 && MAX == usize::MAX {
            return Ok(value);
        }
        let length = value.chars().count();
        if length < MIN || length > MAX {
            return Err(Error::Custom {
                source: Box::new(LengthMismatch {
                    length,
                    minimum: MIN,
                    maximum: MAX,
                }),
            });
        }
        Ok(value)
    }

    fn serialize(value: Self::Value<'_>) -> Result<Value<'_>, Error> {
        Self::parse(Value::String(value)).map(Value::String)
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self::Value<'input>) -> Self::Value<'a> {
        Cow::Borrowed(value.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_string_accepts_only_strings_and_preserves_borrowing() {
        use crate::scalars::String;

        for text in ["", "café", "{ id } | { email }"] {
            let parsed = String::parse(Value::String(Cow::Borrowed(text))).unwrap();
            assert!(matches!(parsed, Cow::Borrowed(_)));
            assert_eq!(
                String::serialize(parsed).unwrap(),
                Value::String(text.into())
            );
        }
        assert!(matches!(
            String::parse(Value::Integer(1)),
            Err(Error::Type { .. })
        ));
    }

    #[test]
    fn bounded_strings_validate_input_and_output_at_inclusive_bounds() {
        for text in ["ab", "abc", "abcd"] {
            let parsed = BoundedString::<2, 4>::parse(Value::String(text.into())).unwrap();
            assert_eq!(parsed, text);
            assert_eq!(
                BoundedString::<2, 4>::serialize(parsed).unwrap(),
                Value::String(text.into())
            );
        }
        for text in ["", "a", "abcde"] {
            let error = BoundedString::<2, 4>::parse(Value::String(text.into())).unwrap_err();
            assert_eq!(error.code(), "scalar_value");
            assert!(BoundedString::<2, 4>::serialize(text.into()).is_err());
        }
    }

    #[test]
    fn bounded_strings_count_characters_instead_of_bytes_or_graphemes() {
        for text in ["é", "🦀", "\n", "\0"] {
            assert!(BoundedString::<1, 1>::parse(Value::String(text.into())).is_ok());
        }
        // A combining mark counts separately, as do an emoji's modifier and ZWJ.
        for text in ["e\u{301}", "👍🏽", "👩\u{200d}💻"] {
            assert!(BoundedString::<1, 1>::parse(Value::String(text.into())).is_err());
        }
        assert!(BoundedString::<2, 2>::parse(Value::String("e\u{301}".into())).is_ok());
    }

    #[test]
    fn bounded_strings_support_one_sided_and_empty_ranges() {
        assert!(MinLengthString::<1>::parse(Value::String("".into())).is_err());
        assert!(MinLengthString::<1>::parse(Value::String("longer".into())).is_ok());
        assert!(MaxLengthString::<1>::parse(Value::String("".into())).is_ok());
        assert!(MaxLengthString::<1>::parse(Value::String("ab".into())).is_err());
        assert!(MaxLengthString::<0>::parse(Value::String("".into())).is_ok());
        assert!(MaxLengthString::<0>::serialize("a".into()).is_err());
    }

    fn length_error<S: Scalar>(text: &str) -> String {
        let error = S::parse(Value::String(text.into())).unwrap_err();
        let Error::Custom { source } = error else {
            panic!("expected a string length error");
        };
        source.to_string()
    }

    #[test]
    fn bounded_strings_report_only_the_configured_bounds() {
        assert_eq!(
            length_error::<MinLengthString<1>>(""),
            "String length 0 is less than 1 Unicode character."
        );
        assert_eq!(
            length_error::<MinLengthString<2>>("a"),
            "String length 1 is less than 2 Unicode characters."
        );
        assert_eq!(
            length_error::<MaxLengthString<1>>("ab"),
            "String length 2 is greater than 1 Unicode character."
        );
        assert_eq!(
            length_error::<MaxLengthString<2>>("abc"),
            "String length 3 is greater than 2 Unicode characters."
        );
        assert_eq!(
            length_error::<MaxLengthString<0>>("a"),
            "String length 1 is greater than 0 Unicode characters."
        );
        assert_eq!(
            length_error::<BoundedString<2, 4>>("a"),
            "String length 1 is outside 2 through 4 Unicode characters."
        );
    }

    #[test]
    fn bounded_strings_preserve_borrowed_and_owned_storage() {
        let text = String::from("hello");
        let parsed = MaxLengthString::<5>::parse(Value::String(Cow::Borrowed(&text))).unwrap();
        assert!(matches!(parsed, Cow::Borrowed(_)));
        assert_eq!(parsed.as_ptr(), text.as_ptr());

        let pointer = text.as_ptr();
        let parsed = MaxLengthString::<5>::parse(Value::String(Cow::Owned(text))).unwrap();
        assert!(matches!(parsed, Cow::Owned(_)));
        assert_eq!(parsed.as_ptr(), pointer);
        let borrowed = MaxLengthString::<5>::borrow(&parsed);
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert_eq!(borrowed.as_ptr(), pointer);
        assert_eq!(
            MaxLengthString::<5>::serialize(borrowed).unwrap(),
            Value::String("hello".into())
        );
    }

    #[test]
    fn bounded_strings_reject_non_string_wire_values() {
        for value in [
            Value::Null,
            Value::Integer(1),
            Value::Float(1.0),
            Value::Boolean(true),
            Value::List(vec![]),
            Value::Object(vec![]),
        ] {
            assert!(matches!(
                MaxLengthString::<5>::parse(value),
                Err(Error::Type {
                    expected: Kind::String,
                    ..
                })
            ));
        }
        assert_eq!(
            MaxLengthString::<5>::parse_number(1.0).unwrap_err().code(),
            "scalar_type"
        );
    }
}
