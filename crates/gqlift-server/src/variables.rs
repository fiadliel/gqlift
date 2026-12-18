mod decode;
mod indexed;
mod object;
mod validate;

use std::{borrow::Cow, collections::HashMap};

use gqlift::input::{Input, InputError, InputErrorKind, Value, VariableValues};

pub use indexed::IndexedJson;
pub(crate) use object::{Text, unique_fields};
pub(crate) use validate::valid_raw_strings_and_depth;
pub use validate::validate_json;

/// A borrowed variable object. Values remain raw JSON until binding requests them.
/// Unescaped strings and number tokens borrow the request body. Numeric
/// conversion happens during binding, once the destination type is known.
#[derive(Debug, Default)]
pub struct JsonVariables<'a>(HashMap<Cow<'a, str>, &'a str>);

impl<'a> JsonVariables<'a> {
    /// Index the fields of a JSON object, keeping the last value for duplicate keys.
    ///
    /// Values retain their original spelling. Decoding a requested value checks
    /// its Unicode escapes and nesting depth. Use [`validate_json`] first if you
    /// need those checks for ignored and overwritten values too.
    ///
    /// # Errors
    /// Returns an error for invalid JSON syntax, invalid keys, or a non-object root.
    pub fn parse(text: &'a str) -> serde_json::Result<Self> {
        let mut fields = HashMap::new();
        let parsed = object::visit_fields(text, |key, raw| {
            fields.insert(key, raw);
        });
        if parsed.is_none() {
            // Recover the syntax error with its location for malformed input.
            validate_json(text.as_bytes())?;
            return Err(serde::de::Error::custom("expected a JSON variables object"));
        }
        Ok(Self(fields))
    }

    /// Select a small, fixed set of fields without building a variable map.
    ///
    /// The array follows the requested name order. Missing fields are `None`,
    /// explicit nulls are `Some("null")`, and the last occurrence wins.
    /// Returns `None` if the input cannot be parsed as an object. As with
    /// [`Self::parse`], use [`validate_json`] first for full validation.
    #[must_use]
    pub fn select<const N: usize>(text: &'a str, names: [&str; N]) -> Option<[Option<&'a str>; N]> {
        let mut fields = [None; N];
        object::visit_fields(text, |key, raw| {
            for (slot, name) in fields.iter_mut().zip(names.iter()) {
                if key == *name {
                    *slot = Some(raw);
                }
            }
        })?;
        Some(fields)
    }

    /// Borrow a field's JSON spelling for protocol envelopes with nested objects.
    #[must_use]
    pub fn raw(&self, name: &str) -> Option<&'a str> {
        self.0.get(name).copied()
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
        decode_field(name, raw)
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
    fn selected_fields_follow_requested_order_and_decode_duplicate_keys() {
        let text = r#"{"x":0,"other":[],"y":null,"\u0078": 1.230e4}"#;
        assert_eq!(
            JsonVariables::select(text, ["y", "missing", "x", "x"]),
            Some([Some("null"), None, Some("1.230e4"), Some("1.230e4")])
        );
        assert_eq!(JsonVariables::select("[]", ["x"]), None);
        assert_eq!(JsonVariables::select(r#"{"x":1,"other":}"#, ["x"]), None);
    }

    #[test]
    fn raw_values_borrow_exact_tokens_and_preserve_markers() {
        let text =
            r#"{"x":null,"\u0078":  {"$serde_json::private::RawValue":"false","n":1.2300e+4}  }"#;
        let vars = JsonVariables::parse(text).unwrap();
        let raw = vars.raw("x").unwrap();
        assert_eq!(
            raw,
            r#"{"$serde_json::private::RawValue":"false","n":1.2300e+4}"#
        );
        assert!(text.as_bytes().as_ptr_range().contains(&raw.as_ptr()));
    }

    #[test]
    fn variable_keys_borrow_unescaped_text_and_decode_escaped_names() {
        let text = r#"{"plain":1,"esc\u0061ped":2,"plain":3}"#;
        let variables = JsonVariables::parse(text).unwrap();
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
