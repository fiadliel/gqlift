//! Cross-validator corpus derived from the real scalar parsers and serializers.
use std::sync::LazyLock;

use gqlift::{
    contract::ScalarContract,
    scalar::Value,
    scalars::{
        jiff,
        regexp::{IRegexp, Pattern, RegularExpression},
        uuid,
    },
};
use serde_json::{Value as Json, json};

macro_rules! pattern {
    ($name:ident, $expression:literal) => {
        pub struct $name;
        impl Pattern for $name {
            fn regexp() -> &'static IRegexp {
                static REGEXP: LazyLock<IRegexp> =
                    LazyLock::new(|| IRegexp::new($expression).unwrap());
                &REGEXP
            }
        }
    };
}
pattern!(Label, r"[\p{L}0-9^$]+");
pattern!(Dot, ".");
pattern!(Literal, "^$");
pattern!(Newline, "a\n");
pattern!(Category, r"\p{Zl}");
pattern!(NegatedCategory, r"[\P{L}]+");
pattern!(Classes, r"[-a-c\]]{1,3}");

fn corpus<S: ScalarContract>(name: &str, exact: bool, values: &[&str]) -> Json {
    let cases: Vec<_> = values
        .iter()
        .map(|text| match S::parse(Value::String((*text).into())) {
            Ok(value) => {
                let Value::String(output) = S::serialize(value).unwrap() else {
                    panic!("expected string scalar");
                };
                json!({"value":text, "accepted":true, "output":output})
            }
            Err(_) => json!({"value":text, "accepted":false}),
        })
        .collect();
    let text = S::text().expect("string codecs support textual bindings");
    std::assert_matches!(text.encoding, gqlift::contract::TextEncoding::String);
    json!({"name":name, "exact":exact, "input":S::json_input(), "output":S::json_output(), "text":text.schema, "cases":cases})
}

pub fn samples() -> Json {
    let uuids = [
        "550e8400-e29b-41d4-a716-446655440000",
        "550E8400-E29B-41D4-A716-446655440000",
        "550e8400e29b41d4a716446655440000",
        "urn:uuid:550e8400-e29b-41d4-a716-446655440000",
        "{550e8400-e29b-41d4-a716-446655440000}",
        "00000000-0000-0000-0000-000000000000",
        "00000000000000000000000000000000",
        "urn:uuid:00000000-0000-0000-0000-000000000000",
        "{00000000-0000-0000-0000-000000000000}",
        "ffffffff-ffff-ffff-ffff-ffffffffffff",
        "bad",
        "",
        "550e8400-e29b-41d4-a716-446655440000\n",
    ];
    let mut samples = vec![
        corpus::<uuid::Uuid>("UUID", true, &uuids),
        corpus::<uuid::NonNilUuid>("NonNilUUID", true, &uuids),
    ];
    samples.extend(temporal_samples());
    samples.extend([
        corpus::<RegularExpression<Label>>(
            "Label",
            true,
            &["Ada", "Été", "𐐀", "^$", "1", "", "Ada\n", "Ada\r", "🙂"],
        ),
        corpus::<RegularExpression<Dot>>(
            "Dot",
            true,
            &["a", "𐐀", "\n", "\r", "\u{2028}", "ab", ""],
        ),
        corpus::<RegularExpression<Literal>>("Literal", true, &["^$", "^$\n", "", "aa"]),
        corpus::<RegularExpression<Newline>>("Newline", true, &["a\n", "a\n\n", "a"]),
        corpus::<RegularExpression<Category>>("Category", true, &["\u{2028}", "\n", "a"]),
        corpus::<RegularExpression<NegatedCategory>>(
            "NegatedCategory",
            true,
            &["123", "🙂", "a", "𐐀", "\n"],
        ),
        corpus::<RegularExpression<Classes>>("Classes", true, &["-]a", "bc", "d", "", "abcd"]),
    ]);
    Json::Array(samples)
}

fn temporal_samples() -> [Json; 5] {
    [
        corpus::<jiff::Date>(
            "Date",
            true,
            &[
                "0001-01-01",
                "9999-12-31",
                "2024-02-29",
                "2000-02-29",
                "1900-02-29",
                "0000-01-01",
                "-000001-01-01",
                "+002024-01-01",
                "2023-02-29",
                "2024-04-31",
                "2024-01-01\n",
                "bad",
            ],
        ),
        corpus::<jiff::LocalTime>(
            "LocalTime",
            true,
            &[
                "12:30",
                "12:30:01.123456789",
                "23:59:60",
                "24:00",
                "12:60",
                "12:30Z",
                "12:30:01.1234567890",
                "12:30:00\n",
                "bad",
            ],
        ),
        corpus::<jiff::LocalDateTime>(
            "LocalDateTime",
            true,
            &[
                "2024-02-29T12:30",
                "-000001-01-01T00:00",
                "+002024-02-29T00:00",
                "0000-02-29T00:00",
                "-000004-02-29T00:00",
                "-000100-02-29T00:00",
                "-000000-01-01T00:00",
                "2023-02-29T00:00",
                "2024-01-01T00:00:00\n",
                "2024-01-01T00:00Z",
                "bad",
            ],
        ),
        corpus::<jiff::Timestamp>(
            "Timestamp",
            true,
            &[
                "2024-02-29T12:30:01.123456789+02:00",
                "2024-02-29T12:30Z",
                "0001-01-01T00:00:00Z",
                "9999-12-30T22:00:00.999999999Z",
                "2023-02-29T12:30:00Z",
                "1900-02-29T00:00:00Z",
                "2024-01-01T00:00:00+24:00",
                "2024-01-01T00:00:00+01:60",
                "2024-01-01t00:00:00z",
                "2024-01-01T00:00:00Z\n",
                "2024-01-01T00:00:00.1234567890Z",
                "-000001-01-01T00:00Z",
                "bad",
            ],
        ),
        corpus::<jiff::Span>(
            "Span",
            false,
            &[
                "P1Y2M3W4DT5H6M7.123456789S",
                "p1d",
                "-PT1S",
                "PT1.5H",
                "PT1.5M",
                "+pt1s",
                "PT0S",
                "PT0.1234567890S",
                "PT0,5S",
                "P",
                "PT",
                "bad",
            ],
        ),
    ]
}
