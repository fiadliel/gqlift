//! Type-specific string validation with RFC 9485 I-Regexp (`regexp` feature).
//!
//! Patterns match the entire string. Dot excludes both carriage return and line
//! feed; `^` and `$` are literal characters. Rust-only syntax is rejected.
//! Use `[0-9]` rather than the non-interoperable `\d` shorthand.
//! The original interoperable expression remains available through
//! [`IRegexp::as_str`] for reuse in other schema systems. Compiling applies the
//! Rust regex engine's expression size limits.
//!
//! The scalar's `ScalarContract` implementation translates I-Regexp to an
//! ECMAScript-compatible JSON Schema pattern. This translation belongs to this
//! scalar; custom scalar contracts can supply ECMAScript patterns directly.
//! It follows [RFC 9485 §5.3], with additional escaping to preserve literal
//! `^`/`$` and support `\-` outside character classes in ECMAScript Unicode mode.
//! Consumers must interpret the pattern in Unicode mode (`u` flag).
//!
//! [RFC 9485 §5.3]: https://www.rfc-editor.org/rfc/rfc9485.html#section-5.3
//!
//! ```
//! use std::sync::LazyLock;
//!
//! use gqlift::scalars::regexp::{IRegexp, Pattern, RegularExpression};
//!
//! struct ProductCode;
//! impl Pattern for ProductCode {
//!     fn regexp() -> &'static IRegexp {
//!         static REGEXP: LazyLock<IRegexp> =
//!             LazyLock::new(|| IRegexp::new("[A-Z]{3}-[0-9]{4}").unwrap());
//!         &REGEXP
//!     }
//! }
//! type ProductCodeScalar = RegularExpression<ProductCode>;
//! ```

use std::{borrow::Cow, marker::PhantomData, sync::OnceLock};

use crate::scalar::{Error, Kind, Scalar, Value};

mod syntax;

/// A checked RFC 9485 expression, compiled for whole-string matching.
#[derive(Clone, Debug)]
pub struct IRegexp {
    expression: String,
    compiled: regex::Regex,
    schema_pattern: OnceLock<String>,
}

/// An invalid expression or an expression exceeding the backend's size limits.
#[derive(Debug, snafu::Snafu)]
pub enum CompileError {
    /// The pattern contains syntax outside RFC 9485.
    #[snafu(display("Invalid I-Regexp syntax at byte {offset}."))]
    Syntax {
        /// Byte offset of the invalid character or the start of an invalid
        /// Unicode category; the input length when required syntax is missing.
        offset: usize,
    },
    /// The mapped expression cannot be compiled by the regex engine.
    #[snafu(display("Failed to compile I-Regexp."))]
    Backend {
        /// Original regex compilation error, including invalid ranges or limits.
        source: regex::Error,
    },
}

impl IRegexp {
    /// Check and compile an interoperable regular expression.
    ///
    /// # Errors
    /// Rejects syntax outside RFC 9485, invalid ranges, and expressions exceeding
    /// the Rust regex engine's compilation limits.
    pub fn new(expression: &str) -> Result<Self, CompileError> {
        let mapped = syntax::translate(expression)?;
        let compiled =
            regex::Regex::new(&mapped).map_err(|source| CompileError::Backend { source })?;
        Ok(Self {
            expression: expression.to_owned(),
            compiled,
            schema_pattern: OnceLock::new(),
        })
    }

    /// The original RFC 9485 expression, before backend-specific mapping.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.expression
    }

    pub(crate) fn json_schema_pattern(&self) -> &str {
        self.schema_pattern.get_or_init(|| {
            // The same parser already validated this expression at construction.
            // Ordinary matching does not pay for schema translation.
            syntax::json_pattern(&self.expression)
        })
    }

    /// Whether the expression matches the entire Unicode string.
    #[must_use]
    pub fn is_match(&self, value: &str) -> bool {
        self.compiled.is_match(value)
    }
}

/// An application's expression for a particular string scalar.
pub trait Pattern {
    /// Return the expression, compiled once and reused for validation.
    fn regexp() -> &'static IRegexp;
}

/// A borrowed string codec validated on input and output against `P`'s pattern.
///
/// Register a concrete instantiation, for example
/// `.scalar("ProductCode", "::gqlift::scalars::regexp::RegularExpression<crate::ProductCode>")`.
/// Its Rust value is `Cow<'a, str>`; it retains borrowed input when available.
pub struct RegularExpression<P>(PhantomData<fn() -> P>);

/// A string did not match its scalar's expression.
#[derive(Debug, snafu::Snafu)]
#[snafu(display("String does not match the scalar's regular expression."))]
pub struct Mismatch;

impl<P: Pattern> Scalar for RegularExpression<P> {
    type Value<'a> = Cow<'a, str>;

    fn parse(value: Value<'_>) -> Result<Cow<'_, str>, Error> {
        let Value::String(value) = value else {
            return Err(Error::Type {
                expected: Kind::String,
                actual: value.kind(),
            });
        };
        if P::regexp().is_match(&value) {
            Ok(value)
        } else {
            Err(Error::Custom {
                source: Box::new(Mismatch),
            })
        }
    }

    fn serialize(value: Self::Value<'_>) -> Result<Value<'_>, Error> {
        Self::parse(Value::String(value)).map(Value::String)
    }

    fn borrow<'a, 'input: 'a>(value: &'a Cow<'input, str>) -> Cow<'a, str> {
        Cow::Borrowed(value.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;

    struct Letters;
    impl Pattern for Letters {
        fn regexp() -> &'static IRegexp {
            static REGEXP: LazyLock<IRegexp> = LazyLock::new(|| IRegexp::new("[A-Z]+").unwrap());
            &REGEXP
        }
    }
    struct Digits;
    impl Pattern for Digits {
        fn regexp() -> &'static IRegexp {
            static REGEXP: LazyLock<IRegexp> = LazyLock::new(|| IRegexp::new("[0-9]+").unwrap());
            &REGEXP
        }
    }

    #[test]
    fn each_scalar_uses_its_own_pattern_and_validates_both_directions() {
        type Text = RegularExpression<Letters>;
        type Number = RegularExpression<Digits>;
        assert!(Text::parse(Value::String("ABC".into())).is_ok());
        assert!(Number::parse(Value::String("123".into())).is_ok());
        assert!(Text::parse(Value::String("123".into())).is_err());
        assert!(Number::parse(Value::String("ABC".into())).is_err());
        assert!(Text::serialize("ABC".into()).is_ok());
        let Error::Custom { source } = Text::serialize("ABC1".into()).unwrap_err() else {
            panic!("expected mismatch")
        };
        assert!(source.downcast_ref::<Mismatch>().is_some());
        assert!(Text::parse(Value::String("ABC\n".into())).is_err());
        assert_eq!(
            Number::parse(Value::Integer(123)).unwrap_err().code(),
            "scalar_type"
        );
    }

    #[test]
    fn valid_strings_retain_input_and_storage_borrows() {
        type Text = RegularExpression<Letters>;
        let input = String::from("ABC");
        let value = Text::parse(Value::String(Cow::Borrowed(&input))).unwrap();
        std::assert_matches!(value, Cow::Borrowed(_));
        assert_eq!(value.as_ptr(), input.as_ptr());
        let stored = Cow::Owned(input);
        let borrowed = Text::borrow(&stored);
        std::assert_matches!(borrowed, Cow::Borrowed(_));
        assert_eq!(borrowed.as_ptr(), stored.as_ptr());
        std::assert_matches!(
            Text::serialize(borrowed).unwrap(),
            Value::String(Cow::Borrowed(_))
        );
    }

    #[test]
    fn interoperable_matching_maps_backend_differences() {
        for (pattern, yes, no) in [
            ("a|bc", "bc", "xbc"),
            (".", "\u{2028}", "\r"),
            (".", "é", "\n"),
            ("^a$", "^a$", "a"),
            ("[a&&b]", "&", "c"),
            ("[a~~b]", "~", "c"),
            (r"\p{L}+", "λé", "123"),
            (r"[\P{N}]", "λ", "1"),
            ("[-a-z]", "-", "1"),
            ("[a-z-]", "z", "1"),
            ("[a-z-]", "-", "1"),
            ("[--]", "-", "a"),
            ("a{2,}", "aaa", "a"),
            ("a{0}", "", "a"),
            ("[^a]", "é", "a"),
            (r"a\.b", "a.b", "axb"),
            (r"[\[\]\\]", "[", "a"),
            ("x{12,14}", "xxxxxxxxxxxx", "xxx"),
            ("(ab|c)+", "abc", "abd"),
            ("", "", "a"),
        ] {
            let regexp = IRegexp::new(pattern).unwrap();
            assert_eq!(regexp.as_str(), pattern);
            assert!(regexp.is_match(yes), "{pattern:?} should match {yes:?}");
            assert!(!regexp.is_match(no), "{pattern:?} should reject {no:?}");
        }
    }

    #[test]
    fn schema_patterns_use_ecmascript_unicode_syntax() {
        for (expression, expected) in [
            ("", "^(?:)$"),
            ("a|bc", "^(?:a|bc)$"),
            ("(ab|c)+", "^(?:(ab|c)+)$"),
            ("a.b", r"^(?:a[^\n\r]b)$"),
            (r"a\.b", r"^(?:a\.b)$"),
            (r"\\.", r"^(?:\\[^\n\r])$"),
            (r"[.\]].", r"^(?:[.\]][^\n\r])$"),
            (r"\[.", r"^(?:\[[^\n\r])$"),
            ("[.^$]", "^(?:[.^$])$"),
            ("^a$", r"^(?:\^a\$)$"),
            (r"\^a$", r"^(?:\^a\$)$"),
            (r"\-[-\-]", r"^(?:\x2d[-\-])$"),
            (r"\p{L}+[\P{N}]", r"^(?:\p{L}+[\P{N}])$"),
            ("😀{2}/é", "^(?:😀{2}/é)$"),
        ] {
            let regexp = IRegexp::new(expression).unwrap();
            assert_eq!(regexp.json_schema_pattern(), expected, "{expression:?}");
        }
    }

    #[test]
    fn rejects_non_interoperable_syntax_and_invalid_ranges() {
        for pattern in [
            r"\d+",
            r"\w",
            r"\s",
            "(?i)a",
            "(?:a)",
            "a+?",
            "a++",
            "(?=a)",
            r"(a)\1",
            r"\p{Greek}",
            r"\p{IsBasicLatin}",
            "[a-z-[b]]",
            "[]",
            "[^]",
            "[a--z]",
            "a{,2}",
            "a{2,1}",
            "a{2",
            "[z-a]",
            "[",
            "(",
            ")",
            "a}",
            "a]",
            "*a",
        ] {
            assert!(IRegexp::new(pattern).is_err(), "accepted {pattern:?}");
        }
    }

    #[test]
    fn all_unicode_categories_are_supported() {
        for category in [
            "L", "Ll", "Lm", "Lo", "Lt", "Lu", "M", "Mc", "Me", "Mn", "N", "Nd", "Nl", "No", "P",
            "Pc", "Pd", "Pe", "Pf", "Pi", "Po", "Ps", "Z", "Zl", "Zp", "Zs", "S", "Sc", "Sk", "Sm",
            "So", "C", "Cc", "Cf", "Cn", "Co",
        ] {
            for prefix in ['p', 'P'] {
                IRegexp::new(&format!(r"\{prefix}{{{category}}}")).unwrap();
                IRegexp::new(&format!(r"[\{prefix}{{{category}}}]")).unwrap();
            }
        }
    }
}
