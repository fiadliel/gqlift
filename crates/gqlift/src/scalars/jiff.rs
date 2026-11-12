//! Jiff 1.0 date/time codecs (`jiff` feature).
//!
//! Native Jiff values implement [`Scalar`] with explicit wire contracts:
//!
//! | Codec | Meaning and input | Canonical output | JSON Schema format |
//! | --- | --- | --- | --- |
//! | [`Date`] | Calendar date, `YYYY-MM-DD`, years 0001–9999 | Same representation | `date` |
//! | [`Timestamp`] | Instant, RFC 3339 with uppercase `T`/`Z`, mandatory seconds and `Z` or `±HH:MM` | UTC, ending in `Z` | `date-time` |
//! | [`LocalTime`] | Civil time, `HH:MM` or `HH:MM:SS[.fraction]`; no offset | Seconds included | None |
//! | [`LocalDateTime`] | Civil date, `T`, and civil time; no offset or zone | Seconds included | None |
//! | [`Span`] | Signed calendar and clock quantities in the grammar below | Uppercase designators | None |
//!
//! Fractions contain 1–9 decimal digits and retain nanosecond precision. Output
//! uses the shortest exact fraction, omitting it for integral seconds. Client
//! datetime types may have less precision: JavaScript `Date` stores milliseconds
//! and Python `datetime` stores microseconds. Use strings or a suitable temporal
//! type when all nine digits matter; the codec never silently rounds a value.
//!
//! `Timestamp` requires both its input date and its normalized UTC date to have
//! a year in 0001–9999 and be representable by Jiff. Its current maximum is
//! `9999-12-30T22:00:00.999999999Z`. Offsets are bounded by 23:59. The original
//! offset is not retained, and an offset is not a named time zone.
//! `LocalDateTime` identifies no instant; it additionally supports Jiff's years -9999–9999 using signed
//! six-digit years on input. Local types must not advertise the offset-bearing
//! JSON Schema `time` or `date-time` formats.
//!
//! `Span` retains years, months, weeks, days and clock units. It accepts an
//! optional sign followed by `P`, ordered integer Y/M/W/D fields and/or `T`
//! followed by H/M/S fields. Only the lowest clock unit can be fractional (1–9
//! digits, `.` separator). At least one unit is required; designators are
//! case-insensitive. Mixed weeks and other units are supported deliberately.
//! This is a Jiff calendar-span contract, not JSON Schema's `duration` format.
//! Calendar units are not implicitly converted to elapsed seconds.
//!
//! Calendar validity and Jiff's numeric ranges are checked by the codec.
//! Leap seconds, date/time extraction, Temporal annotations, and friendly spans
//! are rejected. Serialization also checks the declared date/timestamp range,
//! including values constructed directly by resolvers. Register, for example,
//! `.scalar("Timestamp", "::gqlift::scalars::jiff::Timestamp")` or
//! `.scalar("LocalDateTime", "::gqlift::scalars::jiff::LocalDateTime")`.
//! The Jiff dependency enables only `std`, without a time zone database.

pub use ::jiff::{
    Span, Timestamp,
    civil::{Date, DateTime as LocalDateTime, Time as LocalTime},
};

use crate::scalar::{Error, Kind, Scalar, Value};

/// A value does not satisfy its scalar's declared wire contract.
#[derive(Debug, snafu::Snafu)]
#[snafu(display("Expected {expected}."))]
pub struct InvalidFormat {
    /// Expected wire representation.
    pub expected: &'static str,
}

fn local_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    let start = usize::from(matches!(bytes.first(), Some(b'+' | b'-')));
    let year = start + if start == 1 { 6 } else { 4 };
    bytes.len() == year + 6
        && bytes[start..year].iter().all(u8::is_ascii_digit)
        && bytes[year] == b'-'
        && bytes[year + 1..year + 3].iter().all(u8::is_ascii_digit)
        && bytes[year + 3] == b'-'
        && bytes[year + 4..].iter().all(u8::is_ascii_digit)
}

fn date(value: &str) -> bool {
    value.len() == 10 && !value.starts_with("0000") && local_date(value)
}

fn time(value: &str, seconds_required: bool) -> bool {
    let (clock, fraction) = value
        .split_once('.')
        .map_or((value, None), |(clock, fraction)| (clock, Some(fraction)));
    let bytes = clock.as_bytes();
    if !matches!(bytes.len(), 5 | 8)
        || bytes[2] != b':'
        || !bytes[..2]
            .iter()
            .chain(&bytes[3..5])
            .all(u8::is_ascii_digit)
    {
        return false;
    }
    if bytes.len() == 5 {
        return !seconds_required && fraction.is_none();
    }
    bytes[5] == b':'
        && bytes[6..].iter().all(u8::is_ascii_digit)
        && bytes[6] < b'6'
        && fraction.is_none_or(|value| {
            (1..=9).contains(&value.len()) && value.bytes().all(|ch| ch.is_ascii_digit())
        })
}

fn datetime(value: &str) -> bool {
    value
        .split_once('T')
        .is_some_and(|(day, clock)| local_date(day) && time(clock, false))
}

fn timestamp(value: &str) -> bool {
    let valid_datetime = |value: &str| {
        value
            .split_once('T')
            .is_some_and(|(day, clock)| date(day) && time(clock, true))
    };
    if let Some(value) = value.strip_suffix('Z') {
        return valid_datetime(value);
    }
    let Some(split) = value.len().checked_sub(6) else {
        return false;
    };
    let Some((value, offset)) = value.split_at_checked(split) else {
        return false;
    };
    let bytes = offset.as_bytes();
    matches!(bytes[0], b'+' | b'-')
        && bytes[3] == b':'
        && bytes[1..3]
            .iter()
            .chain(&bytes[4..])
            .all(u8::is_ascii_digit)
        && &bytes[1..3] <= b"23".as_slice()
        && &bytes[4..] <= b"59".as_slice()
        && valid_datetime(value)
}

macro_rules! temporal_scalar {
    ($ty:ty, $expected:literal, $accept:expr, $output:expr) => {
        impl Scalar for $ty {
            type Value<'a> = Self;

            fn parse(value: Value<'_>) -> Result<Self, Error> {
                let Value::String(value) = value else {
                    return Err(Error::Type {
                        expected: Kind::String,
                        actual: value.kind(),
                    });
                };
                if !($accept)(&value) {
                    return Err(invalid_format($expected));
                }
                let parsed: Self = value.parse().map_err(|source| Error::Custom {
                    source: Box::new(source),
                })?;
                // Offset normalization can cross the supported UTC year boundary.
                if !($output)(&parsed) {
                    return Err(invalid_format($expected));
                }
                Ok(parsed)
            }

            fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
                if !($output)(&value) {
                    return Err(invalid_format($expected));
                }
                Ok(Value::String(value.to_string().into()))
            }

            fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
                *value
            }
        }
    };
}

fn invalid_format(expected: &'static str) -> Error {
    Error::Custom {
        source: Box::new(InvalidFormat { expected }),
    }
}

fn timestamp_in_range(value: &Timestamp) -> bool {
    const MIN: Timestamp = Timestamp::constant(-62_135_596_800, 0);
    // Compare whole instants: negative seconds truncate toward zero. Jiff's
    // native maximum is already stricter than the four-digit-year upper bound.
    (MIN..=Timestamp::MAX).contains(value)
}

temporal_scalar!(
    Date,
    "a calendar date in years 0001 through 9999 (YYYY-MM-DD)",
    date,
    |value: &Date| value.year() >= 1
);
temporal_scalar!(
    LocalTime,
    "a local time without an offset (HH:MM[:SS[.fraction]])",
    |value: &str| time(value, false),
    |_: &LocalTime| true
);
temporal_scalar!(
    LocalDateTime,
    "a local datetime without an offset (dateTHH:MM[:SS[.fraction]])",
    datetime,
    |_: &LocalDateTime| true
);
temporal_scalar!(
    Timestamp,
    "an RFC 3339 timestamp with seconds, up to nine fractional digits, and local/UTC years 0001 through 9999",
    timestamp,
    timestamp_in_range
);

impl Scalar for Span {
    type Value<'a> = Self;

    fn parse(value: Value<'_>) -> Result<Self, Error> {
        let Value::String(value) = value else {
            return Err(Error::Type {
                expected: Kind::String,
                actual: value.kind(),
            });
        };
        // Keep the public grammar stable independently of Jiff's permissive
        // parsing. Do not accept comma fractions or silently truncate precision.
        if !span_syntax(&value) {
            return Err(invalid_format(
                "a calendar span with at most nine fractional digits",
            ));
        }
        ::jiff::fmt::temporal::SpanParser::new()
            .parse_span(value.as_ref())
            .map_err(|source| Error::Custom {
                source: Box::new(source),
            })
    }

    fn serialize<'a>(value: Self) -> Result<Value<'a>, Error> {
        Ok(Value::String(value.to_string().into()))
    }

    fn borrow<'a, 'input: 'a>(value: &'a Self) -> Self {
        *value
    }
}

fn span_syntax(value: &str) -> bool {
    if !value.bytes().all(|byte| {
        byte.is_ascii_digit()
            || b"PTYMWDHS".contains(&byte.to_ascii_uppercase())
            || matches!(byte, b'+' | b'-' | b'.')
    }) {
        return false;
    }
    value.split_once('.').is_none_or(|(_, fraction)| {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        (1..=9).contains(&digits) && !fraction.contains('.')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<C: Scalar>(input: &str, expected: &str) {
        let value = C::parse(Value::String(input.into())).unwrap();
        let wire = C::serialize(value.clone()).unwrap();
        assert_eq!(wire, Value::String(expected.into()));
        let reparsed = C::parse(wire).unwrap();
        assert_eq!(
            C::serialize(reparsed).unwrap(),
            Value::String(expected.into())
        );
    }

    #[test]
    fn temporal_strings_round_trip_with_nanosecond_precision() {
        round_trip::<Date>("2024-02-29", "2024-02-29");
        round_trip::<Date>("0001-01-01", "0001-01-01");
        round_trip::<Date>("9999-12-31", "9999-12-31");
        round_trip::<LocalDateTime>("-000001-02-28T12:34", "-000001-02-28T12:34:00");
        round_trip::<LocalTime>("12:34", "12:34:00");
        round_trip::<LocalTime>("12:34:56.123456789", "12:34:56.123456789");
        round_trip::<LocalDateTime>(
            "2024-02-29T12:34:56.123456789",
            "2024-02-29T12:34:56.123456789",
        );
        round_trip::<Timestamp>(
            "2024-03-01T00:30:00.123456789+01:00",
            "2024-02-29T23:30:00.123456789Z",
        );
        round_trip::<Span>("PT1.123456789S", "PT1.123456789S");
        round_trip::<Span>("PT1H30M", "PT1H30M");
    }

    #[test]
    fn invalid_temporal_values_retain_the_jiff_error() {
        for result in [
            Date::parse(Value::String("2023-02-29".into())),
            Date::parse(Value::String("2024-13-01".into())),
        ] {
            let error = result.unwrap_err();
            let Error::Custom { source } = error else {
                panic!("expected a Jiff error")
            };
            assert!(source.downcast_ref::<::jiff::Error>().is_some());
        }
        assert!(LocalTime::parse(Value::String("25:00:00".into())).is_err());
        assert!(Timestamp::parse(Value::String("2024-01-01T12:00:00".into())).is_err());
        assert_eq!(
            Date::parse(Value::Integer(20_240_229)).unwrap_err().code(),
            "scalar_type"
        );
    }

    #[test]
    fn accepts_only_the_scalars_own_iso_form() {
        for value in [
            "2024-01-01T12:34:56",
            "2024-01-01[Europe/Paris]",
            "20240101",
            "not a date",
            "é",
            "-",
        ] {
            assert!(Date::parse(Value::String(value.into())).is_err(), "{value}");
        }
        for value in [
            "2024-01-01T12:34:56",
            "12:34:56Z",
            "12:34:56+01:00",
            "12:34:56[Europe/Paris]",
            "123456",
            "12:34:56.1234567890",
            "12:34:56.",
            "12:34.5",
        ] {
            assert!(
                LocalTime::parse(Value::String(value.into())).is_err(),
                "{value}"
            );
        }
        for value in [
            "2024-01-01",
            "2024-01-01 12:34:56",
            "2024-01-01T12:34:56Z",
            "2024-01-01T12:34:56+01:00",
            "2024-01-01T12:34:56[Europe/Paris]",
        ] {
            assert!(
                LocalDateTime::parse(Value::String(value.into())).is_err(),
                "{value}"
            );
        }
        for value in [
            "2024-01-01T12:34:56",
            "2024-01-01T12:34:56+0100",
            "2024-01-01T12:34:56+01:00[Europe/Paris]",
            "2024-01-01T12:34:56Z[u-ca=iso8601]",
        ] {
            assert!(
                Timestamp::parse(Value::String(value.into())).is_err(),
                "{value}"
            );
        }
        for value in ["1h 30m", "90 minutes", "PT1H 30m"] {
            assert!(Span::parse(Value::String(value.into())).is_err(), "{value}");
        }
    }

    #[test]
    fn native_iso_duration_parser_normalizes_designator_case() {
        for value in ["Pt1h", "pt1h", "PT1h", "Pt1H", "pT1H", "-Pt1H", "+pt1h"] {
            let expected = if value.starts_with('-') {
                "-PT1H"
            } else {
                "PT1H"
            };
            round_trip::<Span>(value, expected);
        }
        round_trip::<Span>("PT1H", "PT1H");
        round_trip::<Span>("-PT1H", "-PT1H");
    }

    #[test]
    fn span_duration_retains_calendar_components() {
        let input = "P5y1w10dT5h59m";
        let expected = Span::new().years(5).weeks(1).days(10).hours(5).minutes(59);
        let parsed: Span = Span::parse(Value::String(input.into())).unwrap();
        assert_eq!(parsed, expected.fieldwise());
        let wire = Span::serialize(Span::borrow(&parsed)).unwrap();
        assert_eq!(wire, Value::String("P5Y1W10DT5H59M".into()));
        assert_eq!(Span::parse(wire).unwrap().fieldwise(), parsed.fieldwise());

        for value in [
            "P1Y",
            "P1M",
            "P1W",
            "P1D",
            "P1W1DT13H23M34S",
            "P1Y2M3W4DT5H6M7.123456789S",
            "-P1Y2M3DT4H",
        ] {
            round_trip::<Span>(value, value);
        }
        assert_ne!(
            Span::parse(Value::String("P1D".into()))
                .unwrap()
                .fieldwise(),
            Span::parse(Value::String("PT24H".into()))
                .unwrap()
                .fieldwise(),
        );
        assert_ne!(
            Span::parse(Value::String("P1M".into()))
                .unwrap()
                .fieldwise(),
            Span::parse(Value::String("PT1M".into()))
                .unwrap()
                .fieldwise(),
        );
    }

    #[test]
    fn span_duration_reports_native_parse_errors_and_wrong_wire_types() {
        for value in ["P", "PT", "P1Y-1M", "P999999999999999999999Y"] {
            let error = Span::parse(Value::String(value.into())).unwrap_err();
            let Error::Custom { source } = error else {
                panic!("expected native parse error")
            };
            assert!(source.downcast_ref::<::jiff::Error>().is_some(), "{value}");
        }
        for value in [Value::Integer(42), Value::Null, Value::List(vec![])] {
            assert_eq!(Span::parse(value).unwrap_err().code(), "scalar_type");
        }
    }

    #[test]
    fn span_wire_syntax_errors_use_invalid_format() {
        for text in ["PT0,5S", "PT0.1234567890S", "1 month", "5y 1w 10d 5h 59m"] {
            let Error::Custom { source } = Span::parse(Value::String(text.into())).unwrap_err()
            else {
                panic!("expected a wire format error");
            };
            assert!(source.downcast_ref::<InvalidFormat>().is_some(), "{text}");
        }
    }

    #[test]
    fn leap_seconds_are_rejected_in_every_time_bearing_scalar() {
        for clock in ["23:59:60", "23:59:60.123456789"] {
            assert!(LocalTime::parse(Value::String(clock.into())).is_err());
            let local = format!("2016-12-31T{clock}");
            assert!(LocalDateTime::parse(Value::String(local.clone().into())).is_err());
            for offset in ["Z", "+00:00", "+01:00"] {
                assert!(
                    Timestamp::parse(Value::String(format!("{local}{offset}").into())).is_err()
                );
            }
        }
        round_trip::<LocalTime>("23:59:59.999999999", "23:59:59.999999999");
        round_trip::<LocalDateTime>("2016-12-31T23:59:59", "2016-12-31T23:59:59");
        round_trip::<Timestamp>("2016-12-31T23:59:59Z", "2016-12-31T23:59:59Z");
    }

    #[test]
    fn standard_formats_have_explicit_input_and_output_ranges() {
        for text in [
            "0000-01-01",
            "-000001-01-01",
            "+002024-01-01",
            "2024-01-01\n",
        ] {
            assert!(Date::parse(Value::String(text.into())).is_err(), "{text}");
        }
        for year in [-9999, -1, 0] {
            assert!(Date::serialize(Date::new(year, 1, 1).unwrap()).is_err());
        }
        for text in [
            "2024-01-01T12:30Z",
            "2024-01-01t12:30:00z",
            "2024-01-01T12:30:00+24:00",
            "2024-01-01T12:30:00+01:60",
            "0000-01-01T00:00:00Z",
            "-000001-01-01T00:00:00Z",
            "0001-01-01T00:00:00+00:01",
            "0001-01-01T00:00:59.5+00:01",
            "0001-01-01T00:00:59.999999999+00:01",
            "9999-12-31T23:59:59-00:01",
            "2024-01-01T12:30:00.1234567890Z",
            "2024-01-01T12:30:00Z\n",
        ] {
            assert!(
                Timestamp::parse(Value::String(text.into())).is_err(),
                "{text}"
            );
        }
        for text in [
            "0000-12-31T23:59:59Z",
            "0000-12-31T23:59:59.5Z",
            "0000-12-31T23:59:59.999999999Z",
            "-000001-01-01T00:00:00Z",
        ] {
            let value: Timestamp = text.parse().unwrap();
            assert!(Timestamp::serialize(value).is_err(), "{text}");
        }
        for text in [
            "0001-01-01T00:00:00Z",
            "0001-01-01T00:00:00.000000001Z",
            "9999-12-30T22:00:00.999999999Z",
        ] {
            round_trip::<Timestamp>(text, text);
        }
        round_trip::<Timestamp>("0001-01-01T00:01:00+00:01", "0001-01-01T00:00:00Z");
        round_trip::<Timestamp>("2024-01-01T23:59:00+23:59", "2024-01-01T00:00:00Z");
        round_trip::<Timestamp>("2024-01-01T00:00:00-00:00", "2024-01-01T00:00:00Z");
    }

    #[test]
    fn local_values_do_not_imply_an_instant_and_spans_do_not_round_precision() {
        round_trip::<LocalDateTime>("0000-01-01T00:00", "0000-01-01T00:00:00");
        round_trip::<LocalDateTime>("+002024-01-01T12:30", "2024-01-01T12:30:00");
        for text in ["PT0.1234567890S", "PT0,5S", "PT1.5H30M"] {
            assert!(Span::parse(Value::String(text.into())).is_err(), "{text}");
        }
        round_trip::<Span>("PT1.5H", "PT1H30M");
        round_trip::<Span>("PT1.5M", "PT1M30S");
    }
}
