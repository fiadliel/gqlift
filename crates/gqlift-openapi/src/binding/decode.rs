//! Runtime HTTP request binding and lazy variable decoding.

use std::{borrow::Cow, collections::HashMap};

use gqlift::{
    PathSegment,
    contract::{OperationType, TextEncoding},
    input::{Input, InputError, InputErrorKind, Value, VariableValues},
    wiring::input::{Scalar, Type},
};
use gqlift_http_contract::Source;

use super::{Endpoint, Parameter, non_null};

// Tiny endpoints use a linear scan without allocating registration tables.
#[derive(Default)]
pub(super) struct Index {
    variables: HashMap<&'static str, usize>,
    path: HashMap<String, usize>,
    query: HashMap<String, usize>,
    body: HashMap<String, usize>,
}

impl Index {
    pub(super) fn new(parameters: &[Parameter]) -> Option<Box<Self>> {
        if parameters.len() <= 4 {
            return None;
        }
        let mut index = Box::<Self>::default();
        for (i, parameter) in parameters.iter().enumerate() {
            index.variables.insert(parameter.variable.name, i);
            let names = match parameter.source {
                Source::Path => &mut index.path,
                Source::Query | Source::QueryJson => &mut index.query,
                Source::Body => &mut index.body,
            };
            names.insert(parameter.name.clone(), i);
        }
        Some(index)
    }
}

type Values<'a> = Cow<'a, [&'a str]>;

impl<O: OperationType> Endpoint<O> {
    /// Borrow decoded request inputs without constructing an intermediate JSON object.
    ///
    /// Path/query strings must already be URL-decoded by the HTTP framework. Keep
    /// repeated query keys as separate pairs; do not collect them into a map.
    /// Call `decode` on the result to obtain operation-typed inputs.
    /// An absent body supplies no properties, allowing GraphQL defaults to apply.
    /// The body can be a borrowed [`gqlift_server::JsonVariables`] or an
    /// application-owned [`serde_json::Value`].
    ///
    /// # Errors
    /// Rejects non-object bodies, unexpected names, duplicate scalar parameters,
    /// and absent path parameters. Type errors are returned by `decode_endpoint`.
    pub fn bind<'a>(
        &'a self,
        path: &'a [(&'a str, &'a str)],
        query: &'a [(&'a str, &'a str)],
        body: Option<&'a dyn VariableValues>,
    ) -> Result<Variables<'a, O>, InputError> {
        if let Some(body) = body {
            body.validate()
                .map_err(|error| error.under(PathSegment::OwnedField("body".into())))?;
        }
        let mut values = if path.is_empty() && query.is_empty() {
            Vec::new()
        } else {
            vec![Values::Borrowed(&[]); self.parameters.len()]
        };
        self.collect_pairs(Source::Path, path, &mut values)?;
        self.collect_pairs(Source::Query, query, &mut values)?;
        if let Some(body) = body {
            // Providers can enumerate names in any order. Keep the same
            // deterministic first unknown field as path and query binding.
            let mut unknown: Option<String> = None;
            body.visit_names(&mut |name| {
                if self.body_parameter(name).is_none()
                    && unknown.as_deref().is_none_or(|old| name < old)
                {
                    unknown = Some(name.to_owned());
                }
                Ok(())
            })?;
            if let Some(name) = unknown {
                return Err(error(InputError::invalid("input_unknown_parameter"), &name)
                    .under(PathSegment::OwnedField("body".into())));
            }
        }
        for (i, parameter) in self.parameters.iter().enumerate() {
            let supplied = values.get(i).map_or(&[][..], AsRef::as_ref);
            if parameter.source == Source::Path {
                if supplied.is_empty() {
                    return Err(error(InputErrorKind::Required, parameter.variable.name));
                }
                if supplied.contains(&"") {
                    return Err(error(InputErrorKind::Type, parameter.variable.name));
                }
            }
            let repeated = parameter.source == Source::Query
                && matches!(non_null(parameter.variable.ty), Type::List(_));
            if supplied.len() > 1 && !repeated {
                return Err(error(
                    InputError::invalid("input_duplicate_parameter"),
                    parameter.variable.name,
                ));
            }
        }
        Ok(Variables {
            provider: Provider {
                endpoint: self,
                values,
                body,
            },
        })
    }

    fn body_parameter(&self, name: &str) -> Option<&Parameter> {
        self.external(Source::Body, name)
            .map(|i| &self.parameters[i])
    }

    fn external(&self, source: Source, name: &str) -> Option<usize> {
        if let Some(index) = &self.index {
            return match source {
                Source::Path => &index.path,
                Source::Query | Source::QueryJson => &index.query,
                Source::Body => &index.body,
            }
            .get(name)
            .copied();
        }
        self.parameters
            .iter()
            .position(|p| p.source.location() == source.location() && p.name == name)
    }

    fn collect_pairs<'a>(
        &self,
        source: Source,
        pairs: &'a [(&'a str, &'a str)],
        values: &mut [Values<'a>],
    ) -> Result<(), InputError> {
        let location = source.location();
        let mut unknown = None;
        for (name, value) in pairs {
            let Some(i) = self.external(source, name) else {
                if unknown.is_none_or(|old| *name < old) {
                    unknown = Some(*name);
                }
                continue;
            };
            // Borrow singletons directly. Only repeated keys need their own list.
            if values[i].is_empty() {
                values[i] = Cow::Borrowed(std::slice::from_ref(value));
            } else {
                values[i].to_mut().push(*value);
            }
        }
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
    values: Vec<Values<'a>>,
    body: Option<&'a dyn VariableValues>,
}

impl<O: OperationType> VariableValues for Provider<'_, O> {
    fn validate(&self) -> Result<(), InputError> {
        Ok(())
    }

    fn validated_names(&self) -> Option<&[gqlift::wiring::input::Variable]> {
        Some(O::CONTRACT.variables)
    }

    fn visit_names(
        &self,
        visit: &mut dyn FnMut(&str) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        if let Some(body) = self.body {
            body.visit_names(&mut |name| {
                if let Some(parameter) = self.endpoint.body_parameter(name) {
                    visit(parameter.variable.name)?;
                }
                Ok(())
            })?;
        }
        for (parameter, values) in self.endpoint.parameters.iter().zip(&self.values) {
            if !values.is_empty() {
                visit(parameter.variable.name)?;
            }
        }
        Ok(())
    }

    fn get(&self, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let index = match &self.endpoint.index {
            Some(index) => index.variables.get(name).copied(),
            None => self
                .endpoint
                .parameters
                .iter()
                .position(|p| p.variable.name == name),
        };
        let Some(i) = index else {
            return Ok(Input::Missing);
        };
        let parameter = &self.endpoint.parameters[i];
        if parameter.source == Source::Body {
            return self
                .body
                .map_or(Ok(Input::Missing), |body| body.get(&parameter.name))
                .map_err(|error| error.rebind_variable(&parameter.name, parameter.variable.name));
        }
        let Some(values) = self.values.get(i) else {
            return Ok(Input::Missing);
        };
        let Some(&first) = values.first() else {
            return Ok(Input::Missing);
        };
        let result = if parameter.source == Source::QueryJson {
            serde_json::from_str(first).map_err(|_| InputError::new(InputErrorKind::InvalidJson))
        } else if let Type::List(item) = non_null(parameter.variable.ty) {
            values
                .iter()
                .enumerate()
                .map(|(index, value)| {
                    parameter_text(parameter, *item, value)
                        .map_err(|error| error.under(PathSegment::Index(index)))
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List)
        } else {
            parameter_text(parameter, non_null(parameter.variable.ty), first)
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
