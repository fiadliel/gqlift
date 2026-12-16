//! Binding compiled variables and arguments through the shared coercion policy.

use crate::contract::EndpointInput;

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
    variables.validate()?;
    decode_variables_with_policy::<true>(definitions, |_, name| variables.get(name), scalars)
}

/// Decode variables for a fixed HTTP endpoint.
///
/// Client input must use arrays for GraphQL lists and JSON strings for `ID`.
/// Defaults defined in schemas or operations and values within opaque scalars
/// retain GraphQL coercion rules.
pub fn decode_endpoint_variables_cached<'a>(
    definitions: &[Variable],
    variables: &'a (impl EndpointInput + ?Sized),
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    variables.validate_for(definitions)?;
    decode_variables_with_policy::<false>(definitions, |i, name| variables.get_at(i, name), scalars)
}

/// Check a validated object's names before decoding any values.
/// Report the smallest unknown name independent of provider order.
///
/// # Errors
/// Returns a provider error or the first undeclared name.
pub fn validate_variable_names(
    variables: &(impl VariableValues + ?Sized),
    declared: impl Fn(&str) -> bool,
) -> Result<(), InputError> {
    let mut unknown: Option<String> = None;
    variables.visit_names(&mut |name| {
        if !declared(name) && unknown.as_deref().is_none_or(|smallest| name < smallest) {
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

impl<V: VariableValues + ?Sized> EndpointInput for V {
    fn validate_for(&self, definitions: &[Variable]) -> Result<(), InputError> {
        self.validate()?;
        validate_variable_names(self, |name| definitions.iter().any(|v| v.name == name))
    }

    fn get_at(&self, _index: usize, name: &str) -> Result<Input<Value<'_>>, InputError> {
        self.get(name)
    }
}

fn decode_variables_with_policy<'a, const GRAPHQL: bool>(
    definitions: &[Variable],
    get: impl Fn(usize, &'static str) -> Result<Input<Value<'a>>, InputError>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    definitions
        .iter()
        .enumerate()
        .map(|(index, definition)| {
            let value =
                crate::input::bounded_variable(definition.name, get(index, definition.name)?)?;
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
    let values = definitions
        .iter()
        .map(|arg| expression(arg.value, variables));
    bind_evaluated_arguments(definitions, values, scalars)
}

/// Bind a generated selection's expressions using its already-coerced variables.
///
/// Operation validation checks variable usage against each argument type. The
/// variables and scalar store must come from the same binding of that operation.
/// Evaluate selections in generated order. A last use consumes its variable.
///
/// # Errors
/// Returns a field argument coercion error, retained for field completion.
///
/// # Panics
/// Panics if the generated slot counts differ or a referenced variable is absent.
pub fn bind_argument_expressions_cached<'a>(
    definitions: &[Argument],
    expressions: &[Expr],
    variables: &mut [Input<Value<'a>>],
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    assert_eq!(
        definitions.len(),
        expressions.len(),
        "validated argument slots"
    );
    definitions
        .iter()
        .zip(expressions)
        .map(|(arg, &expr)| {
            let value = super::coercion::evaluate(expr, &mut |index, last| {
                if last {
                    std::mem::take(&mut variables[index])
                } else {
                    variables[index].clone()
                }
            });
            // Only a whole variable has already been coerced for this position.
            // Omission can select an argument default, and explicit null can
            // still fail at a non-null argument with a default.
            match (expr, &value) {
                (Expr::Variable(_) | Expr::LastVariable(_), Input::Value(inner))
                    if !matches!(inner, Value::Null) =>
                {
                    Ok(value)
                }
                _ => bind(arg.name, arg.ty, value, arg.default, scalars),
            }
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
    bind_evaluated_arguments(definitions, values.into_iter(), scalars)
}

// Generated and runtime expressions use different storage. Evaluate on demand
// so binding stops at the first error without materializing another value vector.
pub(crate) fn bind_evaluated_arguments<'a>(
    definitions: &[Argument],
    values: impl ExactSizeIterator<Item = Input<Value<'a>>>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Vec<Input<Value<'a>>>, InputError> {
    assert_eq!(definitions.len(), values.len(), "validated argument slots");
    definitions
        .iter()
        .zip(values)
        .map(|(arg, value)| bind(arg.name, arg.ty, value, arg.default, scalars))
        .collect()
}
