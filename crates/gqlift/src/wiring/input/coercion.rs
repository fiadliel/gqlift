//! Literal evaluation, presence/default rules, and schema-directed coercion.

mod object;

use std::borrow::Cow;

use super::{
    Expr, Input, InputError, InputErrorKind, Scalar, ScalarCache, TypeKind, TypeShape, Value, cache,
};
use crate::PathSegment;

#[must_use]
pub fn expression<'a>(expr: Expr, variables: &[Input<Value<'a>>]) -> Input<Value<'a>> {
    evaluate(expr, &mut |index, _| variables[index].clone())
}

pub(super) fn evaluate<'a>(
    expr: Expr,
    variable: &mut impl FnMut(usize, bool) -> Input<Value<'a>>,
) -> Input<Value<'a>> {
    Input::Value(match expr {
        Expr::Missing => return Input::Missing,
        Expr::Null => return Input::Null,
        Expr::Text(value) => Value::StringLiteral(Cow::Borrowed(value)),
        Expr::Enum(value) => Value::Enum(Cow::Borrowed(value)),
        Expr::Int(value) => Value::IntegerText(Cow::Borrowed(value)),
        Expr::Float(value) => Value::FloatLiteral(value),
        Expr::Boolean(value) => Value::Boolean(value),
        Expr::Variable(index) => return variable(index, false),
        Expr::LastVariable(index) => return variable(index, true),
        Expr::List(values) => list_value(values.iter().map(|&value| evaluate(value, variable))),
        Expr::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|&(name, value)| (Cow::Borrowed(name), evaluate(value, variable)))
                .collect(),
        ),
    })
}
/// Collect expression list items: an omitted variable at an item position is null.
pub fn list_value<'a>(values: impl IntoIterator<Item = Input<Value<'a>>>) -> Value<'a> {
    Value::List(
        values
            .into_iter()
            .map(|value| match value {
                Input::Value(value) => value,
                Input::Missing | Input::Null => Value::Null,
            })
            .collect(),
    )
}

fn coerce<'a, const GRAPHQL: bool>(
    ty: &dyn TypeShape,
    value: Value<'a>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Value<'a>, InputError> {
    match ty.kind() {
        TypeKind::Nullable(_) if matches!(value, Value::Null) => Ok(value),
        TypeKind::Nullable(inner) => {
            coerce::<GRAPHQL>(inner, value, scalars).map_err(|error| error.with_expected_type(ty))
        }
        _ if matches!(value, Value::Null) => Err(InputError::new(InputErrorKind::NonNull)),
        TypeKind::List(item) => {
            let mut values = match value {
                Value::List(values) => values,
                value if GRAPHQL => vec![value],
                value => return Err(InputError::type_mismatch(ty, &value)),
            };
            for (index, value) in values.iter_mut().enumerate() {
                *value = coerce::<GRAPHQL>(item, std::mem::replace(value, Value::Null), scalars)
                    .map_err(|error| error.under(PathSegment::Index(index)))?;
            }
            Ok(Value::List(values))
        }
        TypeKind::Object(definition) => object::coerce::<GRAPHQL>(ty, definition, value, scalars),
        TypeKind::Custom(definition) => scalars.validate(definition, value),
        // Check the wire representation before numeric conversion. Only GraphQL
        // accepts integers as IDs.
        TypeKind::Scalar(Scalar::Id) if !GRAPHQL && !matches!(value, Value::Text(_)) => {
            Err(InputError::type_mismatch(ty, &value))
        }
        kind @ (TypeKind::Scalar(_) | TypeKind::Enum(_)) => coerce_leaf(ty, kind, value),
    }
}

// Built-in conversion is independent of list policy and scalar storage. Keep its
// implementation in one place, while allowing inlining into hot binding paths.
#[inline]
fn coerce_leaf<'a>(
    ty: &dyn TypeShape,
    kind: TypeKind<'_>,
    value: Value<'a>,
) -> Result<Value<'a>, InputError> {
    match (kind, value.resolve_number()) {
        (TypeKind::Enum(definition), Value::Enum(value) | Value::Text(value)) => {
            if definition.values.contains(&value.as_ref()) {
                Ok(Value::Enum(value))
            } else {
                Err(InputError::new(InputErrorKind::EnumValue))
            }
        }
        (
            TypeKind::Scalar(Scalar::String | Scalar::Id),
            Value::Text(value) | Value::StringLiteral(value),
        )
        | (TypeKind::Scalar(Scalar::Id), Value::IntegerText(value)) => Ok(Value::Text(value)),
        (TypeKind::Scalar(Scalar::Boolean), value @ Value::Boolean(_)) => Ok(value),
        (TypeKind::Scalar(Scalar::Int), Value::JsonNumber(_)) => {
            Err(InputError::new(InputErrorKind::IntRange))
        }
        (TypeKind::Scalar(Scalar::Int), Value::IntegerText(value)) => value
            .parse::<i32>()
            .map(|value| Value::Int(value.into()))
            .map_err(|_| InputError::new(InputErrorKind::IntRange)),
        (TypeKind::Scalar(Scalar::Float), Value::IntegerText(value) | Value::JsonNumber(value)) => {
            let value = value
                .parse::<f64>()
                .map_err(|_| InputError::new(InputErrorKind::Type))?;
            if value.is_finite() {
                Ok(Value::Float(value))
            } else {
                Err(InputError::new(InputErrorKind::Type))
            }
        }
        (TypeKind::Scalar(Scalar::Id), Value::Int(value)) => {
            Ok(Value::Text(Cow::Owned(value.to_string())))
        }
        (TypeKind::Scalar(Scalar::Id), Value::Float(value))
            if crate::scalars::safe_integer(value) =>
        {
            let text = if value == 0.0 {
                "0".to_owned()
            } else {
                format!("{value:.0}")
            };
            Ok(Value::Text(Cow::Owned(text)))
        }
        (TypeKind::Scalar(Scalar::Int), Value::Int(value)) => i32::try_from(value)
            .map(|value| Value::Int(value.into()))
            .map_err(|_| InputError::new(InputErrorKind::IntRange)),
        (TypeKind::Scalar(Scalar::Int), Value::Float(value))
            if value.is_finite() && value.fract() == 0.0 =>
        {
            if value < i32::MIN.into() || value > i32::MAX.into() {
                Err(InputError::new(InputErrorKind::IntRange))
            } else {
                // The guard and range check guarantee an exact integral conversion.
                #[allow(clippy::cast_possible_truncation)]
                let value = value as i128;
                Ok(Value::Int(value))
            }
        }
        (TypeKind::Scalar(Scalar::Float), Value::Int(value)) => {
            // GraphQL Float coercion intentionally rounds integers to IEEE 754 precision.
            #[allow(clippy::cast_precision_loss)]
            let value = value as f64;
            Ok(Value::Float(value))
        }
        (TypeKind::Scalar(Scalar::Float), Value::Float(value) | Value::FloatLiteral(value))
            if value.is_finite() =>
        {
            Ok(Value::Float(value))
        }
        (_, value) => Err(InputError::type_mismatch(ty, &value)),
    }
}
/// Apply presence, defaults, and type coercion for one variable or argument.
/// Both static and runtime descriptors use this policy.
///
/// # Errors
/// Returns the input name and any failing object fields and list indices.
pub fn coerce_input<'a>(
    name: &str,
    ty: &dyn TypeShape,
    value: Input<Value<'a>>,
    default: impl FnOnce() -> Input<Value<'a>>,
) -> Result<Input<Value<'a>>, InputError> {
    coerce_input_cached(name, ty, value, default, &mut cache::NoCache)
}

/// Shared GraphQL coercion with schema-generated typed scalar storage.
#[inline]
pub fn coerce_input_cached<'a>(
    name: &str,
    ty: &dyn TypeShape,
    value: Input<Value<'a>>,
    default: impl FnOnce() -> Input<Value<'a>>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Input<Value<'a>>, InputError> {
    coerce_input_with_policy::<true>(name, ty, value, default, scalars)
}

// Compile-time policy: normal GraphQL binding contains no runtime mode check.
// Only client-supplied values are strict; authored defaults use GraphQL rules.
#[inline]
pub(super) fn coerce_input_with_policy<'a, const GRAPHQL: bool>(
    name: &str,
    ty: &dyn TypeShape,
    mut value: Input<Value<'a>>,
    default: impl FnOnce() -> Input<Value<'a>>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Input<Value<'a>>, InputError> {
    if matches!(value, Input::Value(Value::Null)) {
        value = Input::Null;
    }
    if matches!(value, Input::Missing) {
        value = default();
        if !GRAPHQL {
            return coerce_present::<true>(name, ty, value, scalars);
        }
    }
    coerce_present::<GRAPHQL>(name, ty, value, scalars)
}

#[inline]
fn coerce_present<'a, const GRAPHQL: bool>(
    name: &str,
    ty: &dyn TypeShape,
    value: Input<Value<'a>>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Input<Value<'a>>, InputError> {
    let result = match value {
        Input::Missing if matches!(ty.kind(), TypeKind::Nullable(_)) => Ok(Input::Missing),
        Input::Missing => Err(InputError::new(InputErrorKind::Required)),
        Input::Null => coerce::<GRAPHQL>(ty, Value::Null, scalars).map(|_| Input::Null),
        Input::Value(value) => coerce::<GRAPHQL>(ty, value, scalars).map(Input::Value),
    };
    result.map_err(|error| error.under(PathSegment::OwnedField(name.to_owned())))
}
