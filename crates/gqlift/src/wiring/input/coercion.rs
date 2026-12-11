//! Literal evaluation, presence/default rules, and schema-directed coercion.

use std::borrow::Cow;

use super::{
    Expr, Input, InputError, InputErrorKind, Object, Scalar, ScalarCache, TypeKind, TypeShape,
    Value, cache,
};
use crate::PathSegment;

#[must_use]
pub fn expression<'a>(expr: Expr, variables: &[Input<Value<'a>>]) -> Input<Value<'a>> {
    Input::Value(match expr {
        Expr::Missing => return Input::Missing,
        Expr::Null => return Input::Null,
        Expr::Text(value) => Value::StringLiteral(Cow::Borrowed(value)),
        Expr::Enum(value) => Value::Enum(Cow::Borrowed(value)),
        Expr::Int(value) => Value::IntegerText(Cow::Borrowed(value)),
        Expr::Float(value) => Value::FloatLiteral(value),
        Expr::Boolean(value) => Value::Boolean(value),
        Expr::Variable(index) => return variables[index].clone(),
        Expr::List(values) => list_value(values.iter().map(|&value| expression(value, variables))),
        Expr::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|&(name, value)| (Cow::Borrowed(name), expression(value, variables)))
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
fn coerce_object<'a, const GRAPHQL: bool>(
    ty: &dyn TypeShape,
    definition: &Object,
    value: Value<'a>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Value<'a>, InputError> {
    let Value::Object(fields) = value else {
        return Err(InputError::type_mismatch(ty, &value));
    };
    let mut provided = std::collections::BTreeMap::new();
    for (name, value) in fields {
        if provided.insert(name.clone(), value).is_some() {
            return Err(InputError::new(InputErrorKind::DuplicateField)
                .under(PathSegment::OwnedField(name.into_owned())));
        }
    }
    if definition.one_of {
        // Count supplied keys before resolving Missing entries from variables.
        // Cardinality errors take precedence over unknown-field errors.
        if provided.len() != 1 {
            return Err(InputError::new(InputErrorKind::OneOf));
        }
        let (name, value) = provided.into_iter().next().expect("one OneOf field");
        let Some(field) = definition.fields.iter().find(|field| field.name == name) else {
            return Err(InputError::new(InputErrorKind::UnknownField)
                .under(PathSegment::OwnedField(name.into_owned())));
        };
        if matches!(
            value,
            Input::Missing | Input::Null | Input::Value(Value::Null)
        ) {
            return Err(
                InputError::new(InputErrorKind::NonNull).under(PathSegment::Field(field.name))
            );
        }
        let value = coerce_input_with_policy::<GRAPHQL>(
            field.name,
            &field.ty,
            value,
            || Input::Missing,
            scalars,
        )?;
        // Custom scalar validation must also leave a non-null selected value.
        if matches!(
            value,
            Input::Missing | Input::Null | Input::Value(Value::Null)
        ) {
            return Err(
                InputError::new(InputErrorKind::NonNull).under(PathSegment::Field(field.name))
            );
        }
        return Ok(Value::Object(vec![(Cow::Borrowed(field.name), value)]));
    }
    let mut fields = Vec::with_capacity(definition.fields.len());
    // Generated Decode consumes every field in this schema declaration order,
    // including Missing and Null entries; it checks the names in debug builds.
    for field in definition.fields {
        let value = coerce_input_with_policy::<GRAPHQL>(
            field.name,
            &field.ty,
            provided.remove(field.name).unwrap_or(Input::Missing),
            || expression(field.default, &[]),
            scalars,
        )?;
        fields.push((Cow::Borrowed(field.name), value));
    }
    if let Some((name, _)) = provided.into_iter().next() {
        return Err(InputError::new(InputErrorKind::UnknownField)
            .under(PathSegment::OwnedField(name.into_owned())));
    }
    Ok(Value::Object(fields))
}
fn coerce<'a, const GRAPHQL: bool>(
    ty: &dyn TypeShape,
    value: Value<'a>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Value<'a>, InputError> {
    if let TypeKind::Nullable(inner) = ty.kind() {
        return if matches!(value, Value::Null) {
            Ok(value)
        } else {
            coerce::<GRAPHQL>(inner, value, scalars).map_err(|error| error.with_expected_type(ty))
        };
    }
    if matches!(value, Value::Null) {
        return Err(InputError::new(InputErrorKind::NonNull));
    }
    if let TypeKind::List(item) = ty.kind() {
        let mut values = match value {
            Value::List(values) => values,
            value if GRAPHQL => vec![value],
            value => return Err(InputError::type_mismatch(ty, &value)),
        };
        for (index, value) in values.iter_mut().enumerate() {
            *value = coerce::<GRAPHQL>(item, std::mem::replace(value, Value::Null), scalars)
                .map_err(|error| error.under(PathSegment::Index(index)))?;
        }
        return Ok(Value::List(values));
    }
    if let TypeKind::Object(definition) = ty.kind() {
        return coerce_object::<GRAPHQL>(ty, definition, value, scalars);
    }
    // Endpoint ID inputs require JSON strings. GraphQL also accepts integers.
    if !GRAPHQL
        && matches!(ty.kind(), TypeKind::Scalar(Scalar::Id))
        && !matches!(value, Value::Text(_))
    {
        return Err(InputError::type_mismatch(ty, &value));
    }
    if let TypeKind::Custom(definition) = ty.kind() {
        return scalars.validate(definition, value);
    }
    coerce_leaf(ty, value)
}

// Built-in conversion is independent of list policy and scalar storage. Keep its
// implementation in one place, while allowing inlining into hot binding paths.
#[inline]
fn coerce_leaf<'a>(ty: &dyn TypeShape, value: Value<'a>) -> Result<Value<'a>, InputError> {
    // Built-ins already had literal kinds checked by the GraphQL compiler.
    let value = match value {
        Value::FloatLiteral(value) => Value::Float(value),
        value => value,
    };
    match (ty.kind(), value) {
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
        (TypeKind::Scalar(Scalar::Int), Value::LargeJsonInteger(_)) => {
            Err(InputError::new(InputErrorKind::IntRange))
        }
        (TypeKind::Scalar(Scalar::Int), Value::IntegerText(value)) => value
            .parse::<i32>()
            .map(|value| Value::Int(value.into()))
            .map_err(|_| InputError::new(InputErrorKind::IntRange)),
        (
            TypeKind::Scalar(Scalar::Float),
            Value::IntegerText(value) | Value::LargeJsonInteger(value),
        ) => {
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
        (TypeKind::Scalar(Scalar::Float), Value::Float(value) | Value::RoundedFraction(value))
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
