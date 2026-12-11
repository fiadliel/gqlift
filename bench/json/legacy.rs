//! Previous Serde value decoder retained for differential tests and benchmarks.
use std::{
    borrow::{Borrow, Cow},
    collections::HashMap,
};

use gqlift::{
    PathSegment,
    input::{Input, InputError, InputErrorKind, Value, VariableValues},
};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize, Eq, PartialEq, Hash)]
struct Text<'a>(#[serde(borrow)] Cow<'a, str>);

impl Borrow<str> for Text<'_> {
    fn borrow(&self) -> &str {
        self.0.as_ref()
    }
}

pub struct Legacy<'a>(HashMap<Text<'a>, &'a RawValue>);

impl<'a> Legacy<'a> {
    pub fn parse(text: &'a str) -> Result<Self, ()> {
        serde_json::from_str(text).map(Self).map_err(|_| ())
    }
}

impl VariableValues for Legacy<'_> {
    fn validate(&self) -> Result<(), InputError> {
        Ok(())
    }

    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        self.0.keys().try_for_each(|name| visit(&name.0))
    }

    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let Some(raw) = self.0.get(name) else {
            return Ok(Input::Missing);
        };
        match serde_json::from_str::<Value>(raw.get()) {
            Ok(Value::Null) => Ok(Input::Null),
            Ok(value) => Ok(Input::Value(value)),
            Err(_) => Err(InputError::new(InputErrorKind::InvalidJson)
                .under(PathSegment::OwnedField(name.to_owned()))),
        }
    }
}
