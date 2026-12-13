//! Direct JSON encoding for completed scalars, response lists and error payloads.

use crate::{
    ExtensionValue, FieldError,
    wiring::output::{Aborted, Buffer, ObjectWriter, Value},
};

/// Error payloads contain only built-in values. Their writers can abort
/// only on a byte limit, which standalone error encoding does not impose.
pub(crate) fn unbounded_error(
    output: &mut Vec<u8>,
    encode: impl FnOnce(&mut Buffer<'_>) -> Result<(), Aborted>,
) {
    encode(&mut Buffer::unbounded(output)).expect("unbounded error encoding cannot fail");
}

pub(crate) fn errors(output: &mut Vec<u8>, errors: &[FieldError]) {
    unbounded_error(output, |buffer| errors_into(buffer, errors));
}

/// Append a public request error as a JSON object.
///
/// # Errors
/// Returns [`Aborted`] if the output limit is exceeded.
pub fn request_error_into(
    output: &mut Buffer<'_>,
    error: &crate::ResolverError,
) -> Result<(), Aborted> {
    output.extend_from_slice(b"{\"message\":")?;
    output.write_str(error.message())?;
    if !error.extensions().is_empty() {
        output.extend_from_slice(b",\"extensions\":")?;
        map_into(output, error.extensions())?;
    }
    output.push(b'}')
}

/// Append the public field errors as a JSON array.
///
/// # Errors
/// Returns [`Aborted`] if the output limit is exceeded.
pub fn errors_into(output: &mut Buffer<'_>, errors: &[FieldError]) -> Result<(), Aborted> {
    array(output, errors, field_error_into)
}

/// Write array delimiters and separators once for all response element types.
#[inline]
pub(crate) fn array<'a, T>(
    output: &mut Buffer<'_>,
    items: &'a [T],
    mut write: impl FnMut(&mut Buffer<'_>, &'a T) -> Result<(), Aborted>,
) -> Result<(), Aborted> {
    output.push(b'[')?;
    for (index, item) in items.iter().enumerate() {
        if index != 0 {
            output.push(b',')?;
        }
        write(output, item)?;
    }
    output.push(b']')
}

pub(crate) fn field_error_into(output: &mut Buffer<'_>, error: &FieldError) -> Result<(), Aborted> {
    output.extend_from_slice(b"{\"message\":")?;
    output.write_str(error.message())?;
    if !error.locations.is_empty() {
        output.extend_from_slice(b",\"locations\":")?;
        array(output, &error.locations, |output, location| {
            output.extend_from_slice(b"{\"line\":")?;
            integer_into(output, location.line)?;
            output.extend_from_slice(b",\"column\":")?;
            integer_into(output, location.column)?;
            output.push(b'}')
        })?;
    }
    if !error.path.is_empty() {
        output.extend_from_slice(b",\"path\":")?;
        path_into(output, &error.path)?;
    }
    if !error.error.extensions().is_empty() {
        output.extend_from_slice(b",\"extensions\":")?;
        map_into(output, error.error.extensions())?;
    }
    output.push(b'}')
}

pub(crate) fn input_error_into(
    output: &mut Buffer<'_>,
    error: &crate::input::InputError,
) -> Result<(), Aborted> {
    output.extend_from_slice(b"{\"message\":")?;
    output.write_str(&error.message())?;
    output.extend_from_slice(b",\"extensions\":{\"code\":")?;
    output.write_str(error.code())?;
    if !error.path().is_empty() {
        output.extend_from_slice(b",\"inputPath\":")?;
        path_into(output, error.path())?;
    }
    output.extend_from_slice(b"}}")
}

fn map_into(
    output: &mut Buffer<'_>,
    entries: &std::collections::BTreeMap<String, ExtensionValue>,
) -> Result<(), Aborted> {
    let mut object = ObjectWriter::new(output);
    for (key, value) in entries {
        object.field(key, |output| extension_into(output, value))?;
    }
    object.finish()
}

fn extension_into(output: &mut Buffer<'_>, value: &ExtensionValue) -> Result<(), Aborted> {
    match value {
        ExtensionValue::Null => output.extend_from_slice(b"null"),
        ExtensionValue::String(value) => output.write_str(value),
        ExtensionValue::Int(value) => integer_into(output, *value),
        ExtensionValue::Float(value) => float_into(output, *value),
        ExtensionValue::Boolean(value) => boolean_into(output, *value),
        ExtensionValue::Map(entries) => map_into(output, entries),
        ExtensionValue::List(items) => array(output, items, extension_into),
    }
}

fn integer_into(output: &mut Buffer<'_>, value: impl itoa::Integer) -> Result<(), Aborted> {
    output.extend_from_slice(itoa::Buffer::new().format(value).as_bytes())
}

fn float_into(output: &mut Buffer<'_>, value: f64) -> Result<(), Aborted> {
    if value.is_finite() {
        output.extend_from_slice(zmij::Buffer::new().format_finite(value).as_bytes())
    } else {
        output.extend_from_slice(b"null")
    }
}

fn boolean_into(output: &mut Buffer<'_>, value: bool) -> Result<(), Aborted> {
    output.extend_from_slice(if value { b"true" } else { b"false" })
}

/// Append a response or input path as a JSON array.
///
/// # Errors
/// Returns [`Aborted`] if the output limit is exceeded.
pub fn path_into(output: &mut Buffer<'_>, path: &[crate::PathSegment]) -> Result<(), Aborted> {
    array(output, path, |output, segment| match segment {
        crate::PathSegment::Field(key) => output.write_str(key),
        crate::PathSegment::OwnedField(key) => output.write_str(key),
        crate::PathSegment::Index(index) => integer_into(output, *index),
    })
}

pub(crate) fn scalar(output: &mut Buffer<'_>, value: &Value<'_>) -> Result<(), Aborted> {
    match value {
        Value::Null => output.extend_from_slice(b"null"),
        Value::Text(value) => output.write_str(value),
        Value::Enum(value) => output.write_str(value),
        Value::Int(value) => integer_into(output, *value),
        Value::Int64(value) => integer_into(output, *value),
        Value::UInt64(value) => integer_into(output, *value),
        Value::Float(value) => float_into(output, *value),
        Value::Boolean(value) => boolean_into(output, *value),
        Value::List(values) => array(output, values, scalar),
        Value::Object(fields) => {
            output.push(b'{')?;
            for (index, (key, value)) in fields.iter().enumerate() {
                if index != 0 {
                    output.push(b',')?;
                }
                output.write_str(key)?;
                output.push(b':')?;
                scalar(output, value)?;
            }
            output.push(b'}')
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiring::output::WriteError;

    fn check_limits(expected: &[u8], encode: impl Fn(&mut Buffer<'_>) -> Result<(), Aborted>) {
        for limit in 0..=expected.len() {
            let mut bytes = b":".to_vec();
            let mut buffer = Buffer::bounded(&mut bytes, limit);
            let result = encode(&mut buffer);
            if limit == expected.len() {
                result.unwrap();
                assert_eq!(&bytes[1..], expected);
            } else {
                assert_eq!(result, Err(Aborted));
                assert!(matches!(
                    buffer.take_error(),
                    Some(WriteError::LimitExceeded)
                ));
                assert!(bytes.len() <= limit + 1);
            }
            assert_eq!(bytes[0], b':');
        }
    }

    #[test]
    fn scalar_objects_keep_wire_order_and_escape_nested_values() {
        let value = Value::Object(vec![
            (
                "z\"".into(),
                Value::List(vec![
                    Value::Text("é\n".into()),
                    Value::UInt64(u64::MAX),
                    Value::Object(vec![]),
                ]),
            ),
            ("a".into(), Value::List(vec![])),
        ]);
        check_limits(
            r#"{"z\"":["é\n",18446744073709551615,{}],"a":[]}"#.as_bytes(),
            |output| scalar(output, &value),
        );
    }

    #[test]
    fn error_extensions_keep_key_order_and_encode_nonfinite_floats_as_null() {
        let value = ExtensionValue::Map(
            [
                ("z".into(), ExtensionValue::List(vec![])),
                (
                    "a".into(),
                    ExtensionValue::List(vec![
                        ExtensionValue::Float(f64::NAN),
                        ExtensionValue::Boolean(true),
                    ]),
                ),
            ]
            .into(),
        );
        check_limits(br#"{"a":[null,true],"z":[]}"#, |output| {
            extension_into(output, &value)
        });
    }
}
