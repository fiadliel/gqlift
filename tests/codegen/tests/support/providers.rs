//! Exercise production variables, the owned DOM and the previous Serde decoder.
#[path = "../../../../bench/json/legacy.rs"]
pub mod legacy;

use gqlift::input::VariableValues;
use legacy::Legacy;

pub struct Providers<'a> {
    raw: gqlift_server::JsonVariables<'a>,
    dom: serde_json::Value,
    legacy: Legacy<'a>,
}

impl<'a> Providers<'a> {
    pub fn parse(body: &'a str) -> Self {
        Self {
            raw: gqlift_server::JsonVariables::parse(body).unwrap(),
            dom: serde_json::from_str(body).unwrap(),
            legacy: Legacy::parse(body).expect("legacy variables"),
        }
    }
    pub fn all(&self) -> [&dyn VariableValues; 3] {
        [&self.raw, &self.dom, &self.legacy]
    }
}

// These integration tests have no src/lib.rs to anchor the default seed path.
#[allow(
    dead_code,
    reason = "The scalar fixture uses the providers without a property test."
)]
pub fn property_config() -> proptest::test_runner::Config {
    use proptest::test_runner::{Config, FileFailurePersistence};
    Config {
        failure_persistence: Some(Box::new(FileFailurePersistence::WithSource(
            "proptest-regressions",
        ))),
        ..Config::default()
    }
}
