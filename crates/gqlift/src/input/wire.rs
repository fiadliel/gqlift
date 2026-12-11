//! Deserialize directly into the coercion vocabulary without an intermediate DOM.

use std::{borrow::Cow, collections::HashMap, fmt};

use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};

use super::{Input, Value};

// A local wrapper makes map keys borrow unescaped input, just like string values.
enum Key<'a> {
    Field(Cow<'a, str>),
    Number,
}
impl<'de> Deserialize<'de> for Key<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // With arbitrary_precision, serde_json delivers numbers as a synthetic
        // single-entry map. Real JSON keys honor a newtype request, while the
        // synthetic key directly visits a borrowed string. Distinguish the two
        // so an object with the marker's spelling stays an object.
        struct KeyVisitor(bool);
        impl<'de> Visitor<'de> for KeyVisitor {
            type Value = Key<'de>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object key")
            }
            fn visit_newtype_struct<D: Deserializer<'de>>(
                self,
                de: D,
            ) -> Result<Self::Value, D::Error> {
                de.deserialize_str(KeyVisitor(true))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                value: &'de str,
            ) -> Result<Self::Value, E> {
                if !self.0 && value == "$serde_json::private::Number" {
                    Ok(Key::Number)
                } else {
                    Ok(Key::Field(Cow::Borrowed(value)))
                }
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(Key::Field(Cow::Owned(value.to_owned())))
            }
            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(Key::Field(Cow::Owned(value)))
            }
        }
        deserializer.deserialize_newtype_struct("Key", KeyVisitor(false))
    }
}

impl<'de> Deserialize<'de> for Value<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ValueVisitor;
        impl<'de> Visitor<'de> for ValueVisitor {
            type Value = Value<'de>;
            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON input value")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(Value::Null)
            }
            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(Value::Boolean(value))
            }
            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(Value::Int(value.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(Value::Int(value.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                Ok(Value::Float(value))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                value: &'de str,
            ) -> Result<Self::Value, E> {
                Ok(Value::Text(Cow::Borrowed(value)))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(Value::Text(Cow::Owned(value.to_owned())))
            }
            fn visit_string<E: serde::de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(Value::Text(Cow::Owned(value)))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(Value::List(values))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                const LINEAR_SCAN_THRESHOLD: usize = 16;

                let mut fields: Vec<(Cow<'de, str>, Input<Value<'de>>)> = Vec::new();
                let mut indices: Option<HashMap<Cow<'de, str>, usize>> = None;
                while let Some(key) = map.next_key::<Key<'de>>()? {
                    let Key::Field(key) = key else {
                        return Ok(super::value::json_number(Cow::Owned(map.next_value()?)));
                    };
                    let value = map.next_value::<Value<'de>>()?;
                    // Match the existing JSON API's last-value-wins behavior without
                    // degrading to O(n^2) on large objects.
                    if let Some(index) = &mut indices {
                        if let Some(&slot) = index.get(key.as_ref()) {
                            fields[slot].1 = Input::Value(value);
                        } else {
                            let slot = fields.len();
                            index.insert(key.clone(), slot);
                            fields.push((key, Input::Value(value)));
                        }
                    } else if let Some((_, previous)) =
                        fields.iter_mut().find(|(name, _)| *name == key)
                    {
                        *previous = Input::Value(value);
                    } else {
                        fields.push((key, Input::Value(value)));
                        if fields.len() == LINEAR_SCAN_THRESHOLD {
                            let mut index = HashMap::with_capacity(fields.len() * 2);
                            for (slot, (name, _)) in fields.iter().enumerate() {
                                index.insert(name.clone(), slot);
                            }
                            indices = Some(index);
                        }
                    }
                }
                Ok(Value::Object(fields))
            }
        }
        deserializer.deserialize_any(ValueVisitor)
    }
}

impl Value<'_> {
    /// Retain an input value independently of its wire buffer.
    ///
    /// Recursively copies borrowed text and object keys while moving owned buffers.
    #[must_use]
    pub fn into_owned(self) -> Value<'static> {
        match self {
            Self::Null => Value::Null,
            Self::Text(text) => Value::Text(Cow::Owned(text.into_owned())),
            Self::StringLiteral(text) => Value::StringLiteral(Cow::Owned(text.into_owned())),
            Self::Enum(text) => Value::Enum(Cow::Owned(text.into_owned())),
            Self::IntegerText(text) => Value::IntegerText(Cow::Owned(text.into_owned())),
            Self::LargeJsonInteger(text) => Value::LargeJsonInteger(Cow::Owned(text.into_owned())),
            Self::Int(value) => Value::Int(value),
            Self::Float(value) => Value::Float(value),
            Self::RoundedFraction(value) => Value::RoundedFraction(value),
            Self::FloatLiteral(value) => Value::FloatLiteral(value),
            Self::Boolean(value) => Value::Boolean(value),
            Self::List(values) => Value::List(values.into_iter().map(Value::into_owned).collect()),
            Self::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| {
                        (Cow::Owned(key.into_owned()), value.map(Value::into_owned))
                    })
                    .collect(),
            ),
            Self::Invalid => Value::Invalid,
            Self::Cached(reference) => Value::Cached(reference),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::*;

    #[test]
    fn number_marker_in_a_real_object_is_a_field() {
        let json = r#"{"$serde_json::private::Number":"123.5"}"#;
        let Value::Object(fields) = serde_json::from_str::<Value<'_>>(json).unwrap() else {
            panic!("expected object");
        };
        assert_eq!(fields[0].0, "$serde_json::private::Number");
        assert!(matches!(&fields[0].1, Input::Value(Value::Text(text)) if text == "123.5"));
    }

    #[test]
    fn small_object_deduplicates_with_last_value_wins_and_preserves_order() {
        let json = r#"{"a":1,"b":2,"a":3,"esc\u0061ped":4,"escaped":5}"#;
        let Value::Object(fields) = serde_json::from_str::<Value<'_>>(json).unwrap() else {
            panic!("expected object");
        };
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].0, "a");
        assert!(matches!(fields[0].1, Input::Value(Value::Int(3))));
        assert_eq!(fields[1].0, "b");
        assert!(matches!(fields[1].1, Input::Value(Value::Int(2))));
        assert_eq!(fields[2].0, "escaped");
        assert!(matches!(fields[2].1, Input::Value(Value::Int(5))));
    }

    #[test]
    fn large_object_deduplicates_across_index_threshold() {
        let mut json = String::from("{");
        // 32 distinct keys to cross the linear-scan threshold, then overwrite keys
        // inserted both before and after the transition (including via JSON escape).
        for i in 0..32 {
            if i > 0 {
                json.push(',');
            }
            let _ = write!(json, r#""k{i}":{i}"#);
        }
        json.push_str(r#","k0":100,"k20":200,"\u006b1":101}"#);

        let Value::Object(fields) = serde_json::from_str::<Value<'_>>(&json).unwrap() else {
            panic!("expected object");
        };
        assert_eq!(fields.len(), 32);
        assert_eq!(fields[0].0, "k0");
        assert!(matches!(fields[0].1, Input::Value(Value::Int(100))));
        assert_eq!(fields[1].0, "k1");
        assert!(matches!(fields[1].1, Input::Value(Value::Int(101))));
        assert_eq!(fields[20].0, "k20");
        assert!(matches!(fields[20].1, Input::Value(Value::Int(200))));
        // Order of first appearance is preserved.
        for (i, (name, _)) in fields.iter().enumerate() {
            assert_eq!(name.as_ref(), format!("k{i}"));
        }
    }

    #[test]
    fn very_large_object_deserializes() {
        let count = 25_000;
        let mut json = String::with_capacity(count * 12);
        json.push('{');
        for i in 0..count {
            if i > 0 {
                json.push(',');
            }
            let _ = write!(json, r#""k{i}":{i}"#);
        }
        json.push('}');

        let Value::Object(fields) = serde_json::from_str::<Value<'_>>(&json).unwrap() else {
            panic!("expected object");
        };
        assert_eq!(fields.len(), count);
        assert_eq!(fields[0].0, "k0");
        assert_eq!(fields[count - 1].0, format!("k{}", count - 1));
    }
}
