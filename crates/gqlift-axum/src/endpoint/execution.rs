//! HTTP execution policy and fixed JSON response conversion.

use axum::{
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use gqlift::{
    contract::Execute,
    execution::ExecutionBudget,
    operation::{ExecutionResult, ExecutionStatus, Kind},
    wiring::IntoResolverContext,
};
use gqlift_openapi::{Endpoint, EndpointOutput, ResponseOutput};

use super::{EndpointError, EndpointErrorKind, EndpointRequest, routing::validate_method};
use crate::RouteOptions;

#[bon::bon]
impl EndpointRequest {
    /// Bind, execute, and encode with the registered endpoint's projection.
    ///
    /// Uses one `Extension<RouteOptions>` for a fresh budget, timeout, and cache
    /// floor. Authorization restricts successful responses to private caches
    /// without granting a lifetime.
    /// GET/HEAD permit queries only; PUT/PATCH/DELETE permit mutations only.
    /// POST permits either. PUT/PATCH/DELETE require an explicit declaration via
    /// [`super::endpoint_route`] or [`super::EndpointRouter`]; an `any(handler)` route retains
    /// the GET/HEAD/POST defaults for endpoints without a declared method.
    /// Declared GET/POST endpoints also work on plain Axum routes when the request
    /// matches (HEAD counts as GET). Plain routes extract inputs before this
    /// method check, so invalid bodies can return 400/413/415 before 405. Use a
    /// routing helper to reject wrong methods before extraction.
    /// Choose an HTTP outcome afterward with [`Self::respond`], or inspect
    /// [`EndpointError`] for custom policy.
    ///
    /// # Errors
    /// Retains every execution diagnostic and selects the route policy's problem
    /// definition. Public client errors can include messages, codes, and paths.
    /// Private causes stay diagnostic-only. Failed responses always use no-store.
    /// Misconfigured manual route methods or endpoint declarations return a
    /// configuration failure (HTTP 500), before execution.
    pub fn run<'a, A: Sync + 'a, O: Execute<A>>(
        &'a self,
        endpoint: &'a Endpoint<O>,
        api: &'a A,
        context: impl IntoResolverContext<'a, O::Request, O::Loaders> + 'a,
    ) -> impl Future<Output = Result<EndpointOutput, EndpointError>> + Send + 'a
    where
        O::Request: 'a,
        O::Loaders: 'a,
        O::Storage: 'a,
    {
        let options = RouteOptions::from_extensions(&self.parts.extensions);
        async move {
            let budget = options.limits.map(ExecutionBudget::new);
            execute(self, endpoint, api, context, options, budget.as_ref()).await
        }
    }

    /// Construct resources from coerced operation directives after binding HTTP inputs.
    /// The factory may capture [`Self::parts`] for authentication or tenant metadata.
    /// Invalid variables or directive arguments do not invoke the factory.
    /// Route policy, budget, and timeout apply.
    ///
    /// # Errors
    /// Returns input, context, execution, or response configuration failures.
    #[cfg(feature = "operation-directives")]
    pub async fn run_with_context<A: Sync, O, F>(
        &self,
        endpoint: &Endpoint<O>,
        api: &A,
        context: F,
    ) -> Result<EndpointOutput, EndpointError>
    where
        O: gqlift::contract::ContextualExecute<A>,
        O::Request: Send,
        O::Loaders: Send,
        F: for<'a> FnOnce(
                O::OperationContext<'a>,
            )
                -> gqlift::Result<gqlift::ResolverContext<O::Request, O::Loaders>>
            + Send,
    {
        let options = RouteOptions::from_extensions(&self.parts.extensions);
        validate_endpoint(self, endpoint, &options)?;
        let budget = options.limits.map(ExecutionBudget::new);
        let path = borrowed_pairs(&self.path);
        let query = borrowed_pairs(&self.query);
        let body = self.variables(endpoint, &options.endpoint_errors)?;
        let output = options
            .run_with_timeout(
                endpoint
                    .run_with_context(api, context)
                    .path(&path)
                    .query(&query)
                    .maybe_body(body)
                    .maybe_budget(budget.as_ref())
                    .call(),
            )
            .await
            .map_err(|_| EndpointErrorKind::Timeout)
            .and_then(|result| result.map_err(EndpointErrorKind::Execution))
            .map_err(|kind| {
                EndpointError::from_endpoint(&options.endpoint_errors, endpoint, kind)
            })?;
        Ok(finish_output(self, O::CONTRACT.kind, &options, output))
    }

    /// Construct request resources from operation directives and return the automatic response.
    ///
    /// # Errors
    /// Returns the same failures as [`Self::run_with_context`].
    #[cfg(feature = "operation-directives")]
    pub async fn execute_with_context<A: Sync, O, F>(
        &self,
        endpoint: &Endpoint<O>,
        api: &A,
        context: F,
    ) -> Result<EndpointResponse, EndpointError>
    where
        O: gqlift::contract::ContextualExecute<A>,
        O::Request: Send,
        O::Loaders: Send,
        F: for<'a> FnOnce(
                O::OperationContext<'a>,
            )
                -> gqlift::Result<gqlift::ResolverContext<O::Request, O::Loaders>>
            + Send,
    {
        self.check_automatic_response(endpoint)?;
        let output = self.run_with_context(endpoint, api, context).await?;
        self.respond(endpoint, output).call()
    }

    /// Execute with a caller-owned budget, retaining any configured timeout.
    ///
    /// The explicit budget overrides `RouteOptions::limits`.
    ///
    /// # Errors
    /// Returns the same typed failures and HTTP defaults as [`Self::run`].
    pub fn run_budgeted<'a, A: Sync + 'a, O: Execute<A>>(
        &'a self,
        endpoint: &'a Endpoint<O>,
        api: &'a A,
        context: impl IntoResolverContext<'a, O::Request, O::Loaders> + 'a,
        budget: &'a ExecutionBudget,
    ) -> impl Future<Output = Result<EndpointOutput, EndpointError>> + Send + 'a
    where
        O::Request: 'a,
        O::Loaders: 'a,
        O::Storage: 'a,
    {
        let options = RouteOptions::from_extensions(&self.parts.extensions);
        execute(self, endpoint, api, context, options, Some(budget))
    }

    /// Execute and select the automatic response (sole outcome or conditional GET).
    /// Location templates and branch outcomes are selected automatically. Use
    /// [`Self::run`] and [`Self::respond`] for caller-selected outcomes or other dynamic headers.
    ///
    /// # Errors
    /// Returns execution diagnostics or a response contract failure through the route policy.
    pub async fn execute<'a, A: Sync + 'a, O: Execute<A>>(
        &'a self,
        endpoint: &'a Endpoint<O>,
        api: &'a A,
        context: impl IntoResolverContext<'a, O::Request, O::Loaders> + 'a,
    ) -> Result<EndpointResponse, EndpointError>
    where
        O::Request: 'a,
        O::Loaders: 'a,
        O::Storage: 'a,
    {
        self.check_automatic_response(endpoint)?;
        let output = self.run(endpoint, api, context).await?;
        self.respond(endpoint, output).call()
    }

    /// Execute the automatic response using a caller-owned execution budget.
    ///
    /// # Errors
    /// Returns execution diagnostics or a response contract failure through the route policy.
    pub async fn execute_budgeted<'a, A: Sync + 'a, O: Execute<A>>(
        &'a self,
        endpoint: &'a Endpoint<O>,
        api: &'a A,
        context: impl IntoResolverContext<'a, O::Request, O::Loaders> + 'a,
        budget: &'a ExecutionBudget,
    ) -> Result<EndpointResponse, EndpointError>
    where
        O::Request: 'a,
        O::Loaders: 'a,
        O::Storage: 'a,
    {
        self.check_automatic_response(endpoint)?;
        let output = self.run_budgeted(endpoint, api, context, budget).await?;
        self.respond(endpoint, output).call()
    }

    fn check_automatic_response<O: gqlift::contract::OperationType>(
        &self,
        endpoint: &Endpoint<O>,
    ) -> Result<(), EndpointError> {
        let options = RouteOptions::from_extensions(&self.parts.extensions);
        validate_method(&self.parts, endpoint.method(), O::CONTRACT.kind).map_err(|kind| {
            EndpointError::from_endpoint(&options.endpoint_errors, endpoint, kind)
        })?;
        if !endpoint.has_automatic_response() {
            return Err(EndpointError::from_policy(
                &options.endpoint_errors,
                EndpointErrorKind::Configuration {
                    source: super::EndpointConfigurationError::ResponseHandler,
                },
            ));
        }
        Ok(())
    }

    /// Construct a declared HTTP outcome from completed operation data.
    /// Choose `.status(code)` for multiple outcomes and supply dynamic `.headers(...)`.
    ///
    /// # Errors
    /// Maps selection and required-header failures to private configuration diagnostics.
    #[builder]
    pub fn respond<O: gqlift::contract::OperationType>(
        &self,
        #[builder(start_fn)] endpoint: &Endpoint<O>,
        #[builder(start_fn)] output: EndpointOutput,
        status: Option<u16>,
        #[builder(default)] headers: HeaderMap,
    ) -> Result<EndpointResponse, EndpointError> {
        let options = RouteOptions::from_extensions(&self.parts.extensions);
        endpoint
            .respond(output)
            .maybe_status(status)
            .request_headers(&self.parts.headers)
            .headers(headers)
            .call()
            .map(EndpointResponse)
            .map_err(|source| {
                EndpointError::from_policy(
                    &options.endpoint_errors,
                    EndpointErrorKind::Configuration {
                        source: super::EndpointConfigurationError::Response { source },
                    },
                )
            })
    }
}

async fn execute<'a, A: Sync + 'a, O: Execute<A>>(
    request: &'a EndpointRequest,
    endpoint: &'a Endpoint<O>,
    api: &'a A,
    context: impl IntoResolverContext<'a, O::Request, O::Loaders> + 'a,
    options: RouteOptions,
    budget: Option<&ExecutionBudget>,
) -> Result<EndpointOutput, EndpointError>
where
    O::Request: 'a,
    O::Loaders: 'a,
    O::Storage: 'a,
{
    validate_endpoint(request, endpoint, &options)?;
    let context = context.into_resolver_context();
    let path = borrowed_pairs(&request.path);
    let query = borrowed_pairs(&request.query);
    let body = request.variables(endpoint, &options.endpoint_errors)?;
    let output = options
        .run_with_timeout(
            endpoint
                .run(api, &context)
                .path(&path)
                .query(&query)
                .maybe_body(body)
                .maybe_budget(budget)
                .call(),
        )
        .await
        .map_err(|_| EndpointErrorKind::Timeout)
        .and_then(|result| result.map_err(EndpointErrorKind::Execution))
        .map_err(|kind| EndpointError::from_endpoint(&options.endpoint_errors, endpoint, kind))?;
    Ok(finish_output(request, O::CONTRACT.kind, &options, output))
}

fn validate_endpoint<O: gqlift::contract::OperationType>(
    request: &EndpointRequest,
    endpoint: &Endpoint<O>,
    options: &RouteOptions,
) -> Result<(), EndpointError> {
    validate_method(&request.parts, endpoint.method(), O::CONTRACT.kind)
        .map_err(|kind| EndpointError::from_endpoint(&options.endpoint_errors, endpoint, kind))?;
    endpoint.validate_http().map_err(|source| {
        EndpointError::from_policy(
            &options.endpoint_errors,
            EndpointErrorKind::Configuration {
                source: super::EndpointConfigurationError::Response { source },
            },
        )
    })?;
    Ok(())
}

fn finish_output(
    request: &EndpointRequest,
    kind: Kind,
    options: &RouteOptions,
    mut output: EndpointOutput,
) -> EndpointOutput {
    let mut execution = ExecutionResult {
        vary: output.vary,
        status: ExecutionStatus::Success,
        cache_policy: if kind == Kind::Query {
            output.cache_policy
        } else {
            gqlift::CachePolicy::NoStore
        },
    };
    options.constrain_response(&request.parts.headers, &mut execution);
    output.cache_policy = execution.cache_policy;
    output.vary = execution.vary;
    output
}

fn borrowed_pairs(pairs: &[(String, String)]) -> Vec<(&str, &str)> {
    pairs
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

/// A selected fixed-endpoint HTTP response with validated required headers.
#[derive(Debug)]
pub struct EndpointResponse(ResponseOutput);

impl EndpointResponse {
    /// Selected successful status, shared with the endpoint's `OpenAPI` contract.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        self.0.status()
    }

    /// Completed response bytes, independent of execution resources.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        self.0.body()
    }

    /// Final headers, including content type and completed cache constraints.
    #[must_use]
    pub fn headers(&self) -> &HeaderMap {
        self.0.headers()
    }

    /// Retain the selected response's cache constraints and headers for custom wrapping.
    #[must_use]
    pub fn into_output(self) -> ResponseOutput {
        self.0
    }

    /// Convert to an ordinary Axum response for transport wrapping.
    #[must_use]
    pub fn into_inner(self) -> Response {
        let (status, headers, body, _) = self.0.into_parts();
        let mut response = Response::new(axum::body::Body::from(body));
        *response.status_mut() = status;
        *response.headers_mut() = headers;
        response
    }
}

impl IntoResponse for EndpointResponse {
    fn into_response(self) -> Response {
        self.into_inner()
    }
}
