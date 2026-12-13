//! Static coercion type descriptors and argument/default expressions.

use std::collections::BTreeMap;

use apollo_compiler::{
    Name, Node,
    ast::{Value, VariableDefinition},
};

use super::super::{
    Error, Field, Schema, TokenStream, Type, enums, input_objects, quote, scalars,
    types::{builtin as builtin_name, nullable},
    unsupported,
};

pub(in super::super) fn descriptor(
    schema: &Schema,
    ty: &Type,
    prefix: &TokenStream,
) -> Result<TokenStream, Error> {
    let value = match ty {
        Type::Named(name) | Type::NonNullNamed(name) => {
            let builtin = match name.as_str() {
                "String" => Some(quote!(String)),
                "ID" => Some(quote!(Id)),
                "Int" => Some(quote!(Int)),
                "Float" => Some(quote!(Float)),
                "Boolean" => Some(quote!(Boolean)),
                _ => None,
            };
            if let Some(scalar) = builtin {
                quote!(::gqlift::wiring::input::Type::Scalar(::gqlift::wiring::input::Scalar::#scalar))
            } else if scalars::custom(schema, name) {
                let definition = scalars::descriptor(name, prefix);
                quote!(::gqlift::wiring::input::Type::Custom(&#definition))
            } else if let Some(definition) =
                schema.types[name].as_enum().filter(|_| !builtin_name(name))
            {
                let definition = enums::descriptor(definition);
                quote!(::gqlift::wiring::input::Type::Enum(&#definition))
            } else if schema.types[name].as_input_object().is_some() {
                let descriptor = input_objects::descriptor_name(name);
                quote!(::gqlift::wiring::input::Type::Object(#prefix inputs::#descriptor))
            } else {
                return Err(unsupported(format!("input_type:{name}")));
            }
        }
        Type::List(inner) | Type::NonNullList(inner) => {
            let item = descriptor(schema, inner, prefix)?;
            quote!(::gqlift::wiring::input::Type::List(&#item))
        }
    };
    let value = if nullable(ty) {
        quote!(::gqlift::wiring::input::Type::Nullable(&#value))
    } else {
        value
    };
    Ok(quote!(const { #value }))
}

pub(super) fn variable_uses(fields: &[Field]) -> BTreeMap<Name, usize> {
    fn count(value: &Value, uses: &mut BTreeMap<Name, usize>) {
        match value {
            Value::Variable(name) => *uses.entry(name.clone()).or_default() += 1,
            Value::List(items) => {
                for item in items {
                    count(item, uses);
                }
            }
            Value::Object(fields) => {
                for (_, value) in fields {
                    count(value, uses);
                }
            }
            _ => {}
        }
    }

    let mut uses = BTreeMap::new();
    for field in fields {
        for argument in &field.argument_values {
            count(&argument.value, &mut uses);
        }
    }
    uses
}

pub(super) fn expression(
    value: &Value,
    variables: &[Node<VariableDefinition>],
) -> Result<TokenStream, Error> {
    emit_expression(value, variables, &mut |_| false)
}

pub(super) fn argument_expression(
    value: &Value,
    variables: &[Node<VariableDefinition>],
    remaining: &mut BTreeMap<Name, usize>,
) -> Result<TokenStream, Error> {
    emit_expression(value, variables, &mut |name| {
        let count = remaining.get_mut(name).expect("field variable was counted");
        *count = count
            .checked_sub(1)
            .expect("field variable used more often than counted");
        *count == 0
    })
}

fn emit_expression(
    value: &Value,
    variables: &[Node<VariableDefinition>],
    is_last: &mut impl FnMut(&Name) -> bool,
) -> Result<TokenStream, Error> {
    let value = match value {
        Value::Null => quote!(Null),
        Value::String(value) => quote!(Text(#value)),
        Value::Boolean(value) => quote!(Boolean(#value)),
        Value::Int(value) => {
            let value = value.as_str();
            quote!(Int(#value))
        }
        Value::Float(value) => {
            let value = value
                .try_to_f64()
                .map_err(|_| unsupported("input_float_literal_range"))?;
            quote!(Float(#value))
        }
        Value::List(items) => {
            let items = items
                .iter()
                .map(|item| emit_expression(item, variables, is_last))
                .collect::<Result<Vec<_>, _>>()?;
            quote!(List(&[#(#items,)*]))
        }
        Value::Variable(name) => {
            let index = variables
                .iter()
                .position(|variable| variable.name == *name)
                .expect("validated variable");
            if is_last(name) {
                quote!(LastVariable(#index))
            } else {
                quote!(Variable(#index))
            }
        }
        Value::Enum(value) => {
            let value = value.as_str();
            quote!(Enum(#value))
        }
        Value::Object(fields) => {
            let fields = fields
                .iter()
                .map(|(name, value)| {
                    let name = name.as_str();
                    let value = emit_expression(value, variables, is_last)?;
                    Ok(quote!((#name, #value)))
                })
                .collect::<Result<Vec<_>, Error>>()?;
            quote!(Object(&[#(#fields,)*]))
        }
    };
    Ok(quote!(::gqlift::wiring::input::Expr::#value))
}

pub(in super::super) fn default(value: Option<&Node<Value>>) -> Result<TokenStream, Error> {
    value.map_or(
        Ok(quote!(::gqlift::wiring::input::Expr::Missing)),
        |value| expression(value, &[]),
    )
}
