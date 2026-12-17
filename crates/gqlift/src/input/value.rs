//! Transport values and variable providers before schema coercion.

use std::borrow::Cow;

use super::{Input, InputError, InputErrorKind};

/// A parser-independent view of supplied JSON variables.
/// Implementations validate the outer object and materialize only requested values.
/// Text and object keys may borrow from the provider for the returned value's lifetime.
/// Values are uncoerced: generated binding applies schema types and defaults.
/// Each supplied variable can contain up to 128 nested lists or objects.
/// Providers must also bound any recursive work they do before returning.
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
    /// Value decoding errors start their path with the requested name,
    /// followed by any nested fields and list indices.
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
            Some(value) => Input::Value(from_json_at(value, 0).ok_or_else(|| depth_error(name))?),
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
    /// Complete numeric token from a JSON parser. Retain the decimal digits
    /// until binding can distinguish integer, float and custom scalar inputs.
    JsonNumber(Cow<'a, str>),
    /// A transport number. Integral values can coerce to Int within its range
    /// or to ID when their absolute value is less than 2^53.
    Float(f64),
    /// An explicitly floating-point value. GraphQL float literals and JSON
    /// fractions rounded to whole numbers cannot coerce to integers.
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

impl Value<'_> {
    /// Resolve a JSON token at a scalar boundary. Oversized integer tokens stay
    /// textual for Float and custom codecs, outside the numeric ID domain.
    pub(crate) fn resolve_number(self) -> Self {
        let Self::JsonNumber(text) = self else {
            return self;
        };
        if !text.contains(['.', 'e', 'E']) {
            return match text.parse::<i128>() {
                Ok(n) if (i128::from(i64::MIN)..=i128::from(u64::MAX)).contains(&n) => Self::Int(n),
                _ => Self::JsonNumber(text),
            };
        }
        match text.parse::<f64>() {
            Ok(number) if number.fract() == 0.0 && !is_decimal_integer(&text) => {
                Self::FloatLiteral(number)
            }
            Ok(number) if number.is_finite() => Self::Float(number),
            _ => Self::Invalid,
        }
    }
}

fn depth_error(name: &str) -> InputError {
    InputError::invalid("input_depth").under(crate::PathSegment::OwnedField(name.to_owned()))
}

pub(crate) fn bounded_variable<'a>(
    name: &str,
    value: Input<Value<'a>>,
) -> Result<Input<Value<'a>>, InputError> {
    use crate::nesting::Nested;
    match value {
        Input::Value(v) => v
            .bounded()
            .map(Input::Value)
            .ok_or_else(|| depth_error(name)),
        other => Ok(other),
    }
}

/// Borrow text and object keys from a JSON value without applying schema coercion.
/// Returns [`Value::Invalid`] for more than 128 nested containers.
#[must_use]
pub fn from_json(value: &serde_json::Value) -> Value<'_> {
    from_json_at(value, 0).unwrap_or(Value::Invalid)
}

fn from_json_at(value: &serde_json::Value, depth: usize) -> Option<Value<'_>> {
    use serde_json::Value as Json;

    Some(match value {
        Json::Array(_) | Json::Object(_) if depth == crate::nesting::MAX_DEPTH => return None,
        Json::Null => Value::Null,
        Json::String(value) => Value::Text(Cow::Borrowed(value)),
        Json::Bool(value) => Value::Boolean(*value),
        Json::Number(value) => Value::JsonNumber(Cow::Borrowed(value.as_str())),
        Json::Array(values) => Value::List(
            values
                .iter()
                .map(|value| from_json_at(value, depth + 1))
                .collect::<Option<_>>()?,
        ),
        Json::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(name, value)| {
                    Some((
                        Cow::Borrowed(name.as_str()),
                        Input::Value(from_json_at(value, depth + 1)?),
                    ))
                })
                .collect::<Option<_>>()?,
        ),
    })
}
