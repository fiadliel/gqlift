//! Application errors keep their private causes across resolver conversions.

use std::{error::Error, io};

use gqlift::ResolverError;
use snafu::{ResultExt, Snafu};

#[derive(Debug, Snafu, ResolverError)]
enum LookupError {
    #[snafu(display("Missing lookup key"))]
    #[gqlift(code = "missing_key")]
    Missing,
    #[snafu(display("Reading {path}"))]
    #[gqlift(code = "unavailable", message = "Try again later.")]
    Read { path: String, source: io::Error },
}

#[test]
fn question_mark_preserves_the_typed_source_chain_and_only_encodes_public_values() {
    fn lookup() -> gqlift::Result<()> {
        Err(io::Error::other("private backend")).context(ReadSnafu {
            path: "/private/path",
        })?;
        Ok(())
    }
    let error = lookup().unwrap_err();
    let cause = error.source().unwrap();
    assert!(cause.is::<LookupError>());
    assert_eq!(cause.to_string(), "Reading /private/path");
    assert_eq!(
        cause
            .source()
            .unwrap()
            .downcast_ref::<io::Error>()
            .unwrap()
            .to_string(),
        "private backend"
    );
    let mut encoded = Vec::new();
    error.encode_into(&mut encoded);
    assert_eq!(
        encoded,
        br#"{"message":"Try again later.","extensions":{"code":"unavailable"}}"#
    );
}

#[test]
fn code_alone_supplies_the_public_message() {
    let error = ResolverError::from(LookupError::Missing);
    assert_eq!(error.code(), Some("missing_key"));
    assert_eq!(error.message(), "missing_key");
    assert!(error.source().unwrap().is::<LookupError>());
}

#[test]
fn generic_struct_keeps_its_where_clause() {
    #[derive(Debug, Snafu, gqlift::ResolverError)]
    #[snafu(display("Invalid value {value}"))]
    #[gqlift(code = "invalid", message = "Check your input.")]
    struct Invalid<T>
    where
        T: std::fmt::Display + std::fmt::Debug,
    {
        value: T,
    }

    let error: ResolverError = Invalid { value: 42 }.into();
    assert_eq!(error.message(), "Check your input.");
    assert_eq!(
        error
            .source()
            .unwrap()
            .downcast_ref::<Invalid<i32>>()
            .unwrap()
            .value,
        42
    );
}

#[test]
fn generated_bindings_do_not_shadow_imported_names() {
    #[allow(non_camel_case_types)]
    struct source;
    #[allow(non_upper_case_globals)]
    const code: &str = "private";
    #[allow(non_upper_case_globals)]
    const message: &str = "private";

    #[derive(Debug, Snafu, ResolverError)]
    #[snafu(display("Private failure"))]
    #[gqlift(code = "public")]
    struct Failure;

    let _ = (source, code, message);
    let error = ResolverError::from(Failure);
    assert_eq!(error.code(), Some("public"));
    assert_eq!(error.message(), "public");
}

#[test]
fn self_in_bounds_refers_to_the_application_error() {
    trait Marker {}
    trait Handles<T> {}
    impl Handles<Failure<u8>> for u8 {}

    #[derive(Debug, ResolverError)]
    #[gqlift(code = "failed")]
    struct Failure<T: Handles<Self>>(T)
    where
        Self: Marker;

    impl<T: Handles<Self>> Marker for Failure<T> {}
    impl<T: Handles<Self>> std::fmt::Display for Failure<T> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Private failure")
        }
    }
    impl<T: Handles<Self> + std::fmt::Debug> Error for Failure<T> {}

    let error = ResolverError::from(Failure(1_u8));
    assert!(error.source().unwrap().is::<Failure<u8>>());
}
