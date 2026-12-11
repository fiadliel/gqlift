//! Run each regression against the two production paths and three prototypes.
#[path = "../../../../bench/json/providers.rs"]
pub mod tokens;

use gqlift::input::VariableValues;
use tokens::{Hybrid, Serde, Sonic, Tokens};

pub struct Providers<'a> {
    raw: gqlift_server::JsonVariables<'a>,
    dom: serde_json::Value,
    serde: Tokens<'a, Serde>,
    sonic: Tokens<'a, Sonic>,
    hybrid: Hybrid<'a>,
}

impl<'a> Providers<'a> {
    pub fn parse(body: &'a str) -> Self {
        Self {
            raw: serde_json::from_str(body).unwrap(),
            dom: serde_json::from_str(body).unwrap(),
            serde: Tokens::parse(body).expect("serde tokens"),
            sonic: Tokens::parse(body).expect("sonic tokens"),
            hybrid: Hybrid::parse(body).expect("hybrid tokens"),
        }
    }
    pub fn all(&self) -> [&dyn VariableValues; 5] {
        [&self.raw, &self.dom, &self.serde, &self.sonic, &self.hybrid]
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
