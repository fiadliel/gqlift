//! Coerce input fields in schema order, stopping at the first invalid declaration.

use std::{
    borrow::Cow,
    collections::{BTreeMap, btree_map::Entry},
    mem,
};

use super::{coerce_input_with_policy, expression};
use crate::{
    PathSegment,
    wiring::input::{
        Input, InputError, InputErrorKind, Object, ObjectField, ScalarCache, TypeShape, Value,
    },
};

type Field<'a> = (Cow<'a, str>, Input<Value<'a>>);
type Fields<'a> = Vec<Field<'a>>;
type FieldMap<'a> = BTreeMap<Cow<'a, str>, Input<Value<'a>>>;

pub(super) fn coerce<'a, const GRAPHQL: bool>(
    ty: &dyn TypeShape,
    definition: &Object,
    value: Value<'a>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Value<'a>, InputError> {
    let Value::Object(fields) = value else {
        return Err(InputError::type_mismatch(ty, &value));
    };
    if definition.one_of {
        return one_of::<GRAPHQL>(definition, fields, scalars);
    }

    coerce_fields::<GRAPHQL>(definition.fields, fields, scalars).map(Value::Object)
}

fn coerce_fields<'a, const GRAPHQL: bool>(
    definitions: &[ObjectField],
    mut fields: Fields<'a>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Fields<'a>, InputError> {
    let mut bind = |field: &ObjectField, value| {
        let value = coerce_input_with_policy::<GRAPHQL>(
            field.name,
            &field.ty,
            value,
            || expression(field.default, &[]),
            scalars,
        )?;
        Ok::<_, InputError>((Cow::Borrowed(field.name), value))
    };

    // Already-coerced variables arrive in schema order. Reuse their storage
    // and canonicalize any owned input keys to the schema's static names.
    if fields.len() == definitions.len()
        && fields
            .iter()
            .zip(definitions)
            .all(|((key, _), field)| key == field.name)
    {
        for (field, slot) in definitions.iter().zip(&mut fields) {
            *slot = bind(field, mem::take(&mut slot.1))?;
        }
        return Ok(fields);
    }

    // Generated decoders expect a slot for every declaration, including omitted fields.
    let mut result = Vec::with_capacity(definitions.len());
    if let Some(positions) = small_positions(definitions, &fields) {
        for (field, index) in definitions.iter().zip(positions) {
            let value = if index == MISSING {
                Input::Missing
            } else {
                mem::take(&mut fields[index].1)
            };
            result.push(bind(field, value)?);
        }
    } else {
        let mut provided = index_fields(fields)?;
        for field in definitions {
            let value = provided.remove(field.name).unwrap_or_default();
            result.push(bind(field, value)?);
        }
        // A declared field's coercion error takes precedence over an unknown name.
        if let Some(name) = provided.into_keys().next() {
            return Err(unknown_field(name));
        }
    }
    Ok(result)
}

// Bound the linear searches. Unknown and duplicate keys go through the map
// before any values are moved so diagnostics retain their original precedence.
const SMALL_FIELDS: usize = 16;
const MISSING: usize = usize::MAX;

fn small_positions(
    definitions: &[ObjectField],
    fields: &[Field<'_>],
) -> Option<[usize; SMALL_FIELDS]> {
    if definitions.len() > SMALL_FIELDS || fields.len() > definitions.len() {
        return None;
    }
    let mut positions = [MISSING; SMALL_FIELDS];
    for (index, (key, _)) in fields.iter().enumerate() {
        let slot = definitions.iter().position(|field| key == field.name)?;
        if mem::replace(&mut positions[slot], index) != MISSING {
            return None;
        }
    }
    Some(positions)
}

fn index_fields(fields: Fields<'_>) -> Result<FieldMap<'_>, InputError> {
    let mut provided = BTreeMap::new();
    for (name, value) in fields {
        match provided.entry(name) {
            Entry::Vacant(slot) => {
                slot.insert(value);
            }
            Entry::Occupied(slot) => {
                return Err(InputError::new(InputErrorKind::DuplicateField)
                    .under(PathSegment::OwnedField(slot.remove_entry().0.into_owned())));
            }
        }
    }
    Ok(provided)
}

fn unknown_field(name: Cow<'_, str>) -> InputError {
    InputError::new(InputErrorKind::UnknownField).under(PathSegment::OwnedField(name.into_owned()))
}

fn one_of<'a, const GRAPHQL: bool>(
    definition: &Object,
    mut fields: Fields<'a>,
    scalars: &mut impl ScalarCache<'a>,
) -> Result<Value<'a>, InputError> {
    // Duplicate keys precede cardinality errors, which precede unknown keys.
    let [(name, value)] = fields.as_mut_slice() else {
        index_fields(fields)?;
        return Err(InputError::new(InputErrorKind::OneOf));
    };
    let Some(field) = definition.fields.iter().find(|field| field.name == *name) else {
        return Err(unknown_field(mem::take(name)));
    };
    *name = Cow::Borrowed(field.name);
    let require_value = |value: &Input<Value<'_>>| {
        if matches!(
            value,
            Input::Missing | Input::Null | Input::Value(Value::Null)
        ) {
            return Err(
                InputError::new(InputErrorKind::NonNull).under(PathSegment::Field(field.name))
            );
        }
        Ok(())
    };
    require_value(value)?;
    *value = coerce_input_with_policy::<GRAPHQL>(
        field.name,
        &field.ty,
        mem::take(value),
        || Input::Missing,
        scalars,
    )?;
    // Custom scalar validation must also leave a non-null selected value.
    require_value(value)?;
    Ok(Value::Object(fields))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wiring::input::{Expr, NoCache, Scalar, Type, coerce_input};

    fn declarations() -> Vec<ObjectField> {
        [
            "b", "a", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q",
        ]
        .map(|name| ObjectField {
            name,
            ty: if name == "b" {
                Type::Scalar(Scalar::Int)
            } else {
                Type::Nullable(&Type::Scalar(Scalar::Int))
            },
            default: if name == "a" {
                Expr::Int("7")
            } else {
                Expr::Missing
            },
        })
        .into()
    }

    fn supplied(names: &[&str]) -> Fields<'static> {
        names
            .iter()
            .enumerate()
            .map(|(index, name)| {
                (
                    Cow::Owned((*name).to_owned()),
                    Input::Value(Value::Int(index as i128)),
                )
            })
            .collect()
    }

    #[test]
    fn ordered_input_keeps_its_storage() {
        let definitions = declarations();
        let fields = supplied(&["b", "a"]);
        let original = fields.as_ptr();
        let result = coerce_fields::<true>(&definitions[..2], fields, &mut NoCache).unwrap();
        assert_eq!(result.as_ptr(), original);
        assert!(
            result
                .iter()
                .all(|(name, _)| matches!(name, Cow::Borrowed(_)))
        );
    }

    // Independent map-based reference for slot order, defaults and error precedence.
    fn reference<'a>(
        definitions: &[ObjectField],
        fields: Fields<'a>,
    ) -> Result<Fields<'a>, InputError> {
        let mut provided = BTreeMap::new();
        for (name, value) in fields {
            if provided.insert(name.clone(), value).is_some() {
                return Err(InputError::new(InputErrorKind::DuplicateField)
                    .under(PathSegment::OwnedField(name.into_owned())));
            }
        }
        let mut result = Vec::new();
        for field in definitions {
            let value = coerce_input(
                field.name,
                &field.ty,
                provided.remove(field.name).unwrap_or_default(),
                || expression(field.default, &[]),
            )?;
            result.push((Cow::Borrowed(field.name), value));
        }
        if let Some(name) = provided.into_keys().next() {
            return Err(unknown_field(name));
        }
        Ok(result)
    }

    #[test]
    fn object_paths_match_map_reference() {
        let definitions = declarations();
        for width in [3, SMALL_FIELDS, SMALL_FIELDS + 1] {
            let schema = &definitions[..width];
            let check = |fields: Fields<'static>| {
                let expected = reference(schema, fields.clone());
                let actual = coerce_fields::<true>(schema, fields.clone(), &mut NoCache);
                assert_eq!(
                    format!("{actual:?}"),
                    format!("{expected:?}"),
                    "width {width}, {fields:?}"
                );
            };
            check(supplied(
                &schema
                    .iter()
                    .rev()
                    .map(|field| field.name)
                    .collect::<Vec<_>>(),
            ));
            check(supplied(&["z", "x", "z", "x"]));
            // Enumerate all key sequences up to three entries, including repeats.
            let keys = ["b", "a", "c", "x", "z"];
            for len in 0..=3 {
                for mut code in 0..keys.len().pow(len) {
                    let names: Vec<_> = (0..len)
                        .map(|_| {
                            let name = keys[code % keys.len()];
                            code /= keys.len();
                            name
                        })
                        .collect();
                    let fields = supplied(&names);
                    check(fields.clone());
                    for index in 0..fields.len() {
                        for value in [
                            Input::Missing,
                            Input::Null,
                            Input::Value(Value::Null),
                            Input::Value(Value::Boolean(true)),
                        ] {
                            let mut variant = fields.clone();
                            variant[index] = (Cow::Borrowed(names[index]), value);
                            check(variant);
                        }
                    }
                }
            }
        }
    }
}
