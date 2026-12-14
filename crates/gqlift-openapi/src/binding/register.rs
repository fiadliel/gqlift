//! Registration-time path template and HTTP parameter binding resolution.

use gqlift::{
    contract::{Operation, TextEncoding, TextRepresentation},
    wiring::input::Type,
};
use gqlift_http_contract::{
    Source,
    binding::{self, Shape},
    placeholders,
};
use serde_json::{Value as Json, json};

use super::{Binding, Parameter, non_null};
use crate::{Error, ScalarSchemas};

pub(super) fn parameters(
    operation: &Operation,
    path: &str,
    bindings: &[Binding<'_>],
) -> Result<Vec<Parameter>, Error> {
    let explicit = bindings.iter().map(|binding| {
        let (variable, name, source) = match *binding {
            Binding::Header { variable, name } => (variable, name, Source::Header),
            Binding::Path { variable, name } => (variable, name, Source::Path),
            Binding::Query { variable, name } => (variable, name, Source::Query),
            Binding::QueryJson { variable, name } => (variable, name, Source::QueryJson),
            Binding::BodyRoot { variable } => (variable, "", Source::BodyRoot),
            Binding::Body { variable, name } => (variable, name, Source::Body),
        };
        binding::Binding {
            variable,
            name,
            source,
        }
    });
    let resolved = binding::resolve(
        &placeholders(path)?,
        operation
            .variables
            .iter()
            .map(|v| (v.name, input_shape(v.ty))),
        explicit,
    )
    .map_err(|error| binding_error(operation, error))?;
    operation
        .variables
        .iter()
        .zip(resolved)
        .map(|(variable, binding)| {
            Ok(Parameter {
                variable,
                name: binding.name.into(),
                source: binding.source,
                representation: parameter_representation(operation, variable.ty, binding.source)?,
            })
        })
        .collect()
}

fn input_shape(ty: Type) -> Shape {
    match non_null(ty) {
        Type::Object(_) => Shape::Object,
        Type::List(Type::Scalar(_) | Type::Enum(_) | Type::Custom(_)) => Shape::LeafList,
        Type::List(_) => Shape::OtherList,
        _ if matches!(ty, Type::Nullable(_)) => Shape::NullableLeaf,
        _ => Shape::Leaf,
    }
}

fn binding_error(operation: &Operation, error: binding::Error) -> Error {
    match error {
        binding::Error::Contract(error) => error.into(),
        binding::Error::InvalidType(index, Source::Path) if matches!(operation.variables[index].ty, Type::Nullable(_)) =>
            Error::message("Path variables must be non-null".into()),
        binding::Error::InvalidType(_, Source::Path | Source::Query) =>
            Error::message("Use JSON binding for nullable path values, custom scalars, objects, or nested/nullable-item arrays".into()),
        binding::Error::EmptyName(_) | binding::Error::DuplicateVariable(_) =>
            Error::message("Bindings require nonempty names and unique variables".into()),
        other => Error::message(other.to_string()),
    }
}

fn parameter_representation(
    operation: &Operation,
    ty: Type,
    source: Source,
) -> Result<Option<TextRepresentation>, Error> {
    if matches!(source, Source::Body | Source::BodyRoot | Source::QueryJson) {
        return Ok(None);
    }
    let leaf = match (source, non_null(ty)) {
        (Source::Query, Type::List(item)) => *item,
        (_, ty) => ty,
    };
    let Type::Custom(custom) = leaf else {
        return Ok(None);
    };
    let representation = operation
        .scalars
        .iter()
        .find(|scalar| scalar.name == custom.name)
        .and_then(|scalar| (scalar.text)())
        .ok_or_else(|| {
            Error::message(format!(
                "Scalar {} does not support {} parameters",
                custom.name,
                source.location()
            ))
        })?;
    let expected = match representation.encoding {
        TextEncoding::String => "string",
        TextEncoding::Integer => "integer",
        TextEncoding::Number => "number",
        TextEncoding::Boolean => "boolean",
    };
    if representation.schema != Json::Bool(false)
        && representation.schema.get("type") != Some(&json!(expected))
    {
        return Err(Error::message(format!(
            "Scalar {} parameter schema must have type {expected}",
            custom.name
        )));
    }
    // Apply the same self-contained schema checks as JSON scalar contracts.
    ScalarSchemas::default().insert(
        custom.name,
        representation.schema.clone(),
        Json::Bool(true),
    )?;
    Ok(Some(representation))
}

#[cfg(test)]
#[path = "../../../../tests/support/http_binding_cases.rs"]
mod binding_cases;

#[test]
fn http_input_shapes() {
    use Type::{List, Nullable};
    use gqlift::wiring::input::{CustomScalar, Enum, Object, Scalar};

    const ID: Type = Type::Scalar(Scalar::Id);
    const STATE: Type = Type::Enum(&Enum {
        name: "State",
        values: &["ACTIVE"],
    });
    const DATE: Type = Type::Custom(&CustomScalar {
        name: "Date",
        validate: |value| Ok(value),
    });
    const FILTER: Type = Type::Object(|| &Object {
        name: "Filter",
        fields: &[],
        one_of: false,
    });
    for &(ty, expected) in binding_cases::CASES {
        let descriptor = match ty {
            "ID!" => ID,
            "ID" => Nullable(&ID),
            "State!" => STATE,
            "Date" => Nullable(&DATE),
            "Filter!" => FILTER,
            "Filter" => Nullable(&FILTER),
            "[ID!]" => Nullable(&List(&ID)),
            "[State!]!" => List(&STATE),
            "[Date!]!" => List(&DATE),
            "[ID]!" => List(&Nullable(&ID)),
            "[Filter!]" => Nullable(&List(&FILTER)),
            "[[ID!]!]!" => List(&List(&ID)),
            _ => panic!("missing descriptor for {ty}"),
        };
        assert_eq!(input_shape(descriptor), expected, "{ty}");
    }
}
