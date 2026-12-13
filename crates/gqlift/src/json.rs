//! JSON encoding for format-neutral error payloads.

use crate::{
    ExtensionValue, FieldError,
    wiring::output::{Aborted, Buffer, Value},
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

pub(crate) fn request_error_into(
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

pub(crate) fn errors_into(output: &mut Buffer<'_>, errors: &[FieldError]) -> Result<(), Aborted> {
    output.push(b'[')?;
    for (index, error) in errors.iter().enumerate() {
        if index != 0 {
            output.push(b',')?;
        }
        field_error_into(output, error)?;
    }
    output.push(b']')
}

pub(crate) fn field_error_into(output: &mut Buffer<'_>, error: &FieldError) -> Result<(), Aborted> {
    output.extend_from_slice(b"{\"message\":")?;
    output.write_str(error.message())?;
    if !error.locations.is_empty() {
        output.extend_from_slice(b",\"locations\":[")?;
        for (index, location) in error.locations.iter().enumerate() {
            if index != 0 {
                output.push(b',')?;
            }
            output.extend_from_slice(b"{\"line\":")?;
            integer_into(output, location.line)?;
            output.extend_from_slice(b",\"column\":")?;
            integer_into(output, location.column)?;
            output.push(b'}')?;
        }
        output.push(b']')?;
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
    output.push(b'{')?;
    for (index, (key, value)) in entries.iter().enumerate() {
        if index != 0 {
            output.push(b',')?;
        }
        output.write_str(key)?;
        output.push(b':')?;
        extension_into(output, value)?;
    }
    output.push(b'}')
}

fn extension_into(output: &mut Buffer<'_>, value: &ExtensionValue) -> Result<(), Aborted> {
    match value {
        ExtensionValue::Null => output.extend_from_slice(b"null"),
        ExtensionValue::String(value) => output.write_str(value),
        ExtensionValue::Int(value) => integer_into(output, *value),
        ExtensionValue::Float(value) => float_into(output, *value),
        ExtensionValue::Boolean(value) => boolean_into(output, *value),
        ExtensionValue::Map(entries) => map_into(output, entries),
        ExtensionValue::List(items) => {
            output.push(b'[')?;
            for (index, value) in items.iter().enumerate() {
                if index != 0 {
                    output.push(b',')?;
                }
                extension_into(output, value)?;
            }
            output.push(b']')
        }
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

fn path_into(output: &mut Buffer<'_>, path: &[crate::PathSegment]) -> Result<(), Aborted> {
    output.push(b'[')?;
    for (index, segment) in path.iter().enumerate() {
        if index != 0 {
            output.push(b',')?;
        }
        match segment {
            crate::PathSegment::Field(key) => output.write_str(key)?,
            crate::PathSegment::OwnedField(key) => output.write_str(key)?,
            crate::PathSegment::Index(index) => integer_into(output, *index)?,
        }
    }
    output.push(b']')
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
        Value::List(values) => {
            output.push(b'[')?;
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    output.push(b',')?;
                }
                scalar(output, value)?;
            }
            output.push(b']')
        }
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
