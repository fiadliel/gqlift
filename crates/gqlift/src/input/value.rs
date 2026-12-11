//! Transport values and variable providers before schema coercion.

use std::borrow::Cow;

use super::{Input, InputError, InputErrorKind};

/// A parser-independent view of supplied JSON variables.
/// Implementations validate the outer object and materialize only requested values.
/// Text and object keys may borrow from the provider for the returned value's lifetime.
/// Values are uncoerced: generated binding applies schema types and defaults.
///
/// A provider can read directly from an application-owned map:
///
/// ```
/// use std::{borrow::Cow, collections::HashMap};
///
/// use gqlift::input::{Input, InputError, Value, VariableValues};
///
/// struct Variables<'a>(HashMap<&'a str, Option<&'a str>>);
///
/// impl VariableValues for Variables<'_> {
///     fn validate(&self) -> Result<(), InputError> {
///         Ok(())
///     }
///
///     fn visit_names(
///         &self,
///         visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
///     ) -> Result<(), InputError> {
///         self.0.keys().try_for_each(|name| visit(name))
///     }
///
///     fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
///         Ok(match self.0.get(name) {
///             None => Input::Missing,
///             Some(None) => Input::Null,
///             Some(Some(text)) => Input::Value(Value::Text(Cow::Borrowed(*text))),
///         })
///     }
/// }
///
/// let variables = Variables(HashMap::from([("name", Some("Ada")), ("nickname", None)]));
/// variables.validate()?;
/// std::assert_matches!(variables.get("absent")?, Input::Missing);
/// std::assert_matches!(variables.get("nickname")?, Input::Null);
/// std::assert_matches!(
///     variables.get("name")?,
///     Input::Value(Value::Text(Cow::Borrowed("Ada")))
/// );
/// # Ok::<(), InputError>(())
/// ```
pub trait VariableValues: Sync {
    /// Check that the variables container is an object.
    ///
    /// # Errors
    /// Returns a request error for an invalid container.
    fn validate(&self) -> Result<(), InputError>;
    /// Visit every supplied variable name without decoding its value.
    /// Called after validation by strict endpoint binding; ordinary GraphQL
    /// binding does not enumerate names. Stop and propagate any visitor error.
    ///
    /// # Errors
    /// Returns a provider or visitor error.
    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError>;
    /// Read one variable, preserving omission and explicit null.
    ///
    /// Return [`Input::Missing`] for an absent key, [`Input::Null`] for explicit
    /// null, and [`Input::Value`] for a supplied value. Use [`Value::Text`] for
    /// JSON strings (including enum names), and [`Value::Null`] for null list items.
    ///
    /// # Errors
    /// Returns a request error if the value cannot be decoded.
    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError>;
}

impl VariableValues for serde_json::Value {
    fn validate(&self) -> Result<(), InputError> {
        self.is_object()
            .then_some(())
            .ok_or_else(|| InputError::new(InputErrorKind::VariablesObject))
    }
    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        self.as_object()
            .ok_or_else(|| InputError::new(InputErrorKind::VariablesObject))?
            .keys()
            .try_for_each(|name| visit(name))
    }
    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        Ok(match self.as_object().and_then(|object| object.get(name)) {
            None => Input::Missing,
            Some(serde_json::Value::Null) => Input::Null,
            Some(value) => Input::Value(from_json(value)),
        })
    }
}

/// An uncoerced input value supplied by a transport or variable provider.
///
/// Preserves input presence and GraphQL literal syntax until schema coercion.
/// Custom codecs receive [`crate::scalar::Value`] after input conversion.
///
/// Use [`Text`](Self::Text), [`Int`](Self::Int), [`Float`](Self::Float),
/// [`Boolean`](Self::Boolean), [`List`](Self::List), and [`Object`](Self::Object)
/// for JSON-like data. Strings and keys can borrow request storage. Object entries
/// retain presence through [`Input`]; list items use [`Value::Null`] for null.
/// `serde::Deserialize` is implemented and borrows unescaped strings when supported
/// by the deserializer. Literal variants retain GraphQL syntax for query adapters.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Value<'a> {
    /// Explicit null, including a null list item or nested object value.
    Null,
    /// Transport text, also used for enum names supplied as JSON strings.
    Text(Cow<'a, str>),
    /// A quoted GraphQL string literal, distinct from an enum literal.
    StringLiteral(Cow<'a, str>),
    /// An unquoted GraphQL enum literal or a validated enum name.
    Enum(Cow<'a, str>),
    /// An integer before schema-specific range validation.
    Int(i128),
    /// Integer token digits retained before schema-specific parsing.
    IntegerText(Cow<'a, str>),
    /// JSON integer outside i64/u64. Custom scalars can inspect the exact
    /// integer, while numeric ID inputs remain limited to the 64-bit ranges.
    LargeJsonInteger(Cow<'a, str>),
    /// A transport number. Integral values can coerce to Int within its range
    /// or to ID when their absolute value is less than 2^53.
    Float(f64),
    /// A nonintegral JSON number rounded to an integral f64. Only floating
    /// point coercion may use the rounded value.
    RoundedFraction(f64),
    /// A GraphQL float literal, retaining its syntax for custom scalar parsing.
    FloatLiteral(f64),
    /// A boolean value.
    Boolean(bool),
    /// Ordered list items, including explicit nulls.
    List(Vec<Value<'a>>),
    /// Named object fields, preserving omission, null, and supplied values.
    Object(Vec<(Cow<'a, str>, Input<Value<'a>>)>),
    /// A value the transport cannot represent; coercion rejects it.
    Invalid,
    /// Binding-local reference; decode only with its originating scalar store.
    #[doc(hidden)]
    Cached(crate::wiring::input::ScalarRef),
}

// Called only for valid JSON numbers that rounded to integral f64s. Moving
// the decimal point by the exponent must leave no nonzero fractional digits.
fn is_decimal_integer(text: &str) -> bool {
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let mantissa = mantissa.trim_start_matches('-');
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let fraction = fraction.trim_end_matches('0');
    let whole_digits = whole.trim_end_matches('0');
    if fraction.is_empty() && whole_digits.is_empty() {
        return true;
    }
    if let Some(negative) = exponent.strip_prefix('-') {
        fraction.is_empty()
            && negative
                .parse::<usize>()
                .is_ok_and(|places| places <= whole.len() - whole_digits.len())
    } else {
        exponent
            .parse::<usize>()
            .is_ok_and(|places| places >= fraction.len())
    }
}

// Shared by the borrowed wire decoder and the JSON DOM provider after the
// ordinary signed and unsigned 64-bit integer paths.
pub(super) fn json_number(text: Cow<'_, str>) -> Value<'_> {
    if text == "-0" {
        return Value::Int(0);
    }
    if !text.contains(['.', 'e', 'E']) {
        return Value::LargeJsonInteger(text);
    }
    match text.parse::<f64>() {
        Ok(number) if number.fract() == 0.0 && !is_decimal_integer(&text) => {
            Value::RoundedFraction(number)
        }
        Ok(number) if number.is_finite() => Value::Float(number),
        _ => Value::Invalid,
    }
}

/// Borrow text and object keys from a JSON value without applying schema coercion.
pub fn from_json(value: &serde_json::Value) -> Value<'_> {
    match value {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::String(value) => Value::Text(Cow::Borrowed(value)),
        serde_json::Value::Bool(value) => Value::Boolean(*value),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Value::Int(value.into())
            } else if let Some(value) = value.as_u64() {
                Value::Int(value.into())
            } else {
                json_number(Cow::Borrowed(value.as_str()))
            }
        }
        serde_json::Value::Array(values) => Value::List(values.iter().map(from_json).collect()),
        serde_json::Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, value)| (Cow::Borrowed(name.as_str()), Input::Value(from_json(value))))
                .collect(),
        ),
    }
}
