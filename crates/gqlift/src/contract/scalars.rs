//! Built-in scalar contracts preserve codec wire forms and constraints.

use super::{ScalarContract, TextEncoding, TextRepresentation};
use serde_json::{Value, json};

impl ScalarContract for std::num::NonZeroU32 {
    fn json_input() -> Value {
        json!({"type":"integer", "minimum":1, "maximum":u32::MAX})
    }
    fn json_output() -> Value {
        Self::json_input()
    }
    fn text() -> Option<TextRepresentation> {
        Some(TextRepresentation {
            schema: Self::json_input(),
            encoding: TextEncoding::Integer,
        })
    }
}

macro_rules! bounded {
    ($name:ident, $integer:ty) => {
        impl<const MIN: $integer, const MAX: $integer> ScalarContract for crate::scalars::$name<MIN, MAX> {
            fn json_input() -> Value {
                const { assert!(MIN <= MAX, "MIN must be less than or equal to MAX") };
                json!({"type":"integer", "minimum":MIN, "maximum":MAX})
            }
            fn json_output() -> Value { Self::json_input() }
            fn text() -> Option<TextRepresentation> {
                Some(TextRepresentation { schema: Self::json_input(), encoding: TextEncoding::Integer })
            }
        }
    };
}

bounded!(BoundedU32, u32);
bounded!(BoundedI32, i32);
bounded!(BoundedU64, u64);
bounded!(BoundedI64, i64);

impl<const MIN: usize, const MAX: usize> ScalarContract
    for crate::scalars::BoundedString<MIN, MAX>
{
    fn json_input() -> Value {
        const { assert!(MIN <= MAX, "MIN must be less than or equal to MAX") };
        let mut schema = json!({"type":"string"});
        if MIN > 0 {
            schema["minLength"] = json!(MIN);
        }
        if MAX < usize::MAX {
            schema["maxLength"] = json!(MAX);
        }
        schema
    }

    fn json_output() -> Value {
        Self::json_input()
    }

    fn text() -> Option<TextRepresentation> {
        Some(string_text(Self::json_input()))
    }
}

impl ScalarContract for crate::scalars::serde_json::Json {
    fn json_input() -> Value {
        json!({"not": {"type": "null"}})
    }
    fn json_output() -> Value {
        Self::json_input()
    }
}

impl ScalarContract for crate::scalars::serde_json::JsonObject {
    fn json_input() -> Value {
        json!({"type": "object"})
    }
    fn json_output() -> Value {
        Self::json_input()
    }
}

fn string_text(schema: Value) -> TextRepresentation {
    TextRepresentation {
        schema,
        encoding: TextEncoding::String,
    }
}

#[cfg(feature = "uuid")]
mod uuid {
    use super::{ScalarContract, TextRepresentation, Value, json, string_text};
    use crate::scalars::uuid::{NonNilUuid, Uuid};

    fn schema(non_nil: bool, output: bool) -> Value {
        let hex = if output { "[0-9a-f]" } else { "[0-9a-fA-F]" };
        let hyphenated = format!("{hex}{{8}}-{hex}{{4}}-{hex}{{4}}-{hex}{{4}}-{hex}{{12}}");
        let mut schema = if output {
            json!({"type":"string", "format":"uuid", "pattern":format!("^{hyphenated}$")})
        } else {
            json!({"type":"string", "pattern":format!("^(?:{hyphenated}|{hex}{{32}}|urn:uuid:{hyphenated}|\\{{{hyphenated}\\}})$")})
        };
        // Expose the shortest wire form so transports need not add a redundant
        // nonempty-string constraint beside a reference to this schema.
        schema["minLength"] = json!(if output { 36 } else { 32 });
        if non_nil {
            schema["not"] = json!({"enum":["00000000-0000-0000-0000-000000000000", "00000000000000000000000000000000", "urn:uuid:00000000-0000-0000-0000-000000000000", "{00000000-0000-0000-0000-000000000000}"]});
        }
        schema
    }
    impl ScalarContract for Uuid {
        fn json_input() -> Value {
            schema(false, false)
        }
        fn json_output() -> Value {
            schema(false, true)
        }
        fn text() -> Option<TextRepresentation> {
            Some(string_text(Self::json_input()))
        }
    }
    impl ScalarContract for NonNilUuid {
        fn json_input() -> Value {
            schema(true, false)
        }
        fn json_output() -> Value {
            schema(true, true)
        }
        fn text() -> Option<TextRepresentation> {
            Some(string_text(Self::json_input()))
        }
    }
}

#[cfg(feature = "jiff")]
mod temporal {
    use super::{ScalarContract, TextRepresentation, Value, json, string_text};
    use crate::scalars::jiff::{Date, LocalDateTime, LocalTime, Span, Timestamp};

    // Encode calendar validity, including Gregorian leap years, so generators
    // and validators need not know Jiff to produce valid civil dates.
    fn calendar(expanded: bool, output: bool) -> String {
        let nonzero = "(?:[0-9]{3}[1-9]|[0-9]{2}[1-9][0-9]|[0-9][1-9][0-9]{2}|[1-9][0-9]{3})";
        let leap =
            "(?:[0-9]{2}(?:0[48]|[2468][048]|[13579][26])|(?:0[48]|[2468][048]|[13579][26])00)";
        let (year, leap) = if expanded && output {
            (
                format!("(?:[0-9]{{4}}|-00{nonzero})"),
                format!("(?:{leap}|0000|-00{leap})"),
            )
        } else if expanded {
            (
                format!("(?:[0-9]{{4}}|\\+00[0-9]{{4}}|-00{nonzero})"),
                format!("(?:{leap}|0000|\\+00(?:{leap}|0000)|-00{leap})"),
            )
        } else {
            (nonzero.to_owned(), leap.to_owned())
        };
        format!(
            "(?:{year}-(?:(?:01|03|05|07|08|10|12)-(?:0[1-9]|[12][0-9]|3[01])|(?:04|06|09|11)-(?:0[1-9]|[12][0-9]|30)|02-(?:0[1-9]|1[0-9]|2[0-8]))|{leap}-02-29)"
        )
    }

    fn clock(output: bool) -> String {
        let seconds = ":[0-5][0-9](?:\\.[0-9]{1,9})?";
        format!(
            "(?:[01][0-9]|2[0-3]):[0-5][0-9]{}",
            if output {
                seconds.to_owned()
            } else {
                format!("(?:{seconds})?")
            }
        )
    }

    fn schema(pattern: &str, description: &str, format: Option<&str>) -> Value {
        let mut schema = json!({"type":"string", "pattern":format!("^(?:{pattern})$"), "description":description});
        if let Some(format) = format {
            schema["format"] = json!(format);
        }
        schema
    }

    macro_rules! temporal {
        ($ty:ty, $schema:expr) => {
            impl ScalarContract for $ty {
                fn json_input() -> Value {
                    ($schema)(false)
                }
                fn json_output() -> Value {
                    ($schema)(true)
                }
                fn text() -> Option<TextRepresentation> {
                    Some(string_text(Self::json_input()))
                }
            }
        };
    }
    temporal!(Date, |output: bool| schema(
        &calendar(false, output),
        "Calendar date without a time or time zone.",
        Some("date")
    ));
    temporal!(LocalTime, |output: bool| schema(
        &clock(output),
        "Local time of day without an offset or time zone.",
        None
    ));
    temporal!(LocalDateTime, |output: bool| {
        // Canonical non-negative years have four digits; negative years
        // retain their sign and six-digit representation.
        let date = calendar(true, output);
        schema(
            &format!("{date}T{}", clock(output)),
            "Local date and time without an offset or time zone.",
            None,
        )
    });
    temporal!(Timestamp, |output: bool| {
        let offset = if output {
            "Z"
        } else {
            "(?:Z|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])"
        };
        schema(
            &format!("{}T{}{offset}", calendar(false, output), clock(true)),
            "An RFC 3339 instant normalized to UTC on output.",
            Some("date-time"),
        )
    });
    temporal!(Span, |output: bool| {
        let date = "(?:[0-9]+Y(?:[0-9]+M)?(?:[0-9]+W)?(?:[0-9]+D)?|[0-9]+M(?:[0-9]+W)?(?:[0-9]+D)?|[0-9]+W(?:[0-9]+D)?|[0-9]+D)";
        let time = "(?:[0-9]+(?:\\.[0-9]{1,9})?H|(?:[0-9]+H)?[0-9]+(?:\\.[0-9]{1,9})?M|(?:[0-9]+H)?(?:[0-9]+M)?[0-9]+(?:\\.[0-9]{1,9})?S)";
        let mut pattern = format!(
            "{}P(?:{date}(?:T{time})?|T{time})",
            if output { "-?" } else { "[+-]?" }
        );
        if !output {
            for letter in ['P', 'T', 'Y', 'M', 'W', 'D', 'H', 'S'] {
                pattern = pattern.replace(
                    letter,
                    &format!("[{letter}{}]", letter.to_ascii_lowercase()),
                );
            }
        }
        schema(&pattern, "Signed calendar and clock quantities.", None)
    });
}

#[cfg(feature = "regexp")]
impl<P: crate::scalars::regexp::Pattern> ScalarContract
    for crate::scalars::regexp::RegularExpression<P>
{
    fn json_input() -> Value {
        json!({"type":"string", "pattern":P::regexp().json_schema_pattern()})
    }
    fn json_output() -> Value {
        Self::json_input()
    }
    fn text() -> Option<TextRepresentation> {
        Some(string_text(Self::json_input()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scalars::{BoundedString, MaxLengthString, MinLengthString};

    fn assert_string_contract<S: ScalarContract>(expected: &Value) {
        assert_eq!(&S::json_input(), expected);
        assert_eq!(&S::json_output(), expected);
        let text = S::text().unwrap();
        assert_eq!(&text.schema, expected);
        assert_eq!(text.encoding, TextEncoding::String);
    }

    #[test]
    fn bounded_strings_describe_json_and_text_bounds_consistently() {
        assert_string_contract::<BoundedString<3, 32>>(
            &json!({"type":"string", "minLength":3, "maxLength":32}),
        );
        assert_string_contract::<MinLengthString<1>>(&json!({"type":"string", "minLength":1}));
        assert_string_contract::<MaxLengthString<100>>(&json!({"type":"string", "maxLength":100}));
        assert_string_contract::<MaxLengthString<0>>(&json!({"type":"string", "maxLength":0}));
        assert_string_contract::<MinLengthString<0>>(&json!({"type":"string"}));
        assert_string_contract::<BoundedString<2, 2>>(
            &json!({"type":"string", "minLength":2, "maxLength":2}),
        );
    }
}
