//! Build-time HTTP endpoint declarations.

mod emit;
pub(crate) use emit::generate;

use std::collections::BTreeSet;

use apollo_compiler::{
    ExecutableDocument, Schema,
    ast::{OperationType, Type},
    schema::ExtendedType,
};
use bon::Builder;
use serde_json::{Map, Value};

use crate::{ConfigError, EndpointError, EndpointErrorKind, Error};
pub use gqlift_http_contract::{
    Error as ContractError, Method, OperationKind, Response, ResponseBody, Source, StreamFormat,
};
use gqlift_http_contract::{
    HeaderLocation, placeholders, validate_headers, validate_method as validate_http_method,
    validate_response_policy, validate_responses,
};

/// An HTTP endpoint constructor generated in its operation's `endpoints` module.
/// Declaring an endpoint also enables contracts for that operation. The application
/// must depend on `gqlift-openapi` to compile the generated constructor.
#[derive(Clone, Debug, Builder)]
#[non_exhaustive]
pub struct Endpoint {
    /// Exact GraphQL operation name.
    #[builder(into)]
    pub operation: String,
    /// Rust function name within the operation's `endpoints` module.
    #[builder(into)]
    pub name: String,
    /// Route path, including any `{parameter}` segments.
    #[builder(into)]
    pub path: String,
    /// HTTP method; checked against the operation kind during generation.
    pub method: Method,
    /// Possible HTTP responses; defaults to JSON 200. Multiple outcomes require
    /// an explicit runtime selection after execution.
    #[builder(default = vec![Response::json(200)])]
    pub responses: Vec<Response>,
    /// Response for a successful projection whose value is null.
    ///
    /// By default, the endpoint returns JSON `null`. To return an empty 404,
    /// set `.on_null(Response::empty(404))`. The projection must be nullable
    /// and the status must differ from the other responses. Resolver errors
    /// still follow the endpoint's error policy.
    pub on_null: Option<Response>,
    /// `OpenAPI` Header Objects consumed by application handlers or HTTP policies.
    #[builder(default)]
    pub request_headers: Map<String, Value>,
    /// Enable weak `ETags` and conditional GET, adding a bodyless 304 response.
    #[builder(default)]
    pub conditional_get: bool,
    /// Header names that select the representation; emitted as Vary and documented.
    #[builder(default)]
    pub vary: Vec<String>,
    /// Unconditional root response key to encode, including any alias.
    /// Omission returns the complete successful data object.
    #[builder(into)]
    pub projection: Option<String>,
    /// Explicit bindings. Unbound variables matching path placeholders are inferred;
    /// other variables remain same-named JSON body properties.
    #[builder(default)]
    pub bindings: Vec<Binding>,
}

/// A variable's external HTTP name and source.
#[derive(Clone, Debug, Builder)]
#[non_exhaustive]
pub struct Binding {
    /// GraphQL variable name without `$`, checked during generation.
    #[builder(into)]
    pub variable: String,
    /// External parameter or JSON body property name. Ignored for a whole-body binding.
    #[builder(into)]
    pub name: String,
    /// How the value is supplied by the request.
    pub source: Source,
}

impl Binding {
    /// Bind a variable to a same-named path parameter.
    #[must_use]
    pub fn path(name: impl Into<String>) -> Self {
        Self::named(name, Source::Path)
    }

    /// Bind a variable to a same-named query parameter.
    #[must_use]
    pub fn query(name: impl Into<String>) -> Self {
        Self::named(name, Source::Query)
    }

    /// Bind a variable to a same-named query parameter containing JSON.
    #[must_use]
    pub fn query_json(name: impl Into<String>) -> Self {
        Self::named(name, Source::QueryJson)
    }

    /// Bind a variable to a same-named JSON body property.
    #[must_use]
    pub fn body(name: impl Into<String>) -> Self {
        Self::named(name, Source::Body)
    }

    /// Bind the entire JSON request body to one input object variable.
    ///
    /// Pass the variable name without `$`. For `$input: UpdatePersonInput!`,
    /// `Binding::body_root("input")` accepts `{"name":"Ada"}`. Use
    /// [`Self::body`] if clients send `{"input":{"name":"Ada"}}`.
    ///
    /// Bind all other variables to the path or query string. The compiler
    /// rejects a second body binding and scalar, enum or list roots.
    #[must_use]
    pub fn body_root(variable: impl Into<String>) -> Self {
        Self::named(variable, Source::BodyRoot)
    }

    /// Set the GraphQL variable name while keeping the external HTTP name.
    #[must_use]
    pub fn variable(mut self, variable: impl Into<String>) -> Self {
        self.variable = variable.into();
        self
    }

    fn named(name: impl Into<String>, source: Source) -> Self {
        let name = name.into();
        Self {
            variable: name.clone(),
            name,
            source,
        }
    }
}

pub(crate) fn validate(
    schema: &Schema,
    document: &ExecutableDocument,
    endpoints: &[Endpoint],
) -> Result<(), Error> {
    let mut names = BTreeSet::new();
    for endpoint in endpoints {
        let wrap = |kind: EndpointErrorKind| {
            Error::from(EndpointError {
                operation: endpoint.operation.clone(),
                endpoint: endpoint.name.clone(),
                kind,
            })
        };
        let contract = |source: ContractError| wrap(EndpointErrorKind::Contract { source });
        let operation = document
            .operations
            .get(Some(&endpoint.operation))
            .map_err(|_| ConfigError::MissingOperation {
                name: endpoint.operation.clone(),
            })?;
        if !crate::codegen::is_rust_identifier(&endpoint.name) {
            return Err(wrap(EndpointErrorKind::InvalidConstructorName));
        }
        if !names.insert((&endpoint.operation, &endpoint.name)) {
            return Err(wrap(EndpointErrorKind::DuplicateConstructorName));
        }
        let path_placeholders = placeholders(&endpoint.path).map_err(contract)?;
        let bindings = resolve_bindings(operation, &endpoint.bindings, &path_placeholders);
        validate_bindings(schema, operation, &bindings, &path_placeholders).map_err(wrap)?;
        validate_method(operation, endpoint.method, &bindings).map_err(contract)?;
        validate_responses(&endpoint.responses).map_err(contract)?;
        let kind = match operation.operation_type {
            OperationType::Query => OperationKind::Query,
            OperationType::Mutation => OperationKind::Mutation,
            OperationType::Subscription => OperationKind::Subscription,
        };
        gqlift_http_contract::validate_streaming(
            kind,
            &endpoint.responses,
            endpoint.conditional_get,
            endpoint.on_null.is_some(),
        )
        .map_err(contract)?;
        validate_headers(&endpoint.request_headers, HeaderLocation::Request).map_err(contract)?;
        validate_response_policy(
            &endpoint.responses,
            &endpoint.request_headers,
            endpoint.conditional_get,
            matches!(endpoint.method, Method::Get),
        )
        .map_err(contract)?;
        gqlift_http_contract::vary_fields(endpoint.vary.iter().map(String::as_str))
            .map_err(contract)?;
        if let Some(response) = &endpoint.on_null {
            response.validate_on_null().map_err(contract)?;
            if endpoint
                .responses
                .iter()
                .any(|other| other.status == response.status)
            {
                return Err(contract(ContractError::DuplicateResponseStatus {
                    status: response.status,
                }));
            }
            if endpoint.projection.is_none() {
                return Err(wrap(EndpointErrorKind::OnNullRequiresNullableProjection));
            }
        }
        if let Some(key) = &endpoint.projection {
            let fields = gqlift_frontend::collect::fields(
                schema,
                document,
                &[gqlift_frontend::collect::ConditionalSet::root(
                    &operation.selection_set,
                )],
                operation.selection_set.ty.as_str(),
            )?;
            let Some(root) = fields.iter().find(|field| {
                field
                    .field
                    .alias
                    .as_ref()
                    .unwrap_or(&field.field.name)
                    .as_str()
                    == key
                    && field.occurrences.iter().any(|occurrence| {
                        !occurrence.guard.never && occurrence.guard.tests.is_empty()
                    })
            }) else {
                return Err(wrap(EndpointErrorKind::Projection { key: key.clone() }));
            };
            if endpoint.on_null.is_some()
                && !crate::codegen::output_allows_null(schema, &root.field.definition)
            {
                return Err(wrap(EndpointErrorKind::OnNullRequiresNullableProjection));
            }
        }
        validate_locations(schema, document, operation, endpoint)?;
    }
    Ok(())
}

fn resolve_bindings(
    operation: &apollo_compiler::executable::Operation,
    bindings: &[Binding],
    placeholders: &BTreeSet<&str>,
) -> Vec<Binding> {
    let inferred = gqlift_http_contract::infer_path_bindings(
        placeholders,
        operation
            .variables
            .iter()
            .map(|variable| variable.name.as_str()),
        bindings.iter().map(|binding| {
            let name = if binding.source == Source::BodyRoot {
                ""
            } else {
                binding.name.as_str()
            };
            (binding.variable.as_str(), name)
        }),
    );
    bindings
        .iter()
        .cloned()
        .chain(inferred.into_iter().map(Binding::path))
        .collect()
}

fn validate_locations(
    schema: &Schema,
    document: &ExecutableDocument,
    operation: &apollo_compiler::executable::Operation,
    endpoint: &Endpoint,
) -> Result<(), Error> {
    let contract = |source| {
        Error::from(EndpointError {
            operation: endpoint.operation.clone(),
            endpoint: endpoint.name.clone(),
            kind: EndpointErrorKind::Contract { source },
        })
    };
    for response in &endpoint.responses {
        let names = response.location_fields().map_err(contract)?;
        if names.is_empty() {
            continue;
        }
        let invalid = |reason| contract(ContractError::LocationTemplate { reason });
        let key = endpoint.projection.as_ref().ok_or_else(|| {
            invalid("Location placeholders require a root object projection".into())
        })?;
        let fields = gqlift_frontend::collect::fields(
            schema,
            document,
            &[gqlift_frontend::collect::ConditionalSet::root(
                &operation.selection_set,
            )],
            operation.selection_set.ty.as_str(),
        )?;
        let root = fields
            .iter()
            .find(|field| {
                field
                    .field
                    .alias
                    .as_ref()
                    .unwrap_or(&field.field.name)
                    .as_str()
                    == key
            })
            .expect("validated projection");
        let definition = schema
            .type_field(operation.selection_set.ty.as_str(), &root.field.name)
            .expect("validated field");
        let name = match &definition.ty {
            Type::Named(name) if endpoint.on_null.is_some() => Some(name.clone()),
            _ => crate::codegen::required_output_name(schema, definition),
        };
        let Some(name) = name else {
            return Err(invalid(
                "Location placeholders require a non-null object projection or an on_null response"
                    .into(),
            ));
        };
        let concrete = gqlift_frontend::collect::concrete_types(schema, name.as_str());
        if concrete.is_empty() {
            return Err(invalid(
                "Location placeholders require an object projection".into(),
            ));
        }
        for native in concrete {
            let children =
                gqlift_frontend::collect::fields(schema, document, &root.children, &native)?;
            for name in &names {
                let field = children
                    .iter()
                    .find(|field| {
                        field
                            .field
                            .alias
                            .as_ref()
                            .unwrap_or(&field.field.name)
                            .as_str()
                            == *name
                    })
                    .ok_or_else(|| {
                        invalid(format!(
                            "Location field {name:?} is not selected by {}'s projection",
                            operation.name.as_ref().expect("named endpoint operation")
                        ))
                    })?;
                let definition = schema
                    .type_field(&native, &field.field.name)
                    .expect("validated child");
                let valid = field
                    .occurrences
                    .iter()
                    .any(|occurrence| !occurrence.guard.never && occurrence.guard.tests.is_empty())
                    && matches!(crate::codegen::required_output_name(schema, definition), Some(ty) if
                    matches!(ty.as_str(), "ID" | "String" | "Int" | "Boolean")
                    || schema.types[&ty].as_enum().is_some());
                if !valid {
                    return Err(invalid(format!(
                        "Location field {name:?} must be an unconditional, non-null ID, String, Int, Boolean, or enum in {native}"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn validate_method(
    operation: &apollo_compiler::executable::Operation,
    method: Method,
    bindings: &[Binding],
) -> Result<(), ContractError> {
    let kind = match operation.operation_type {
        OperationType::Query => OperationKind::Query,
        OperationType::Mutation => OperationKind::Mutation,
        OperationType::Subscription => OperationKind::Subscription,
    };
    let has_body = operation.variables.iter().any(|variable| {
        bindings
            .iter()
            .find(|binding| binding.variable == variable.name.as_str())
            .is_none_or(|binding| matches!(binding.source, Source::Body | Source::BodyRoot))
    });
    if kind == OperationKind::Subscription {
        gqlift_http_contract::validate_subscription_method(method, has_body)
    } else {
        validate_http_method(method, kind, has_body)
    }
}

fn validate_bindings(
    schema: &Schema,
    operation: &apollo_compiler::executable::Operation,
    bindings: &[Binding],
    placeholders: &BTreeSet<&str>,
) -> Result<(), EndpointErrorKind> {
    let mut bound = BTreeSet::new();
    for binding in bindings {
        let variable = operation
            .variables
            .iter()
            .find(|variable| variable.name.as_str() == binding.variable)
            .ok_or_else(|| EndpointErrorKind::UnknownVariable {
                variable: binding.variable.clone(),
            })?;
        if !bound.insert(binding.variable.as_str()) {
            return Err(EndpointErrorKind::DuplicateVariableBinding {
                variable: binding.variable.clone(),
            });
        }
        if binding.source != Source::BodyRoot && binding.name.is_empty() {
            return Err(EndpointErrorKind::EmptyBindingName {
                variable: binding.variable.clone(),
            });
        }
        if !valid_type(schema, &variable.ty, binding.source) {
            return Err(EndpointErrorKind::InvalidBindingType {
                variable: binding.variable.clone(),
                ty: variable.ty.to_string(),
                binding_source: binding.source,
            });
        }
    }
    let mut external = BTreeSet::new();
    let mut paths = BTreeSet::new();
    // Include implicit body properties, not only the explicit bindings.
    let resolved = operation.variables.iter().map(|variable| {
        let binding = bindings
            .iter()
            .find(|binding| binding.variable == variable.name.as_str());
        binding.map_or((Source::Body, variable.name.as_str()), |binding| {
            (binding.source, binding.name.as_str())
        })
    });
    gqlift_http_contract::validate_body_bindings(resolved.clone().map(|(source, _)| source))
        .map_err(|source| EndpointErrorKind::Contract { source })?;
    for (source, name) in resolved {
        if source == Source::Path {
            paths.insert(name);
        }
        let location = source.location();
        if !external.insert((location, name)) {
            return Err(EndpointErrorKind::DuplicateExternalBinding {
                location,
                name: name.to_owned(),
            });
        }
    }
    gqlift_http_contract::validate_path_bindings(placeholders, paths)
        .map_err(|source| EndpointErrorKind::Contract { source })
}

fn valid_type(schema: &Schema, ty: &Type, source: Source) -> bool {
    let leaf = |ty: &Type| match ty {
        Type::Named(name) | Type::NonNullNamed(name) => matches!(
            schema.types.get(name),
            Some(ExtendedType::Scalar(_) | ExtendedType::Enum(_))
        ),
        _ => false,
    };
    match source {
        Source::Body | Source::QueryJson => true,
        Source::BodyRoot => matches!(ty, Type::Named(name) | Type::NonNullNamed(name)
            if matches!(schema.types.get(name), Some(ExtendedType::InputObject(_)))),
        Source::Path => matches!(ty, Type::NonNullNamed(_)) && leaf(ty),
        Source::Query => match ty {
            Type::List(item) | Type::NonNullList(item) => {
                matches!(item.as_ref(), Type::NonNullNamed(_)) && leaf(item)
            }
            ty => leaf(ty),
        },
    }
}

#[cfg(test)]
#[path = "../../../tests/support/http_response_cases.rs"]
mod response_cases;

#[cfg(test)]
mod tests;
