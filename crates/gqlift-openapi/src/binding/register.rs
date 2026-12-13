//! Registration-time path template and HTTP parameter binding resolution.

use std::collections::BTreeSet;

use gqlift::{
    contract::{Operation, TextEncoding, TextRepresentation},
    wiring::input::Type,
};
use gqlift_http_contract::{Source, placeholders};
use serde_json::{Value as Json, json};

use super::{Binding, Parameter, non_null};
use crate::{Error, ScalarSchemas};

pub(super) fn parameters(
    operation: &Operation,
    path: &str,
    bindings: &[Binding<'_>],
) -> Result<Vec<Parameter>, Error> {
    let placeholders = placeholders(path)?;
    let mut parameters: Vec<_> = operation
        .variables
        .iter()
        .map(|variable| Parameter {
            variable,
            name: variable.name.into(),
            source: Source::Body,
            representation: None,
        })
        .collect();
    let mut bound = BTreeSet::new();
    for binding in bindings {
        let (variable, name, source) = match *binding {
            Binding::Path { variable, name } => (variable, name, Source::Path),
            Binding::Query { variable, name } => (variable, name, Source::Query),
            Binding::QueryJson { variable, name } => (variable, name, Source::QueryJson),
            Binding::BodyRoot { variable } => (variable, "", Source::BodyRoot),
            Binding::Body { variable, name } => (variable, name, Source::Body),
        };
        if (source != Source::BodyRoot && name.is_empty()) || !bound.insert(variable) {
            return Err(Error::message(
                "Bindings require nonempty names and unique variables".into(),
            ));
        }
        let parameter = parameters
            .iter_mut()
            .find(|p| p.variable.name == variable)
            .ok_or_else(|| Error::message(format!("Unknown variable binding: {variable}")))?;
        parameter.representation =
            parameter_representation(operation, parameter.variable.ty, source)?;
        parameter.name = name.into();
        parameter.source = source;
    }
    let inferred = gqlift_http_contract::infer_path_bindings(
        &placeholders,
        operation.variables.iter().map(|variable| variable.name),
        parameters
            .iter()
            .filter(|parameter| bound.contains(parameter.variable.name))
            .map(|parameter| (parameter.variable.name, parameter.name.as_str())),
    );
    for name in inferred {
        let parameter = parameters
            .iter_mut()
            .find(|parameter| parameter.variable.name == name)
            .expect("inferred operation variable");
        parameter.representation =
            parameter_representation(operation, parameter.variable.ty, Source::Path)?;
        parameter.source = Source::Path;
    }
    gqlift_http_contract::validate_body_bindings(parameters.iter().map(|p| p.source))?;
    let mut external = BTreeSet::new();
    for parameter in &parameters {
        if !external.insert((parameter.source.location(), parameter.name.as_str())) {
            return Err(Error::message(format!(
                "Duplicate {} binding: {}",
                parameter.source.location(),
                parameter.name
            )));
        }
    }
    let paths = parameters
        .iter()
        .filter(|p| p.source == Source::Path)
        .map(|p| p.name.as_str());
    gqlift_http_contract::validate_path_bindings(&placeholders, paths)?;
    Ok(parameters)
}

fn leaf(ty: Type) -> bool {
    matches!(ty, Type::Scalar(_) | Type::Enum(_))
}

fn validate_type(ty: Type, source: Source) -> Result<(), Error> {
    let valid = match source {
        Source::Body | Source::QueryJson => true,
        Source::BodyRoot => matches!(non_null(ty), Type::Object(_)),
        Source::Path => leaf(ty),
        Source::Query => match non_null(ty) {
            Type::List(item) => leaf(*item),
            ty => leaf(ty),
        },
    };
    if valid {
        Ok(())
    } else if source == Source::BodyRoot {
        Err(Error::message(
            "body_root requires an input object variable".into(),
        ))
    } else {
        Err(Error::message("Use JSON binding for nullable path values, custom scalars, objects, or nested/nullable-item arrays".into()))
    }
}

fn parameter_representation(
    operation: &Operation,
    ty: Type,
    source: Source,
) -> Result<Option<TextRepresentation>, Error> {
    if matches!(source, Source::Body | Source::BodyRoot | Source::QueryJson) {
        validate_type(ty, source)?;
        return Ok(None);
    }
    let leaf = match (source, non_null(ty)) {
        (Source::Path, _) if matches!(ty, Type::Nullable(_)) => {
            return Err(Error::message("Path variables must be non-null".into()));
        }
        (Source::Query, Type::List(item)) => *item,
        (_, ty) => ty,
    };
    let Type::Custom(custom) = leaf else {
        validate_type(ty, source)?;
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
