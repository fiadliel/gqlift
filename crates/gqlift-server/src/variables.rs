mod decode;
mod indexed;
mod validate;

use std::{borrow::Cow, collections::HashMap, fmt};

use gqlift::input::{Input, InputError, InputErrorKind, Value, VariableValues};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::value::RawValue;

pub use indexed::IndexedJson;
pub(crate) use validate::valid_raw_strings_and_depth;
pub use validate::validate_json;

/// A borrowed variable object. Values remain raw JSON until binding requests them.
/// Unescaped strings and number tokens borrow the request body. Numeric
/// conversion happens during binding, once the destination type is known.
#[derive(Debug, Default)]
pub struct JsonVariables<'a>(HashMap<Cow<'a, str>, &'a RawValue>);

impl<'a> JsonVariables<'a> {
    /// Borrow a field's JSON spelling for protocol envelopes with nested objects.
    #[must_use]
    pub fn raw(&self, name: &str) -> Option<&'a RawValue> {
        self.0.get(name).copied()
    }
}

struct Key<'a>(Cow<'a, str>);

impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = Key<'de>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a variable name")
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                value: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(Key(Cow::Borrowed(value)))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(Key(Cow::Owned(value.to_owned())))
            }
            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(Key(Cow::Owned(value)))
            }
        }
        deserializer.deserialize_str(KeyVisitor)
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for JsonVariables<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct VariablesVisitor;
        impl<'de> Visitor<'de> for VariablesVisitor {
            type Value = JsonVariables<'de>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a variables object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = HashMap::new();
                while let Some((Key(key), value)) = map.next_entry::<Key<'de>, &'de RawValue>()? {
                    values.insert(key, value);
                }
                Ok(JsonVariables(values))
            }
        }
        let values: JsonVariables<'de> = deserializer.deserialize_map(VariablesVisitor)?;
        Ok(values)
    }
}

impl VariableValues for JsonVariables<'_> {
    fn validate(&self) -> Result<(), InputError> {
        Ok(())
    }

    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        self.0.keys().try_for_each(|name| visit(name))
    }
    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let Some(raw) = self.raw(name) else {
            return Ok(Input::Missing);
        };
        decode_field(name, raw.get())
    }
}

// Both providers pass a single syntactically valid token with no surrounding whitespace.
fn decode_field<'a>(name: &str, raw: &'a str) -> Result<Input<Value<'a>>, InputError> {
    decode::decode(raw)
        .map(|value| match value {
            Value::Null => Input::Null,
            value => Input::Value(value),
        })
        .map_err(|()| {
            InputError::new(InputErrorKind::InvalidJson)
                .under(gqlift::PathSegment::OwnedField(name.to_owned()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variable_keys_borrow_unescaped_text_and_decode_escaped_names() {
        let text = r#"{"plain":1,"esc\u0061ped":2,"plain":3}"#;
        let variables: JsonVariables<'_> = serde_json::from_str(text).unwrap();
        assert!(
            variables
                .0
                .keys()
                .any(|key| matches!(key, Cow::Borrowed("plain")))
        );
        assert!(
            variables
                .0
                .keys()
                .any(|key| matches!(key, Cow::Owned(name) if name == "escaped"))
        );
        std::assert_matches!(
            variables.get("plain").unwrap(),
            Input::Value(Value::JsonNumber(Cow::Borrowed("3")))
        );
        std::assert_matches!(
            variables.get("escaped").unwrap(),
            Input::Value(Value::JsonNumber(Cow::Borrowed("2")))
        );
    }
}
