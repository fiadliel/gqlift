//! Build-time HTTP endpoint declarations.

use std::collections::BTreeSet;

use apollo_compiler::{
    ExecutableDocument, Schema,
    ast::{OperationType, Type},
    schema::ExtendedType,
};
use bon::Builder;
use proc_macro2::TokenStream;
use quote::quote;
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

fn response_expression(response: &Response) -> TokenStream {
    let status = response.status;
    let constructor = match response.body {
        ResponseBody::Json => quote!(::gqlift_openapi::Response::json(#status)),
        ResponseBody::Empty => quote!(::gqlift_openapi::Response::empty(#status)),
        ResponseBody::Stream(StreamFormat::ServerSentEvents) => quote!(
            ::gqlift_openapi::Response::stream(::gqlift_openapi::StreamFormat::ServerSentEvents)
        ),
        ResponseBody::Stream(_) => unreachable!("unsupported stream format"),
    };
    let description = &response.description;
    let location = response
        .location
        .as_ref()
        .map(|template| quote!(.location(#template)));
    let headers = response.headers.iter().map(|(name, definition)| {
        let definition = json_expression(definition);
        quote!(.header(#name, #definition))
    });
    let examples = response.examples.iter().map(|(name, example)| {
        let example = json_expression(example);
        quote!(.example(#name, #example))
    });
    quote!(#constructor.description(#description) #location #(#headers)* #(#examples)*)
}

pub(crate) fn generate(operation: &str, endpoints: &[Endpoint]) -> TokenStream {
    let constructors: Vec<_> = endpoints.iter().filter(|endpoint| endpoint.operation == operation).map(|endpoint| {
        // Names were validated before generation.
        let name = syn::parse_str::<syn::Ident>(&endpoint.name).expect("validated endpoint name");
        let path = &endpoint.path;
        let responses = endpoint.responses.iter().map(response_expression);
        let on_null = endpoint.on_null.as_ref().map(|response| {
            let response = response_expression(response);
            quote!(.with_on_null(#response)?)
        });
        let vary = &endpoint.vary;
        let conditional_get = endpoint.conditional_get.then(|| quote!(let endpoint = endpoint.with_conditional_get();));
        let request_headers = if endpoint.request_headers.is_empty() {
            quote!(::gqlift::wiring::serde_json::Map::new())
        } else {
            let entries = endpoint.request_headers.iter().map(|(name, definition)| {
                let definition = json_expression(definition);
                quote!((#name.into(), #definition))
            });
            quote!(::gqlift::wiring::serde_json::Map::from_iter([#(#entries),*]))
        };
        let method = match endpoint.method {
            Method::Get => quote!(Get), Method::Post => quote!(Post),
            Method::Put => quote!(Put), Method::Patch => quote!(Patch), Method::Delete => quote!(Delete),
        };
        let projection = endpoint.projection.as_ref().map(|key| quote!(.project(#key)?));
        let bindings = endpoint.bindings.iter().map(|binding| {
            let variable = &binding.variable;
            let name = &binding.name;
            let source = match binding.source {
                Source::Path => quote!(Path),
                Source::Query => quote!(Query),
                Source::QueryJson => quote!(QueryJson),
                Source::Body => quote!(Body),
                Source::BodyRoot => return quote!(::gqlift_openapi::Binding::BodyRoot { variable: #variable }),
            };
            quote!(::gqlift_openapi::Binding::#source { variable: #variable, name: #name })
        });
        quote! {
            /// Construct the declared endpoint, validating HTTP and scalar representations.
            /// # Errors
            /// Returns incompatible HTTP bindings or scalar representations.
            pub fn #name() -> ::std::result::Result<::gqlift_openapi::Endpoint<super::Op>, ::gqlift_openapi::Error> {
                let endpoint = ::gqlift_openapi::Endpoint::new(#path, &[#(#bindings),*])?
                    #projection.with_method(::gqlift_openapi::Method::#method)?
                    .with_responses(vec![#(#responses),*])?
                    #on_null
                    .with_request_headers(#request_headers)?
                    .with_vary(&[#(#vary),*])?;
                #conditional_get
                endpoint.validate_http()?;
                Ok(endpoint)
            }
        }
    }).collect();
    if constructors.is_empty() {
        return TokenStream::new();
    }
    quote! {
        /// HTTP endpoint constructors declared in the build configuration.
        pub mod endpoints { #(#constructors)* }
    }
}

// Build JSON directly, keeping wide objects and arrays out of recursive macro expansion.
fn json_expression(value: &Value) -> TokenStream {
    let value_type = quote!(::gqlift::wiring::serde_json::Value);
    match value {
        Value::Null => quote!(#value_type::Null),
        Value::Bool(value) => quote!(#value_type::from(#value)),
        Value::String(value) => quote!(#value_type::from(#value)),
        Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                quote!(#value_type::from(#value))
            } else if let Some(value) = value.as_u64() {
                quote!(#value_type::from(#value))
            } else {
                let value = value
                    .as_f64()
                    .expect("JSON numbers have a finite numeric representation");
                quote!(#value_type::from(#value))
            }
        }
        Value::Array(values) => {
            let values = values.iter().map(json_expression);
            quote!(#value_type::Array(::std::vec![#(#values),*]))
        }
        Value::Object(values) => {
            let entries = values.iter().map(|(key, value)| {
                let value = json_expression(value);
                quote!((#key.into(), #value))
            });
            quote!(#value_type::Object(::gqlift::wiring::serde_json::Map::from_iter([#(#entries),*])))
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/support/http_response_cases.rs"]
mod response_cases;

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use super::*;

    fn endpoint(path: &str, bindings: Vec<Binding>) -> Endpoint {
        Endpoint::builder()
            .operation("Read")
            .name("read")
            .path(path)
            .method(Method::Post)
            .bindings(bindings)
            .build()
    }

    fn binding(variable: &str, name: &str, source: Source) -> Binding {
        Binding::builder()
            .variable(variable)
            .name(name)
            .source(source)
            .build()
    }

    #[test]
    fn binding_constructors_use_http_names_and_allow_variable_renames() {
        for (binding, source) in [
            (Binding::path("id"), Source::Path),
            (Binding::query("id"), Source::Query),
            (Binding::query_json("id"), Source::QueryJson),
            (Binding::body("id"), Source::Body),
        ] {
            assert_eq!(binding.name, "id");
            assert_eq!(binding.variable, "id");
            assert_eq!(binding.source, source);
            let renamed = binding.variable("bookId");
            assert_eq!(renamed.name, "id");
            assert_eq!(renamed.variable, "bookId");
            assert_eq!(renamed.source, source);
        }
    }

    #[test]
    fn inferred_path_bindings_respect_explicit_bindings_and_method_policy() {
        let schema = Schema::parse_and_validate(
            "type Query { item(id: ID!, other: ID!, first: Int): String }",
            "schema",
        )
        .unwrap();
        let document = ExecutableDocument::parse_and_validate(&schema,
            "query Read($id: ID!, $bookId: ID!, $first: Int) { item(id: $id, other: $bookId, first: $first) }",
            "operations",
        ).unwrap();
        let check = |path, bindings, method| {
            let mut endpoint = endpoint(path, bindings);
            endpoint.method = method;
            validate(&schema, &document, &[endpoint])
        };
        assert!(check("/{id}/{bookId}", vec![Binding::query("first")], Method::Get).is_ok());
        assert!(
            check(
                "/{id}",
                vec![
                    Binding::path("id").variable("bookId"),
                    Binding::query("id"),
                    Binding::query("first")
                ],
                Method::Get
            )
            .is_ok()
        );
        // An explicit rename occupies {id}; $id stays in the body.
        assert!(
            check(
                "/{id}",
                vec![Binding::path("id").variable("bookId")],
                Method::Post
            )
            .is_ok()
        );
        let error = check(
            "/{id}",
            vec![Binding::path("id").variable("bookId")],
            Method::Get,
        )
        .unwrap_err();
        assert!(
            snafu::Report::from_error(error)
                .to_string()
                .contains("GET requires path/query bindings")
        );
        // An explicit source or external name suppresses inference.
        for bindings in [
            vec![Binding::query("id")],
            vec![Binding::query("id").variable("first")],
        ] {
            let error = check("/{id}", bindings, Method::Post).unwrap_err();
            assert!(
                snafu::Report::from_error(error)
                    .to_string()
                    .contains("path placeholders without bindings: [\"id\"]")
            );
        }
        let error = check(
            "/{isbn}",
            vec![Binding::path("slug").variable("id")],
            Method::Post,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Invalid HTTP endpoint Read.read: invalid HTTP endpoint."
        );
        let report = snafu::Report::from_error(error).to_string();
        assert!(report.contains("path placeholders without bindings: [\"isbn\"]; path bindings without placeholders: [\"slug\"]"));
        assert_eq!(
            report
                .matches("path placeholders without bindings:")
                .count(),
            1
        );
    }

    #[test]
    fn inferred_path_bindings_validate_variable_types() {
        for (ty, valid) in [("ID!", true), ("ID", false), ("[ID!]!", false)] {
            let schema = Schema::parse_and_validate(
                format!("type Query {{ item(id: {ty}): String }}"),
                "schema",
            )
            .unwrap();
            let document = ExecutableDocument::parse_and_validate(
                &schema,
                format!("query Read($id: {ty}) {{ item(id: $id) }}"),
                "operations",
            )
            .unwrap();
            let result = validate(&schema, &document, &[endpoint("/{id}", vec![])]);
            assert_eq!(result.is_ok(), valid, "{ty}");
            if !valid {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("path parameters must be non-null scalars or enums")
                );
            }
        }
    }

    #[test]
    fn location_templates_validate_projected_fields_before_generation() {
        let schema = Schema::parse_and_validate(
            "type Query { book: Book! } type Book { id: ID! title: String note: String! rating: Float! isbn: ID! }",
            "schema",
        )
        .unwrap();
        let document = ExecutableDocument::parse_and_validate(&schema, "query Read($show: Boolean! = true) { book { key: id title rating note @include(if: $show) } }", "operations").unwrap();
        for (field, expected) in [
            ("key", None),
            ("id", Some("not selected by Read's projection")),
            ("isbn", Some("not selected by Read's projection")),
            (
                "title",
                Some("must be an unconditional, non-null ID, String, Int, Boolean, or enum"),
            ),
            (
                "note",
                Some("must be an unconditional, non-null ID, String, Int, Boolean, or enum"),
            ),
            (
                "rating",
                Some("must be an unconditional, non-null ID, String, Int, Boolean, or enum"),
            ),
            ("missing", Some("not selected by Read's projection")),
        ] {
            let mut endpoint = endpoint("/books", vec![]);
            endpoint.projection = Some("book".into());
            endpoint.responses = vec![Response::json(201).location(format!("/books/{{{field}}}"))];
            let result = validate(&schema, &document, &[endpoint]);
            match expected {
                None => result.unwrap(),
                Some(expected) => {
                    let error = snafu::Report::from_error(result.unwrap_err()).to_string();
                    assert!(error.contains(expected), "{field}: {error}");
                }
            }
        }
    }

    #[test]
    fn location_templates_honor_semantic_non_null_fields() {
        let schema = Schema::parse_and_validate("directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION type Query { book: Book @semanticNonNull } type Book { id: ID @semanticNonNull }", "schema").unwrap();
        let document = ExecutableDocument::parse_and_validate(
            &schema,
            "query Read { book { id } }",
            "operations",
        )
        .unwrap();
        let mut endpoint = endpoint("/books", vec![]);
        endpoint.projection = Some("book".into());
        endpoint.responses = vec![Response::json(201).location("/books/{id}")];
        validate(&schema, &document, &[endpoint]).unwrap();
    }

    #[test]
    fn on_null_validates_projection_and_response_before_generation() {
        let schema = Schema::parse_and_validate(
            "directive @semanticNonNull(levels: [Int] = [0]) on FIELD_DEFINITION
             type Query { book: Book strict: Int! semantic: Int @semanticNonNull books: [Book!] }
             type Book { id: ID! }",
            "schema",
        )
        .unwrap();
        let document = ExecutableDocument::parse_and_validate(
            &schema,
            "query Read { result: book { id } strict semantic books { id } }",
            "operations",
        )
        .unwrap();
        let check = |key: Option<&str>, response: Response| {
            let mut route = endpoint("/books", vec![]);
            route.projection = key.map(str::to_owned);
            route.on_null = Some(response);
            validate(&schema, &document, &[route])
        };
        for key in [None, Some("strict"), Some("semantic")] {
            assert_matches!(
                check(key, Response::empty(404)),
                Err(Error::Endpoint {
                    source: EndpointError {
                        kind: EndpointErrorKind::OnNullRequiresNullableProjection,
                        ..
                    }
                })
            );
        }
        check(Some("books"), Response::empty(204)).unwrap();
        for response in [
            Response::json(404),
            Response::empty(200),
            Response::empty(500),
        ] {
            assert_matches!(
                check(Some("result"), response),
                Err(Error::Endpoint {
                    source: EndpointError {
                        kind: EndpointErrorKind::Contract { .. },
                        ..
                    }
                })
            );
        }
        let mut route = endpoint("/books", vec![]);
        route.projection = Some("result".into());
        route.responses = vec![Response::json(201).location("/books/{id}")];
        assert!(validate(&schema, &document, std::slice::from_ref(&route)).is_err());
        route.on_null = Some(Response::empty(404));
        validate(&schema, &document, &[route]).unwrap();
    }

    #[test]
    fn endpoint_success_statuses_reject_bodyless_reserved_and_non_success_codes() {
        let schema = Schema::parse_and_validate("type Query { item: String }", "schema").unwrap();
        let document =
            ExecutableDocument::parse_and_validate(&schema, "query Read { item }", "operations")
                .unwrap();
        for &status in response_cases::INVALID_JSON_SUCCESS_STATUSES {
            let mut endpoint = endpoint("/items", vec![]);
            endpoint.responses = vec![Response::json(status)];
            assert_matches!(validate(&schema, &document, &[endpoint]),
                Err(Error::Endpoint {
                    source: EndpointError {
                        kind: EndpointErrorKind::Contract {
                            source: ContractError::ResponseStatus { status: rejected },
                        },
                        ..
                    }
                }) if rejected == status);
        }
        for &status in response_cases::VALID_JSON_SUCCESS_STATUSES {
            let mut endpoint = endpoint("/items", vec![]);
            endpoint.responses = vec![Response::json(status)];
            validate(&schema, &document, &[endpoint]).unwrap();
        }
    }

    #[test]
    fn response_contracts_and_conditional_get_fail_before_generation() {
        let schema = Schema::parse_and_validate("type Query { item: String }", "schema").unwrap();
        let document =
            ExecutableDocument::parse_and_validate(&schema, "query Read { item }", "operations")
                .unwrap();
        for (case, responses) in response_cases::invalid_response_contracts() {
            let mut endpoint = endpoint("/items", vec![]);
            endpoint.responses = responses;
            assert!(validate(&schema, &document, &[endpoint]).is_err(), "{case}");
        }
        for &status in response_cases::VALID_EMPTY_GET_STATUSES {
            let mut endpoint = endpoint("/items", vec![]);
            endpoint.method = Method::Get;
            endpoint.responses = vec![Response::empty(status)];
            validate(&schema, &document, &[endpoint]).unwrap();
        }
        let mut endpoint = endpoint("/items", vec![]);
        endpoint.conditional_get = true;
        assert!(validate(&schema, &document, &[endpoint.clone()]).is_err());
        endpoint.method = Method::Get;
        validate(&schema, &document, &[endpoint.clone()]).unwrap();
        endpoint.vary = vec!["bad name".into()];
        assert!(validate(&schema, &document, &[endpoint]).is_err());
    }

    #[test]
    fn endpoint_methods_reject_incompatible_operations_and_get_bodies() {
        let schema = Schema::parse_and_validate(
            "type Query { item(id: ID): String } type Mutation { update: String } type Subscription { changed: String }", "schema").unwrap();
        let document = ExecutableDocument::parse_and_validate(&schema,
            "query Read($id: ID) { item(id: $id) } mutation Write { update } subscription Events { changed }", "operations").unwrap();
        for method in [Method::Get, Method::Post] {
            let endpoint = Endpoint::builder()
                .operation("Events")
                .name("stream")
                .path("/events")
                .method(method)
                .responses(vec![Response::stream(StreamFormat::ServerSentEvents)])
                .build();
            validate(&schema, &document, std::slice::from_ref(&endpoint)).unwrap();
            let mut stream = endpoint;
            stream.projection = Some("changed".into());
            stream.on_null = Some(Response::empty(404));
            assert_matches!(
                validate(&schema, &document, &[stream]),
                Err(Error::Endpoint {
                    source: EndpointError {
                        kind: EndpointErrorKind::Contract {
                            source: ContractError::StreamingPolicy
                        },
                        ..
                    }
                })
            );
        }
        for method in [
            Method::Get,
            Method::Post,
            Method::Put,
            Method::Patch,
            Method::Delete,
        ] {
            for (operation, allowed) in [
                ("Read", matches!(method, Method::Get | Method::Post)),
                ("Write", !matches!(method, Method::Get)),
                ("Events", false),
            ] {
                let endpoint = Endpoint::builder()
                    .operation(operation)
                    .name("route")
                    .path("/items")
                    .method(method)
                    .bindings(if operation == "Read" {
                        vec![binding("id", "id", Source::Query)]
                    } else {
                        vec![]
                    })
                    .build();
                let result = validate(&schema, &document, &[endpoint]);
                if allowed {
                    result.unwrap();
                } else {
                    assert_matches!(
                        result,
                        Err(Error::Endpoint {
                            source: EndpointError {
                                kind: EndpointErrorKind::Contract {
                                    source: ContractError::MethodOperation { .. }
                                        | ContractError::StreamingPolicy,
                                },
                                ..
                            }
                        })
                    );
                }
            }
        }
        let endpoint = Endpoint::builder()
            .operation("Read")
            .name("route")
            .path("/items")
            .method(Method::Get)
            .build();
        assert_matches!(
            validate(&schema, &document, &[endpoint]),
            Err(Error::Endpoint {
                source: EndpointError {
                    kind: EndpointErrorKind::Contract {
                        source: ContractError::GetBody,
                    },
                    ..
                }
            })
        );
    }

    #[test]
    fn endpoint_projection_uses_unconditional_collected_response_keys() {
        let schema = Schema::parse_and_validate("type Query { item: String }", "schema").unwrap();
        for (selection, key, valid) in [
            ("alias: item", "alias", true),
            ("alias: item", "item", false),
            ("item @include(if: $show)", "item", false),
            ("item @include(if: true)", "item", true),
            ("item @skip(if: true)", "item", false),
            (
                "item @include(if: $show) item @skip(if: $show)",
                "item",
                false,
            ),
            ("item @include(if: $show) ...Root", "item", true),
            ("...Root @include(if: $show)", "item", false),
        ] {
            // Keep $show used even when the tested root has no variable guard.
            let document = ExecutableDocument::parse_and_validate(&schema, format!(
                "query Read($show: Boolean!) {{ {selection} keep: item @include(if: $show) ...Root @skip(if: true) }} fragment Root on Query {{ item }}"
            ), "operations").unwrap();
            let mut endpoint = endpoint("/items", vec![]);
            endpoint.projection = Some(key.into());
            let result = validate(&schema, &document, &[endpoint]);
            if valid {
                result.unwrap();
            } else {
                assert_matches!(
                    result,
                    Err(Error::Endpoint {
                        source: EndpointError {
                            kind: EndpointErrorKind::Projection { .. },
                            ..
                        }
                    }),
                    "{selection}"
                );
            }
        }
    }

    fn validate_type_binding(ty: &str, source: Source) -> Result<(), Error> {
        let schema = Schema::parse_and_validate(
            format!("scalar Token enum Choice {{ A B }} input Filter {{ text: String }} type Query {{ item(value: {ty}): String }}"), "schema").unwrap();
        let document = ExecutableDocument::parse_and_validate(
            &schema,
            format!("query Read($value: {ty}) {{ item(value: $value) }}"),
            "operations",
        )
        .unwrap();
        let path = if matches!(source, Source::Path) {
            "/items/{value}"
        } else {
            "/items"
        };
        validate(
            &schema,
            &document,
            &[endpoint(path, vec![binding("value", "value", source)])],
        )
    }

    #[test]
    fn body_root_requires_one_input_object_and_no_other_body_fields() {
        for ty in ["Filter", "Filter!"] {
            validate_type_binding(ty, Source::BodyRoot).unwrap();
        }
        for ty in ["ID!", "String", "Choice", "Token", "[Filter!]!"] {
            assert!(validate_type_binding(ty, Source::BodyRoot).is_err(), "{ty}");
        }
        let schema = Schema::parse_and_validate(
            "input Filter { text: String } type Query { read(a: Filter, b: Filter): Int }",
            "schema",
        )
        .unwrap();
        let document = ExecutableDocument::parse_and_validate(
            &schema,
            "query Read($a: Filter, $b: Filter) { read(a: $a, b: $b) }",
            "operations",
        )
        .unwrap();
        for other in [
            None,
            Some(Binding::body("b")),
            Some(Binding::body_root("b")),
        ] {
            let mut bindings = vec![Binding::body_root("a")];
            bindings.extend(other);
            assert_matches!(
                validate(&schema, &document, &[endpoint("/", bindings)]),
                Err(Error::Endpoint {
                    source: EndpointError {
                        kind: EndpointErrorKind::Contract {
                            source: ContractError::BodyRootConflict
                        },
                        ..
                    }
                })
            );
        }
        let mut get = endpoint("/", vec![Binding::body_root("a"), Binding::query_json("b")]);
        get.method = Method::Get;
        assert_matches!(
            validate(&schema, &document, &[get]),
            Err(Error::Endpoint {
                source: EndpointError {
                    kind: EndpointErrorKind::Contract {
                        source: ContractError::GetBody
                    },
                    ..
                }
            })
        );
    }

    #[test]
    fn endpoint_types_reject_non_text_shapes_before_codegen() {
        for ty in [
            "ID!", "Int!", "Float!", "Boolean!", "String!", "Choice!", "Token!",
        ] {
            assert!(validate_type_binding(ty, Source::Path).is_ok(), "{ty}");
        }
        for ty in ["ID", "Choice", "Token", "[ID!]!", "Filter!"] {
            assert!(validate_type_binding(ty, Source::Path).is_err(), "{ty}");
        }
        for ty in ["ID", "Choice!", "Token", "[ID!]", "[Choice!]!", "[Token!]"] {
            assert!(validate_type_binding(ty, Source::Query).is_ok(), "{ty}");
        }
        for ty in [
            "Filter",
            "Filter!",
            "[Filter!]",
            "[ID]",
            "[Choice]!",
            "[Token]",
            "[[ID!]!]!",
        ] {
            assert!(validate_type_binding(ty, Source::Query).is_err(), "{ty}");
        }
        for ty in ["Filter", "[Filter!]!", "[ID]", "[[Token]]"] {
            for source in [Source::Body, Source::QueryJson] {
                assert!(validate_type_binding(ty, source).is_ok(), "{ty} {source:?}");
            }
        }
    }

    #[test]
    fn endpoint_paths_and_external_names_fail_before_codegen() {
        let schema =
            Schema::parse_and_validate("type Query { item(a: ID!, b: ID!): String }", "schema")
                .unwrap();
        let document = ExecutableDocument::parse_and_validate(
            &schema,
            "query Read($a: ID!, $b: ID!) { item(a: $a, b: $b) }",
            "operations",
        )
        .unwrap();
        let check =
            |path: &str, bindings| validate(&schema, &document, &[endpoint(path, bindings)]);
        for path in [
            "relative",
            "/items?x=1",
            "/items#fragment",
            "/{id",
            "/id}",
            "/x{id}",
            "/{}",
            "/{bad-name}",
            "/{id}/{id}",
            "/{other}",
            "/",
        ] {
            assert!(
                check(path, vec![binding("a", "id", Source::Path)]).is_err(),
                "{path}"
            );
        }
        assert!(check("/{id}", vec![]).is_err());
        assert!(check("/{id}", vec![binding("a", "id", Source::Path)]).is_ok());
        assert!(check("/", vec![binding("a", "", Source::Query)]).is_err());
        // Query and QueryJson occupy the same namespace.
        assert!(
            check(
                "/",
                vec![
                    binding("a", "value", Source::Query),
                    binding("b", "value", Source::QueryJson)
                ]
            )
            .is_err()
        );
        assert!(
            check(
                "/{id}",
                vec![
                    binding("a", "id", Source::Path),
                    binding("b", "id", Source::Path)
                ]
            )
            .is_err()
        );
        // Explicit body aliases collide with implicit body properties too.
        assert!(check("/", vec![binding("a", "b", Source::Body)]).is_err());
        assert!(
            check(
                "/",
                vec![
                    binding("a", "value", Source::Body),
                    binding("b", "value", Source::Body)
                ]
            )
            .is_err()
        );
        // Names may repeat in separate locations, and remapping frees old body names.
        assert!(
            check(
                "/{value}",
                vec![
                    binding("a", "value", Source::Path),
                    binding("b", "value", Source::Query)
                ]
            )
            .is_ok()
        );
        assert!(
            check(
                "/",
                vec![
                    binding("a", "b", Source::Body),
                    binding("b", "a", Source::Body)
                ]
            )
            .is_ok()
        );
    }
}
