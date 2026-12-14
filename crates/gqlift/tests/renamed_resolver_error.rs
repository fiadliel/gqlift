//! Only the alias is in scope, as with a renamed Cargo dependency.

#![no_implicit_prelude]

extern crate gqlift as my_api;
extern crate std;

use std::{error::Error, fmt};

#[derive(Debug, my_api::ResolverError)]
#[gqlift(crate = "my_api")]
enum Failure {
    #[gqlift(code = "unavailable", message = "Try again later.")]
    Unavailable(u32),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self::Unavailable(id) = self;
        std::write!(f, "Unavailable record {id}")
    }
}

impl Error for Failure {}

#[test]
fn renamed_dependency_and_tuple_variant() {
    fn lookup() -> my_api::Result<()> {
        std::result::Result::Err(Failure::Unavailable(42))?;
        std::result::Result::Ok(())
    }
    let error = lookup().unwrap_err();
    std::assert_eq!(error.code(), std::option::Option::Some("unavailable"));
    std::assert_eq!(error.message(), "Try again later.");
    std::assert!(error.source().unwrap().is::<Failure>());
}
