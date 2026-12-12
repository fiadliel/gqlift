//! Strict validation and top-level field indexing for movable request bodies.

use std::{collections::HashMap, ops::Range};

use bytes::Bytes;
use gqlift::input::{Input, InputError, InputErrorKind, Value, VariableValues};
use serde::Deserialize;

use super::{
    decode_field,
    validate::{Checked, MAX_DEPTH},
    validate_json,
};

type Fields = HashMap<String, Range<usize>>;

/// Validated JSON with a byte range for each top-level object field.
///
/// The index moves with the original buffer. Binding borrows strings and
/// number tokens from that buffer and only decodes requested fields.
/// Valid non-object JSON is retained so binding can report a shape error.
#[derive(Debug)]
pub struct IndexedJson {
    bytes: Bytes,
    fields: Option<Fields>,
}

impl IndexedJson {
    /// Validate a complete document, including ignored and overwritten fields.
    ///
    /// # Errors
    /// Returns the same syntax, Unicode or nesting errors as [validate_json].
    pub fn parse(bytes: Bytes) -> Result<Self, serde_json::Error> {
        let fields = match index_object(&bytes) {
            Some((fields, depth)) => {
                // A field parsed separately gets one extra level of recursion.
                // At the boundary, recheck with the root included. Serde can
                // expose a high-precision number as a map, inflating our count.
                if depth >= MAX_DEPTH {
                    validate_json(&bytes)?;
                }
                Some(fields)
            }
            None => {
                // Preserve errors and their original line and column numbers.
                validate_json(&bytes)?;
                None
            }
        };
        Ok(Self { bytes, fields })
    }

    /// The original document, including any surrounding whitespace.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    fn fields(&self) -> Result<&Fields, InputError> {
        self.fields
            .as_ref()
            .ok_or_else(|| InputError::new(InputErrorKind::VariablesObject))
    }
}

impl VariableValues for IndexedJson {
    fn validate(&self) -> Result<(), InputError> {
        self.fields().map(drop)
    }

    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        self.fields()?.keys().try_for_each(|name| visit(name))
    }

    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let Some(range) = self.fields()?.get(name) else {
            return Ok(Input::Missing);
        };
        let raw = std::str::from_utf8(&self.bytes[range.clone()])
            .map_err(|_| InputError::new(InputErrorKind::InvalidJson))?;
        decode_field(name, raw)
    }
}

// Only the four JSON whitespace bytes are permitted between tokens.
fn whitespace(input: &[u8]) -> &[u8] {
    let count = input
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
        .count();
    &input[count..]
}

// StreamDeserializer exposes the end of one token without reading the next
// member. Serde handles every key, value and nested delimiter.
fn token<'a, T: Deserialize<'a>>(input: &'a [u8]) -> Option<(T, &'a [u8])> {
    let mut stream = serde_json::Deserializer::from_slice(input).into_iter::<T>();
    let value = stream.next()?.ok()?;
    Some((value, &input[stream.byte_offset()..]))
}

fn index_object(bytes: &[u8]) -> Option<(Fields, u8)> {
    let mut rest = whitespace(whitespace(bytes).strip_prefix(b"{")?);
    let mut fields = Fields::new();
    let mut max_field_depth = 0;
    if !rest.starts_with(b"}") {
        loop {
            let (name, tail) = token::<String>(rest)?;
            let value = whitespace(whitespace(tail).strip_prefix(b":")?);
            let (checked, tail) = token::<Checked<true>>(value)?;
            // Include earlier occurrences even when a duplicate replaces the range.
            max_field_depth = max_field_depth.max(checked.depth);
            let start = bytes.len() - value.len();
            let end = bytes.len() - tail.len();
            fields.insert(name, start..end);

            rest = whitespace(tail);
            if rest.starts_with(b"}") {
                break;
            }
            rest = whitespace(rest.strip_prefix(b",")?);
        }
    }
    if !whitespace(rest.strip_prefix(b"}")?).is_empty() {
        return None;
    }
    Some((fields, max_field_depth))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_counts_nested_containers_and_ignores_string_contents() {
        let body = format!(
            r#"{{"rows":[{}],"text":"{}"}}"#,
            [r#"{"value":true}"#; 200].join(","),
            "[{".repeat(256)
        );
        let (_, depth) = index_object(body.as_bytes()).unwrap();
        assert_eq!(depth, 2);
    }

    #[test]
    fn depth_includes_overwritten_fields_and_earlier_siblings() {
        let body = br#"{"x":[{"a":[{}],"b":null},false],"x":0}"#;
        let (_, depth) = index_object(body).unwrap();
        assert_eq!(depth, 4);
    }
}
