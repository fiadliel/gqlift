//! Byte-parity normalization is tested once rather than in every fixture binary.

#[path = "support/response.rs"]
mod response;

use response::assert_equivalent;

#[test]
fn parity_preserves_data_extensions_and_escaped_strings_named_locations() {
    assert_equivalent(
        br#"{"data":{"locations":[{"line":9}],"z":1,"a":2},"errors":[{"message":"literal \"locations\":[]","path":["locations"],"extensions":{"locations":[{"line":5}],"z":0,"a":1}}]}"#,
        br#"{"data":{"locations":[{"line":9}],"z":1,"a":2},"errors":[{"message":"literal \"locations\":[]","locations":[{"line":1,"column":2}],"path":["locations"],"extensions":{"locations":[{"line":5}],"z":0,"a":1}}]}"#,
    );
}

#[test]
#[should_panic(expected = "response bytes differ")]
fn parity_rejects_reordered_fields_when_errors_are_present() {
    assert_equivalent(
        br#"{"data":{"z":1,"a":2},"errors":[{"message":"failed","path":["z"]}]}"#,
        br#"{"data":{"a":2,"z":1},"errors":[{"message":"failed","locations":[{"line":1,"column":2}],"path":["z"]}]}"#,
    );
}
