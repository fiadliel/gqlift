//! Runtime HTTP request binding and lazy variable decoding.

use std::borrow::Cow;

use gqlift::{
    PathSegment,
    contract::{OperationType, TextEncoding},
    input::{Input, InputError, InputErrorKind, Value, VariableValues},
    wiring::input::{Scalar, Type},
};
use gqlift_http_contract::Source;
use serde_json::Value as Json;

use super::{Endpoint, Parameter, non_null};

impl<O: OperationType> Endpoint<O> {
    /// Borrow decoded request inputs without constructing an intermediate JSON object.
    ///
    /// Path/query strings must already be URL-decoded by the HTTP framework. Keep
    /// repeated query keys as separate pairs; do not collect them into a map.
    /// Call `decode` on the result to obtain operation-typed inputs.
    /// An absent body supplies no properties, allowing GraphQL defaults to apply.
    ///
    /// # Errors
    /// Rejects non-object bodies, unexpected names, duplicate scalar parameters,
    /// and absent path parameters. Type errors are returned by `decode_endpoint`.
    pub fn bind<'a>(
        &'a self,
        path: &'a [(&'a str, &'a str)],
        query: &'a [(&'a str, &'a str)],
        body: Option<&'a Json>,
    ) -> Result<Variables<'a, O>, InputError> {
        if body.is_some_and(|body| !body.is_object()) {
            return Err(error(InputErrorKind::VariablesObject, "body"));
        }
        self.validate_names("path", path.iter().map(|(name, _)| *name))?;
        self.validate_names("query", query.iter().map(|(name, _)| *name))?;
        if let Some(Json::Object(body)) = body {
            self.validate_names("body", body.keys().map(String::as_str))?;
        }
        for parameter in &self.parameters {
            let pairs = match parameter.source {
                Source::Path => path,
                Source::Query | Source::QueryJson => query,
                Source::Body => continue,
            };
            let count = pairs
                .iter()
                .filter(|(name, _)| *name == parameter.name)
                .count();
            if parameter.source == Source::Path && count == 0 {
                return Err(error(InputErrorKind::Required, parameter.variable.name));
            }
            let repeated = parameter.source == Source::Query
                && matches!(non_null(parameter.variable.ty), Type::List(_));
            if parameter.source == Source::Path
                && pairs
                    .iter()
                    .any(|(name, value)| *name == parameter.name && value.is_empty())
            {
                return Err(error(InputErrorKind::Type, parameter.variable.name));
            }
            if count > 1 && !repeated {
                return Err(error(
                    InputError::invalid("input_duplicate_parameter"),
                    parameter.variable.name,
                ));
            }
        }
        Ok(Variables {
            provider: Provider {
                endpoint: self,
                path,
                query,
                body,
            },
        })
    }

    fn validate_names<'a>(
        &self,
        location: &str,
        names: impl Iterator<Item = &'a str>,
    ) -> Result<(), InputError> {
        let unknown = names
            .filter(|name| {
                !self
                    .parameters
                    .iter()
                    .any(|p| p.source.location() == location && p.name == *name)
            })
            .min();
        match unknown {
            Some(name) => Err(error(InputError::invalid("input_unknown_parameter"), name)
                .under(PathSegment::OwnedField(location.into()))),
            None => Ok(()),
        }
    }
}

/// A borrowed HTTP input provider created by [`Endpoint::bind`].
/// Values are parsed only when requested by generated endpoint decoding.
///
/// Use [`Self::decode`]: the provider cannot be passed to a raw operation decoder
/// (including generated `decode_endpoint` functions), which requires `VariableValues`.
///
/// ```compile_fail,E0277
/// use gqlift::contract::OperationType;
/// use gqlift_openapi::Variables;
/// fn wrong_decoder<O: OperationType, Other: OperationType>(bound: &Variables<'_, O>) {
///     let _ = Other::decode(bound);
/// }
/// ```
pub struct Variables<'a, O: OperationType> {
    pub(crate) provider: Provider<'a, O>,
}

impl<O: OperationType> Variables<'_, O> {
    /// Decode only through the operation this request was bound to.
    /// # Errors
    /// Returns variable and scalar validation failures.
    pub fn decode(&self) -> Result<Decoded<'_, O>, InputError> {
        O::decode(&self.provider).map(|inputs| Decoded { inputs })
    }
}

/// Prepared inputs retaining their compiled operation identity.
pub struct Decoded<'a, O: OperationType> {
    pub(super) inputs: O::Inputs<'a>,
}

impl<O: OperationType> std::fmt::Debug for Decoded<'_, O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Decoded operation inputs")
    }
}

pub(crate) struct Provider<'a, O: OperationType> {
    endpoint: &'a Endpoint<O>,
    path: &'a [(&'a str, &'a str)],
    query: &'a [(&'a str, &'a str)],
    body: Option<&'a Json>,
}

impl<O: OperationType> VariableValues for Provider<'_, O> {
    fn validate(&self) -> Result<(), InputError> {
        Ok(())
    }

    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        for parameter in &self.endpoint.parameters {
            let present = match parameter.source {
                Source::Body => self
                    .body
                    .is_some_and(|body| body.get(&parameter.name).is_some()),
                Source::Path => self.path.iter().any(|(name, _)| *name == parameter.name),
                Source::Query | Source::QueryJson => {
                    self.query.iter().any(|(name, _)| *name == parameter.name)
                }
            };
            if present {
                visit(parameter.variable.name)?;
            }
        }
        Ok(())
    }

    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let Some(parameter) = self
            .endpoint
            .parameters
            .iter()
            .find(|p| p.variable.name == name)
        else {
            return Ok(Input::Missing);
        };
        if parameter.source == Source::Body {
            return Ok(match self.body.and_then(|body| body.get(&parameter.name)) {
                None => Input::Missing,
                Some(Json::Null) => Input::Null,
                Some(value) => Input::Value(gqlift::input::from_json(value)),
            });
        }
        let pairs = if parameter.source == Source::Path {
            self.path
        } else {
            self.query
        };
        let values = pairs
            .iter()
            .filter(|(key, _)| *key == parameter.name)
            .map(|(_, value)| *value);
        if values.clone().next().is_none() {
            return Ok(Input::Missing);
        }
        let result = if parameter.source == Source::QueryJson {
            serde_json::from_str(values.clone().next().unwrap())
                .map_err(|_| InputError::new(InputErrorKind::InvalidJson))
        } else if let Type::List(item) = non_null(parameter.variable.ty) {
            values
                .enumerate()
                .map(|(index, value)| {
                    parameter_text(parameter, *item, value)
                        .map_err(|error| error.under(PathSegment::Index(index)))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List)
        } else {
            parameter_text(
                parameter,
                non_null(parameter.variable.ty),
                values.clone().next().unwrap(),
            )
        };
        result
            .map(|value| {
                if matches!(value, Value::Null) {
                    Input::Null
                } else {
                    Input::Value(value)
                }
            })
            .map_err(|error| error.under(PathSegment::OwnedField(name.into())))
    }
}

fn error(error: impl Into<InputError>, name: &str) -> InputError {
    error.into().under(PathSegment::OwnedField(name.into()))
}

fn parameter_text<'a>(
    parameter: &Parameter,
    ty: Type,
    text: &'a str,
) -> Result<Value<'a>, InputError> {
    let Some(representation) = &parameter.representation else {
        return parse_text(ty, text);
    };
    match representation.encoding {
        TextEncoding::String => Ok(Value::Text(Cow::Borrowed(text))),
        TextEncoding::Integer => text
            .parse::<i128>()
            .map(Value::Int)
            .map_err(|_| InputError::new(InputErrorKind::Type)),
        TextEncoding::Number => parse_text(Type::Scalar(Scalar::Float), text),
        TextEncoding::Boolean => parse_text(Type::Scalar(Scalar::Boolean), text),
    }
}

fn parse_text(ty: Type, text: &str) -> Result<Value<'_>, InputError> {
    match ty {
        Type::Scalar(Scalar::String | Scalar::Id) | Type::Enum(_) => {
            Ok(Value::Text(Cow::Borrowed(text)))
        }
        Type::Scalar(Scalar::Int) => text
            .parse::<i32>()
            .map(|value| Value::Int(value.into()))
            .map_err(|_| InputError::new(InputErrorKind::Type)),
        Type::Scalar(Scalar::Float) => text
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(Value::Float)
            .ok_or_else(|| InputError::new(InputErrorKind::Type)),
        Type::Scalar(Scalar::Boolean) => match text {
            "true" => Ok(Value::Boolean(true)),
            "false" => Ok(Value::Boolean(false)),
            _ => Err(InputError::new(InputErrorKind::Type)),
        },
        _ => Err(InputError::new(InputErrorKind::Type)),
    }
}
