//! Validated HTTP-to-variable bindings, shared by decoding and documentation.

#[cfg(test)]
mod binding_fuzz;
mod decode;
mod describe;
mod errors;
mod pairs;
mod register;

use std::sync::OnceLock;

pub use decode::{Decoded, ObjectInput, Variables};
pub use errors::{INPUT_ERROR_CODES, InputDiagnostic, argument_message, input_error_status};
use gqlift::{
    contract::{Execute, OperationType, Projection, ResponseFields, TextRepresentation},
    wiring::input::{Type, Variable},
};
use gqlift_http_contract::Source;
pub use pairs::ParameterPairs;
use serde_json::{Map, Value as Json};

use super::{Error, Method};

/// Where one operation variable is supplied by an HTTP request.
#[derive(Clone, Copy)]
pub enum Binding<'a> {
    /// A non-null scalar or enum in a complete `{name}` path segment.
    Path {
        /// GraphQL variable name, without `$`.
        variable: &'a str,
        /// External HTTP parameter or body property name.
        name: &'a str,
    },
    /// One text scalar or enum from a case-insensitive request header.
    Header {
        /// GraphQL variable name, without `$`.
        variable: &'a str,
        /// External request header name.
        name: &'a str,
    },
    /// A scalar or repeated flat array, using query `form`/`explode` serialization.
    Query {
        /// GraphQL variable name, without `$`.
        variable: &'a str,
        /// External HTTP parameter or body property name.
        name: &'a str,
    },
    /// A single query value containing JSON; supports every input type.
    QueryJson {
        /// GraphQL variable name, without `$`.
        variable: &'a str,
        /// External HTTP parameter or body property name.
        name: &'a str,
    },
    /// Bind the entire JSON object to one input object variable.
    ///
    /// For `$input: UpdatePersonInput!`, send `{"name":"Ada"}`. If clients
    /// send `{"input":{"name":"Ada"}}`, use [`Self::Body`] instead. All other
    /// variables must come from the path, query string or headers.
    BodyRoot {
        /// GraphQL input object variable name, without `$`.
        variable: &'a str,
    },
    /// A property of the JSON request body.
    Body {
        /// GraphQL variable name, without `$`.
        variable: &'a str,
        /// External HTTP parameter or body property name.
        name: &'a str,
    },
}

struct Parameter {
    variable: &'static Variable,
    name: String,
    source: Source,
    representation: Option<TextRepresentation>,
}

/// A fixed route's validated mapping from HTTP inputs to operation variables.
///
/// Unbound variables matching path placeholders become path parameters unless an
/// explicit binding already uses that external name. Other unbound variables
/// remain same-named JSON body properties.
/// Reuse this object for [`crate::Document::route`] and [`Self::run`].
/// The runner handles binding through encoding; [`Self::bind`] and
/// [`Self::execute`] support caller-owned model storage.
pub struct Endpoint<O: OperationType> {
    marker: std::marker::PhantomData<fn() -> O>,
    pub(crate) projection: Option<Projection>,
    pub(crate) path: String,
    method: Option<Method>,
    // Set only for valid contracts. The value records whether selection is automatic.
    automatic_response: OnceLock<bool>,
    pub(crate) responses: Vec<crate::Response>,
    pub(crate) branches: Vec<crate::Branch>,
    pub(crate) on_null: Option<crate::Response>,
    pub(crate) request_headers: Map<String, Json>,
    pub(crate) conditional_get: bool,
    pub(crate) vary: gqlift::Vary,
    pub(crate) bound_vary: gqlift::Vary,
    binds_if_none_match: bool,
    bound_headers: Vec<(usize, http::HeaderName)>,
    body_root: bool,
    index: Option<Box<decode::Index>>,
    parameters: Vec<Parameter>,
}

impl<O: OperationType> Endpoint<O> {
    /// Validate bindings and path placeholders once, at endpoint registration.
    /// Matching unbound variables are inferred as path parameters. A header
    /// bound to another variable never claims a path placeholder.
    ///
    /// Plain path/query/header parameters support built-ins, enums, and custom scalars
    /// advertising a primitive text representation. Query arrays must have
    /// non-null scalar/enum items. Use `QueryJson` or body fields for
    /// unsupported custom scalars, objects, nested arrays, and explicit null.
    ///
    /// # Errors
    /// Rejects unknown/repeated variable bindings, duplicate external names in a
    /// location, incompatible input types, and missing/extra path placeholders.
    pub fn new(path: &str, bindings: &[Binding<'_>]) -> Result<Self, Error> {
        let parameters = register::parameters(O::CONTRACT, path, bindings)?;
        let mut bound_headers = Vec::new();
        let mut bound_vary = gqlift::Vary::new();
        for (index, parameter) in parameters.iter().enumerate() {
            if parameter.source != Source::Header {
                continue;
            }
            let name = http::HeaderName::from_bytes(parameter.name.as_bytes()).map_err(|_| {
                crate::ContractError::InvalidHeaderName {
                    name: parameter.name.clone(),
                }
            })?;
            bound_vary.insert(name.as_str()).map_err(|_| {
                crate::ContractError::InvalidVaryField {
                    name: name.to_string(),
                }
            })?;
            bound_headers.push((index, name));
        }
        Ok(Self {
            marker: std::marker::PhantomData,
            projection: None,
            path: path.into(),
            method: None,
            automatic_response: OnceLock::new(),
            responses: vec![crate::Response::json(200)],
            branches: Vec::new(),
            on_null: None,
            request_headers: Map::new(),
            conditional_get: false,
            binds_if_none_match: bound_headers
                .iter()
                .any(|(_, name)| name == http::header::IF_NONE_MATCH),
            vary: bound_vary.clone(),
            bound_vary,
            bound_headers,
            body_root: parameters.iter().any(|p| p.source == Source::BodyRoot),
            index: decode::Index::new(&parameters),
            parameters,
        })
    }

    /// The full operation contract, including root fields outside the response projection.
    #[must_use]
    pub fn contract(&self) -> &'static gqlift::contract::Operation {
        O::CONTRACT
    }

    /// Validated route template, shared by HTTP routing and document registration.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// HTTP method declared by the endpoint, if one was configured.
    /// `EndpointRouter` uses this method when registration omits an override.
    #[must_use]
    pub fn method(&self) -> Option<Method> {
        self.method
    }

    /// Declared HTTP outcomes. Policy-generated alternatives are derived during
    /// response construction and `OpenAPI` export.
    #[must_use]
    pub fn responses(&self) -> &[crate::Response] {
        &self.responses
    }

    /// Declared union/interface branch-to-HTTP response mappings, if configured.
    #[must_use]
    pub fn branches(&self) -> &[crate::Branch] {
        &self.branches
    }

    /// Return whether this endpoint reserves the given `OpenAPI` response key.
    ///
    /// Reserved keys include declared responses, branch responses, the `on_null`
    /// status code, and the `304` response for conditional GET. The endpoint also
    /// reserves all 2xx status codes and the `2XX` range.
    #[must_use]
    pub fn reserves_response_status(&self, status: &str) -> bool {
        let owned = if self.branches.is_empty() {
            self.responses()
                .iter()
                .any(|response| response.status.to_string() == status)
        } else {
            self.branches
                .iter()
                .any(|branch| branch.response.status.to_string() == status)
        };
        owned
            || self
                .on_null
                .as_ref()
                .is_some_and(|response| response.status.to_string() == status)
            || self.conditional_get && status == "304"
            || status.eq_ignore_ascii_case("2XX")
            || status
                .parse::<u16>()
                .is_ok_and(|code| (200..300).contains(&code))
    }

    /// Map one concrete member of a projected union or interface root field to its HTTP response.
    ///
    /// Chain `.branch(type_name, response)` once per concrete member of the projected
    /// abstract type, or pass all branches at once with [`Self::with_branches`].
    ///
    /// # Errors
    /// Rejects duplicate branch names, invalid branch responses, or conflicting
    /// body/header declarations among branches sharing a status. Full projection and
    /// exhaustiveness checks run in [`Self::validate_http`].
    pub fn branch(
        mut self,
        type_name: impl Into<String>,
        response: crate::Response,
    ) -> Result<Self, Error> {
        self.branches.push(crate::Branch::new(type_name, response));
        gqlift_http_contract::validate_branches(&self.branches)?;
        Ok(self.reconfigured())
    }

    /// Map each concrete member of a projected union or interface root field to its HTTP response.
    ///
    /// When branches are declared, HTTP status selection is driven automatically by the
    /// resolved concrete `__typename` of the projected root field, and each mapped HTTP
    /// status receives the `OpenAPI` schema of its corresponding concrete member(s).
    ///
    /// # Errors
    /// Rejects duplicate branch names, invalid branch responses, or conflicting
    /// body/header declarations among branches sharing a status. Full projection and
    /// exhaustiveness checks run in [`Self::validate_http`].
    pub fn with_branches(mut self, branches: Vec<crate::Branch>) -> Result<Self, Error> {
        gqlift_http_contract::validate_branches(&branches)?;
        self.branches = branches;
        Ok(self.reconfigured())
    }

    /// Declared response emitted when a nullable root projection resolves to `null`
    /// with no execution errors.
    #[must_use]
    pub fn on_null(&self) -> Option<&crate::Response> {
        self.on_null.as_ref()
    }

    /// Map a nullable root projection's error-free `null` result to an empty HTTP response
    /// (for example `Response::empty(404)` or `Response::empty(204)`).
    ///
    /// Execution errors are still returned as [`crate::ExecutionError`] and never trigger `on_null`.
    /// When configured, the `OpenAPI` schema for non-null outcomes strips the top-level `null`.
    ///
    /// # Errors
    /// Rejects non-empty bodies, invalid statuses, or invalid response headers. Full
    /// nullable-projection and status-uniqueness checks run in [`Self::validate_http`].
    pub fn with_on_null(mut self, response: crate::Response) -> Result<Self, Error> {
        // Check the completed conditional GET policy in validate_http, in either builder order.
        response.validate_on_null(false)?;
        self.on_null = Some(response);
        Ok(self.reconfigured())
    }

    /// Replace the response contract. A new endpoint declares only JSON 200.
    ///
    /// # Errors
    /// Rejects empty sets, duplicate statuses, invalid body/status combinations,
    /// invalid header definitions, and bodyless responses with body examples.
    pub fn with_responses(mut self, responses: Vec<crate::Response>) -> Result<Self, Error> {
        gqlift_http_contract::validate_responses(&responses)?;
        self.responses = responses;
        Ok(self.reconfigured())
    }

    /// Declare headers consumed by an application handler or HTTP policy.
    /// Extraction of these additional headers remains application-owned. Use
    /// [`Binding::Header`] to supply an operation variable instead.
    ///
    /// # Errors
    /// Rejects invalid or case-insensitively duplicated names and headers that
    /// `OpenAPI` describes through media types, security schemes, or cookies.
    pub fn with_request_headers(mut self, headers: Map<String, Json>) -> Result<Self, Error> {
        gqlift_http_contract::validate_headers(
            &headers,
            gqlift_http_contract::HeaderLocation::Request,
        )?;
        gqlift_http_contract::validate_bound_headers(
            self.bound_headers.iter().map(|(_, name)| name.as_str()),
            &headers,
            false,
        )?;
        self.request_headers = headers;
        Ok(self.reconfigured())
    }

    // All consuming configuration setters must return through here, since callers
    // may have validated an intermediate endpoint before continuing to build it.
    pub(crate) fn reconfigured(mut self) -> Self {
        self.automatic_response.take();
        self
    }

    /// Validate relationships between the configured method, responses, and policies.
    /// Configuration setters may be called in any order; document registration and
    /// response construction perform this validation before using the endpoint.
    /// Successful validation is reused until a configuration setter is called.
    ///
    /// # Errors
    /// Rejects incompatible methods or conditional retrieval declarations.
    pub fn validate_http(&self) -> Result<(), Error> {
        self.validated_automatic_response().map(|_| ())
    }

    pub(crate) fn validated_automatic_response(&self) -> Result<bool, Error> {
        if let Some(&automatic) = self.automatic_response.get() {
            return Ok(automatic);
        }
        self.check_http()?;
        Ok(*self
            .automatic_response
            .get_or_init(|| self.can_select_response()))
    }

    fn check_http(&self) -> Result<(), Error> {
        if self.conditional_get && self.binds_if_none_match {
            return Err(gqlift_http_contract::Error::ConditionalGetPolicy.into());
        }
        self.validate_locations()?;
        gqlift_http_contract::validate_streaming(
            crate::operation_kind(O::CONTRACT.kind),
            &self.responses,
            self.conditional_get,
            !self.branches.is_empty() || self.on_null.is_some(),
        )?;
        if let Some(method) = self.method {
            self.validate_method(method)?;
        }
        if let Some(on_null) = &self.on_null {
            on_null.validate_on_null(self.conditional_get)?;
            let Some(projection) = &self.projection else {
                return Err(Error::OnNullRequiresNullableProjection);
            };
            if !matches!(
                projection.descriptor().ty,
                gqlift::contract::Type::Nullable(_)
            ) {
                return Err(Error::OnNullRequiresNullableProjection);
            }
            let collides = if self.branches.is_empty() {
                self.responses
                    .iter()
                    .any(|response| response.status == on_null.status)
            } else {
                self.branches
                    .iter()
                    .any(|branch| branch.response.status == on_null.status)
            };
            if collides {
                return Err(gqlift_http_contract::Error::DuplicateResponseStatus {
                    status: on_null.status,
                }
                .into());
            }
        }
        if self.branches.is_empty() {
            gqlift_http_contract::validate_response_policy(
                &self.responses,
                &self.request_headers,
                self.conditional_get,
                self.method == Some(Method::Get),
            )?;
        } else {
            if self.conditional_get {
                return Err(gqlift_http_contract::Error::ConditionalGetPolicy.into());
            }
            gqlift_http_contract::validate_branches(&self.branches)?;
            let Some(projection) = &self.projection else {
                return Err(Error::BranchRequiresProjection);
            };
            let ty = match &projection.descriptor().ty {
                gqlift::contract::Type::Nullable(inner) if self.on_null.is_some() => inner,
                ty => ty,
            };
            let gqlift::contract::Type::Abstract(variants) = ty else {
                return Err(Error::BranchRequiresProjection);
            };
            if variants.is_empty() {
                return Err(Error::BranchRequiresProjection);
            }
            for branch in &self.branches {
                if !variants
                    .iter()
                    .any(|variant| variant.name == branch.type_name)
                {
                    return Err(Error::UnknownBranch {
                        type_name: branch.type_name.clone(),
                    });
                }
            }
            for variant in *variants {
                if !self
                    .branches
                    .iter()
                    .any(|branch| branch.type_name == variant.name)
                {
                    return Err(Error::MissingBranch {
                        type_name: variant.name.to_owned(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Declare the HTTP method shared by registration and documentation.
    ///
    /// # Errors
    /// Rejects incompatible operation kinds, body bindings on GET, and changes
    /// to a previously declared method. This does not mount or expose a route.
    pub fn with_method(mut self, method: Method) -> Result<Self, Error> {
        self.validate_method(method)?;
        self.method = Some(method);
        Ok(self.reconfigured())
    }

    pub(crate) fn validate_method(&self, method: Method) -> Result<(), Error> {
        gqlift_http_contract::check_declared_method(self.method, method)?;
        if O::CONTRACT.kind == gqlift::operation::Kind::Subscription {
            return gqlift_http_contract::validate_subscription_method(method, self.has_body())
                .map_err(Into::into);
        }
        gqlift_http_contract::validate_method(
            method,
            crate::operation_kind(O::CONTRACT.kind),
            self.has_body(),
        )
        .map_err(Into::into)
    }

    /// Select a successful root response field for both documentation and encoding.
    /// # Errors
    /// Rejects unknown or conditional fields.
    pub fn project(mut self, key: &str) -> Result<Self, Error> {
        self.projection = Some(
            Projection::field(O::CONTRACT, key)
                .map_err(|error| Error::message(error.to_string()))?,
        );
        Ok(self.reconfigured())
    }

    /// Execute inputs belonging to this operation with its reusable storage.
    ///
    /// Inputs from another operation cannot be passed to this endpoint.
    ///
    /// ```compile_fail,E0308
    /// use gqlift::contract::{Execute, OperationType};
    /// use gqlift_openapi::{Decoded, Endpoint};
    /// fn wrong_inputs<'a, A: 'a, O: Execute<A>, Other: OperationType>(
    ///     endpoint: &Endpoint<O>, api: &'a A,
    ///     context: gqlift::BorrowedResolverContext<'a, O::Request, O::Loaders>,
    ///     inputs: &'a Decoded<'a, Other>, storage: &'a mut O::Storage,
    /// ) where O::Request: 'a, O::Loaders: 'a, O::Storage: 'a {
    ///     let _ = endpoint.execute(api, &context, inputs, storage);
    /// }
    /// ```
    pub fn execute<'a, A>(
        &self,
        api: &'a A,
        context: impl gqlift::IntoResolverContext<
            'a,
            <O as Execute<A>>::Request,
            <O as Execute<A>>::Loaders,
        >,
        inputs: &'a Decoded<'a, O>,
        storage: &'a mut <O as Execute<A>>::Storage,
    ) -> impl std::future::Future<Output = gqlift::Response<'a, <O as Execute<A>>::Data<'a>>> + Send + 'a
    where
        O: Execute<A>,
        A: 'a,
        <O as Execute<A>>::Request: 'a,
        <O as Execute<A>>::Loaders: 'a,
        <O as Execute<A>>::Storage: 'a,
    {
        O::execute(
            api,
            context.into_resolver_context(),
            &inputs.inputs,
            storage,
        )
    }

    /// Encode this endpoint's successful response using its registered projection.
    ///
    /// The response must belong to the endpoint's operation.
    ///
    /// ```compile_fail,E0271
    /// use gqlift::contract::{OperationType, ResponseFields};
    /// use gqlift_openapi::Endpoint;
    /// fn wrong_response<'a, O: OperationType, Other: OperationType,
    ///     D: ResponseFields<Op = Other> + gqlift::execution::Completed<'a>>(
    ///     endpoint: &Endpoint<O>, response: &gqlift::Response<D>,
    /// ) {
    ///     let _ = endpoint.encode(response, &mut Vec::new());
    /// }
    /// ```
    ///
    /// # Errors
    /// Rejects failed execution or serialization failures.
    pub fn encode<'a, D: ResponseFields<Op = O> + gqlift::execution::Completed<'a>>(
        &self,
        response: &gqlift::Response<D>,
        output: &mut Vec<u8>,
    ) -> Result<(), gqlift::contract::ProjectionError> {
        match &self.projection {
            Some(projection) => response.encode_projected_into(projection, output),
            None => response.encode_success_into(output),
        }
    }

    /// Whether any operation variable is bound to a JSON request body property.
    #[must_use]
    pub fn has_body(&self) -> bool {
        self.body_root || self.parameters.iter().any(|p| p.source == Source::Body)
    }

    /// Selected subscription format, or absence for a finite response.
    #[must_use]
    pub fn stream_format(&self) -> Option<crate::StreamFormat> {
        self.responses
            .iter()
            .find_map(|response| match response.body {
                crate::ResponseBody::Stream(format) => Some(format),
                _ => None,
            })
    }
}

fn non_null(ty: Type) -> Type {
    match ty {
        Type::Nullable(inner) => *inner,
        ty => ty,
    }
}
