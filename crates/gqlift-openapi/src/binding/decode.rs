//! Runtime HTTP request binding and lazy variable decoding.

use std::{borrow::Cow, collections::HashMap};

use gqlift::{
    PathSegment,
    contract::{EndpointInput, OperationType, TextEncoding, Variable},
    input::{Input, InputError, InputErrorKind, Value, VariableValues},
    wiring::input::{Scalar, Type},
};
use gqlift_http_contract::Source;

use super::{Endpoint, Parameter, ParameterPairs, non_null};

// Tiny endpoints use a linear scan without allocating registration tables.
#[derive(Default)]
pub(super) struct Index {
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
            let names = match parameter.source {
                Source::Path => &mut index.path,
                Source::Query | Source::QueryJson => &mut index.query,
                Source::Body => &mut index.body,
                Source::BodyRoot | Source::Header => continue,
            };
            names.insert(parameter.name.clone(), i);
        }
        Some(index)
    }
}

#[derive(Default)]
enum Slot<'a> {
    #[default]
    Missing,
    One(&'a str),
    List(Vec<&'a str>),
    Duplicate,
    InvalidText,
}

impl<'a> Slot<'a> {
    fn repeat(&mut self, parameter: &Parameter, value: &'a str) {
        match self {
            Self::Missing => unreachable!("first value handled during collection"),
            Self::One(first)
                if parameter.source == Source::Query
                    && matches!(non_null(parameter.variable.ty), Type::List(_)) =>
            {
                *self = Self::List(vec![*first, value]);
            }
            Self::One(_) => *self = Self::Duplicate,
            Self::List(items) => items.push(value),
            Self::Duplicate | Self::InvalidText => {}
        }
    }
}

impl<O: OperationType> Endpoint<O> {
    /// Bind HTTP inputs to operation variables without copying the request body.
    ///
    /// Use [`Self::bind_with_headers`] to supply bound headers. Otherwise they are absent.
    /// URL-decode the path and query values first. Keep repeated query keys
    /// as separate pairs. [`ParameterPairs`] accepts borrowed strings and pairs
    /// owned by an extractor. For the body, pass [`gqlift_server::JsonVariables`]
    /// or [`serde_json::Value`].
    ///
    /// Call [`Variables::decode`] to check types and apply GraphQL defaults.
    /// With [`crate::Binding::BodyRoot`], an absent body leaves the variable
    /// missing. An empty object supplies the variable and lets field defaults
    /// apply. Decoding reports unknown root fields before missing required fields.
    ///
    /// # Errors
    /// Rejects non-object bodies, unexpected parameters, duplicate scalar
    /// parameters and missing path parameters. For a whole-body binding,
    /// [`Variables::decode`] checks the input object's field names.
    pub fn bind<'a>(
        &'a self,
        path: impl Into<ParameterPairs<'a>>,
        query: impl Into<ParameterPairs<'a>>,
        body: Option<&'a dyn VariableValues>,
    ) -> Result<Variables<'a, O>, InputError> {
        self.bind_with_headers(path, query, None, body)
    }

    /// Bind path, query, declared request headers and JSON body inputs.
    /// Omitted headers follow the same defaults as omitted query parameters.
    ///
    /// # Errors
    /// In addition to [`Self::bind`] errors, rejects repeated bound headers and
    /// values containing bytes other than printable ASCII or horizontal tabs.
    pub fn bind_with_headers<'a>(
        &'a self,
        path: impl Into<ParameterPairs<'a>>,
        query: impl Into<ParameterPairs<'a>>,
        headers: Option<&'a http::HeaderMap>,
        body: Option<&'a dyn VariableValues>,
    ) -> Result<Variables<'a, O>, InputError> {
        if let Some(body) = body {
            body.validate()
                .map_err(|error| error.under(PathSegment::OwnedField("body".into())))?;
        }
        let (path, query) = (path.into(), query.into());
        let values = if path.is_empty()
            && query.is_empty()
            && (headers.is_none() || self.bound_headers.is_empty())
        {
            Vec::new()
        } else {
            let mut values = Vec::with_capacity(self.parameters.len());
            values.resize_with(self.parameters.len(), Slot::default);
            self.collect_pairs(Source::Path, path, &mut values)?;
            self.collect_pairs(Source::Query, query, &mut values)?;
            if let Some(headers) = headers {
                for (i, name) in &self.bound_headers {
                    let mut entries = headers.get_all(name).iter();
                    if let Some(first) = entries.next() {
                        values[*i] = if entries.next().is_some() {
                            Slot::Duplicate
                        } else {
                            // Report malformed text in declaration order after unknown fields.
                            first.to_str().map_or(Slot::InvalidText, Slot::One)
                        };
                    }
                }
            }
            values
        };
        // Whole-body fields are checked by the generated input object decoder.
        if let Some(body) = body
            && !self.body_root
        {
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
            let name = parameter.variable.name;
            match values.get(i) {
                None | Some(Slot::Missing) if parameter.source == Source::Path => {
                    return Err(error(InputErrorKind::Required, name));
                }
                Some(Slot::InvalidText) => return Err(error(InputErrorKind::Type, name)),
                Some(Slot::Duplicate) => {
                    return Err(error(
                        InputError::invalid("input_duplicate_parameter"),
                        name,
                    ));
                }
                _ => {}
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
                Source::BodyRoot | Source::Header => return None,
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
        pairs: ParameterPairs<'a>,
        values: &mut [Slot<'a>],
    ) -> Result<(), InputError> {
        let location = source.location();
        let mut unknown = None;
        pairs.for_each(|name, value| {
            if let Some(i) = self.external(source, name) {
                // Record errors for the declaration-order check after unknown
                // names. An empty path segment wins even after a duplicate.
                let slot = &mut values[i];
                if source == Source::Path && value.is_empty() {
                    *slot = Slot::InvalidText;
                } else if matches!(slot, Slot::Missing) {
                    *slot = Slot::One(value);
                } else {
                    slot.repeat(&self.parameters[i], value);
                }
            } else if unknown.is_none_or(|old| name < old) {
                unknown = Some(name);
            }
        });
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
/// Use [`Self::decode`]: the bound inputs cannot be passed to another operation.
/// The provider that implements [`EndpointInput`] stays private.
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
    values: Vec<Slot<'a>>,
    body: Option<&'a dyn VariableValues>,
}

impl<O: OperationType> EndpointInput for Provider<'_, O> {
    fn validate_for(&self, declarations: &[Variable]) -> Result<(), InputError> {
        // bind already checked the HTTP names. Generated constants may have
        // distinct addresses, so accept equivalent declaration sequences too.
        let checked = O::CONTRACT.variables;
        if std::ptr::eq(checked, declarations)
            || checked
                .iter()
                .map(|v| v.name)
                .eq(declarations.iter().map(|v| v.name))
        {
            Ok(())
        } else {
            Err(InputError::new(InputErrorKind::SchemaMismatch))
        }
    }

    fn get_at(&self, index: usize, name: &str) -> Result<Input<Value<'_>>, InputError> {
        let parameters = &self.endpoint.parameters;
        if let Some(parameter) = parameters.get(index)
            && parameter.variable.name == name
        {
            return self.read(index, parameter);
        }
        // Only hand-written decoders can supply an out-of-order hint.
        match parameters
            .iter()
            .enumerate()
            .find(|(_, p)| p.variable.name == name)
        {
            Some((i, parameter)) => self.read(i, parameter),
            None => Ok(Input::Missing),
        }
    }
}

/// Bind one GraphQL input object variable to the entire object supplied by a client.
///
/// Use this type when writing a transport adapter. For REST endpoints, use
/// [`crate::Binding::BodyRoot`] to configure the same behavior on [`Endpoint`].
#[derive(Clone, Copy)]
pub struct ObjectInput {
    pub(super) variable: &'static Variable,
    object: &'static gqlift::wiring::input::Object,
}

impl ObjectInput {
    /// Create a binding for a nullable or non-null input object variable.
    ///
    /// Returns `None` for scalars, enums and lists, including lists of objects.
    #[must_use]
    pub fn new(variable: &'static Variable) -> Option<Self> {
        let Type::Object(object) = non_null(variable.ty) else {
            return None;
        };
        Some(Self {
            variable,
            object: object(),
        })
    }

    pub(crate) fn matches_variable(self, variable: &Variable) -> bool {
        std::ptr::eq(self.variable, variable)
    }

    /// The GraphQL variable name without the dollar sign.
    #[must_use]
    pub fn name(self) -> &'static str {
        self.variable.name
    }

    /// The GraphQL input type name used in JSON Schema definitions.
    #[must_use]
    pub fn object_name(self) -> &'static str {
        self.object.name
    }

    /// Read the supplied fields and borrow their names from the GraphQL schema.
    ///
    /// Call [`VariableValues::validate`] first to check that the client supplied
    /// an object. The operation decoder checks field types and required fields.
    ///
    /// # Errors
    /// Returns an error for an unknown field or a failed lookup. If the object
    /// has several unknown fields, reports the first in lexicographic order.
    pub fn read(self, body: &dyn VariableValues) -> Result<Input<Value<'_>>, InputError> {
        let mut fields = Vec::new();
        let mut unknown: Option<String> = None;
        let under_root = |error: InputError| error.under(PathSegment::Field(self.name()));
        body.visit_names(&mut |name| {
            if let Some(field) = self.object.fields.iter().find(|f| f.name == name) {
                fields.push((Cow::Borrowed(field.name), body.get(name)?));
            } else if unknown.as_deref().is_none_or(|first| name < first) {
                unknown = Some(name.to_owned());
            }
            Ok(())
        })
        .map_err(under_root)?;
        if let Some(name) = unknown {
            return Err(under_root(
                InputError::new(InputErrorKind::UnknownField).under(PathSegment::OwnedField(name)),
            ));
        }
        Ok(Input::Value(Value::Object(fields)))
    }
}

impl<O: OperationType> Provider<'_, O> {
    fn read(&self, i: usize, parameter: &Parameter) -> Result<Input<Value<'_>>, InputError> {
        let name = parameter.variable.name;
        if parameter.source == Source::BodyRoot {
            let Some(body) = self.body else {
                return Ok(Input::Missing);
            };
            return ObjectInput::new(parameter.variable)
                .expect("validated body root")
                .read(body);
        }
        if parameter.source == Source::Body {
            return self
                .body
                .map_or(Ok(Input::Missing), |body| body.get(&parameter.name))
                .map_err(|error| error.rebind_variable(&parameter.name, parameter.variable.name));
        }
        let values = match self.values.get(i) {
            Some(Slot::One(value)) => std::slice::from_ref(value),
            Some(Slot::List(items)) => items.as_slice(),
            None | Some(Slot::Missing) => return Ok(Input::Missing),
            Some(Slot::Duplicate | Slot::InvalidText) => unreachable!("checked during binding"),
        };
        let first = values[0];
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
