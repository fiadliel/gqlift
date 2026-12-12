//! Binding compiled variables and arguments through the shared coercion policy.

use super::{
    Argument, Expr, Input, InputError, InputErrorKind, ScalarCache, Type, Value, Variable,
    VariableValues, cache, coerce_input_cached, expression,
};

fn bind<'a>(
    name: &'static str,
    ty: Type,
    value: Input<Value<'a>>,
    default: Expr,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Input<Value<'a>>, InputError> {
    coerce_input_cached(name, &ty, value, || expression(default, &[]), scalars)
}

/// Decode wire variables using compiled descriptors. Unknown variable keys are
/// ignored. The top-level variables value must be an object.
///
/// # Errors
/// Returns a request error before any resolver can run.
pub fn decode_variables<'a>(
    definitions: &[Variable],
    variables: &'a (impl VariableValues + ?Sized),
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    decode_variables_cached(definitions, variables, &mut cache::NoCache)
}
pub fn decode_variables_cached<'a>(
    definitions: &[Variable],
    variables: &'a (impl VariableValues + ?Sized),
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    decode_variables_with_policy::<true>(definitions, variables, scalars)
}

/// Decode variables for a fixed HTTP endpoint.
///
/// Client input must use arrays for GraphQL lists and JSON strings for `ID`.
/// Defaults defined in schemas or operations and values within opaque scalars
/// retain GraphQL coercion rules.
pub fn decode_endpoint_variables_cached<'a>(
    definitions: &[Variable],
    variables: &'a (impl VariableValues + ?Sized),
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    decode_variables_with_policy::<false>(definitions, variables, scalars)
}

/// Validate the endpoint variable object and reject undeclared names without
/// materializing any values. Also used by operations with no inputs.
/// Report the lexicographically smallest unknown name regardless of provider order.
pub fn validate_endpoint_variables(
    definitions: &[Variable],
    variables: &(impl VariableValues + ?Sized),
) -> Result<(), InputError> {
    variables.validate()?;
    if variables.validated_names().is_some_and(|checked| {
        std::ptr::eq(checked, definitions)
            || checked
                .iter()
                .map(|v| v.name)
                .eq(definitions.iter().map(|v| v.name))
    }) {
        return Ok(());
    }
    let mut unknown: Option<String> = None;
    variables.visit_names(&mut |name| {
        if !definitions.iter().any(|definition| definition.name == name)
            && unknown.as_deref().is_none_or(|smallest| name < smallest)
        {
            name.clone_into(unknown.get_or_insert_with(String::new));
        }
        Ok(())
    })?;
    match unknown {
        Some(name) => Err(InputError::new(InputErrorKind::UnknownVariable)
            .under(crate::PathSegment::OwnedField(name))),
        None => Ok(()),
    }
}

fn decode_variables_with_policy<'a, const GRAPHQL: bool>(
    definitions: &[Variable],
    variables: &'a (impl VariableValues + ?Sized),
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    if GRAPHQL {
        variables.validate()?;
    } else {
        validate_endpoint_variables(definitions, variables)?;
    }
    definitions
        .iter()
        .enumerate()
        .map(|(index, definition)| {
            let value = if GRAPHQL {
                variables.get(definition.name)?
            } else {
                variables.get_at(index, definition.name)?
            };
            super::coercion::coerce_input_with_policy::<GRAPHQL>(
                definition.name,
                &definition.ty,
                value,
                || expression(definition.default, &[]),
                scalars,
            )
            .map_err(|error| error.for_variable(&definition.ty))
        })
        .collect()
}
/// Validate native variables with the same descriptors and default rules as wire input.
pub fn bind_variables<'a>(
    definitions: &[Variable],
    variables: Vec<Input<Value<'a>>>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    bind_variables_cached(definitions, variables, &mut cache::NoCache)
}
pub fn bind_variables_cached<'a>(
    definitions: &[Variable],
    variables: Vec<Input<Value<'a>>>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    assert_eq!(definitions.len(), variables.len());
    definitions
        .iter()
        .zip(variables)
        .map(|(definition, value)| {
            bind(
                definition.name,
                definition.ty,
                value,
                definition.default,
                scalars,
            )
            .map_err(|error| error.for_variable(&definition.ty))
        })
        .collect()
}
/// Bind a selected field's arguments. Errors are retained for field completion.
pub fn bind_arguments<'a>(
    definitions: &[Argument],
    variables: &[Input<Value<'a>>],
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    bind_arguments_cached(definitions, variables, &mut cache::NoCache)
}
pub fn bind_arguments_cached<'a>(
    definitions: &[Argument],
    variables: &[Input<Value<'a>>],
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    definitions
        .iter()
        .map(|definition| {
            bind(
                definition.name,
                definition.ty,
                expression(definition.value, variables),
                definition.default,
                scalars,
            )
        })
        .collect()
}

/// Bind selection-specific expressions against a shared field argument contract.
///
/// # Errors
/// Returns a field argument coercion error, retained for field completion.
///
/// # Panics
/// Panics if the generated expression and definition counts differ.
pub fn bind_argument_expressions_cached<'a>(
    definitions: &[Argument],
    expressions: &[Expr],
    variables: &[Input<Value<'a>>],
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    assert_eq!(definitions.len(), expressions.len());
    definitions
        .iter()
        .zip(expressions)
        .map(|(definition, &value)| {
            bind(
                definition.name,
                definition.ty,
                expression(value, variables),
                definition.default,
                scalars,
            )
        })
        .collect()
}

/// Coerce evaluated operation directive arguments against their schema contract.
///
/// # Errors
/// Returns an argument coercion error before context construction or execution.
///
/// # Panics
/// Panics if the validated argument and definition counts differ.
pub fn bind_argument_values_cached<'a>(
    definitions: &[Argument],
    values: Vec<Input<Value<'a>>>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    assert_eq!(definitions.len(), values.len());
    definitions
        .iter()
        .zip(values)
        .map(|(definition, value)| {
            bind(
                definition.name,
                definition.ty,
                value,
                definition.default,
                scalars,
            )
        })
        .collect()
}
