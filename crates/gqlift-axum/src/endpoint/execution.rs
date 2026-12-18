//! HTTP execution policy and fixed JSON response conversion.

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use gqlift::{
    IntoResolverContext,
    contract::Execute,
    operation::{ExecutionResult, ExecutionStatus, Kind},
};
use gqlift_openapi::{Endpoint, EndpointOutput, ResponseOutput};
use http_body_util::{BodyExt, Empty};

use super::{EndpointError, EndpointErrorKind, EndpointRequest, routing::validate_method};
use crate::RouteOptions;

#[bon::bon]
impl EndpointRequest {
    /// Bind, execute, and encode with the registered endpoint's projection.
    ///
    /// The context's budget takes precedence over `RouteOptions::limits`.
    /// Route timeout and cache policy still apply, including the request check
    /// configured with [`RouteOptions::private_cache_when`].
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
    {
        execute(self, endpoint, api, context, ResponseMode::Manual)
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
        self.run_contextual(endpoint, api, context, ResponseMode::Manual)
            .await
    }

    #[cfg(feature = "operation-directives")]
    async fn run_contextual<A: Sync, O, F>(
        &self,
        endpoint: &Endpoint<O>,
        api: &A,
        context: F,
        mode: ResponseMode,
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
        validate_endpoint(self, endpoint, &options, mode)?;
        let budget = options.limits.map(gqlift::execution::ExecutionBudget::new);
        let path = self.path();
        let query = self.query();
        let body = self.variables();
        let output = options
            .run_with_timeout(
                endpoint
                    .run_with_context(api, context)
                    .path(path)
                    .query(query)
                    .headers(&self.parts.headers)
                    .maybe_body(body)
                    .options(
                        gqlift::execution::ExecutionOptions::builder()
                            .maybe_budget(budget.as_ref())
                            .build(),
                    )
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
        let output = self
            .run_contextual(endpoint, api, context, ResponseMode::Automatic)
            .await?;
        self.respond(endpoint, output).call()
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
    {
        let output = execute(self, endpoint, api, context, ResponseMode::Automatic).await?;
        self.respond(endpoint, output).call()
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
    mode: ResponseMode,
) -> Result<EndpointOutput, EndpointError>
where
    O::Request: 'a,
    O::Loaders: 'a,
{
    let options = RouteOptions::from_extensions(&request.parts.extensions);
    validate_endpoint(request, endpoint, &options, mode)?;
    let mut fallback = None;
    let context = options.apply_limits(context.into_resolver_context(), &mut fallback);
    let path = request.path();
    let query = request.query();
    let body = request.variables();
    let output = options
        .run_with_timeout(
            endpoint
                .run(api, &context)
                .path(path)
                .query(query)
                .headers(&request.parts.headers)
                .maybe_body(body)
                .call(),
        )
        .await
        .map_err(|_| EndpointErrorKind::Timeout)
        .and_then(|result| result.map_err(EndpointErrorKind::Execution))
        .map_err(|kind| EndpointError::from_endpoint(&options.endpoint_errors, endpoint, kind))?;
    Ok(finish_output(request, O::CONTRACT.kind, &options, output))
}

#[derive(Clone, Copy)]
enum ResponseMode {
    Manual,
    Automatic,
}

fn validate_endpoint<O: gqlift::contract::OperationType>(
    request: &EndpointRequest,
    endpoint: &Endpoint<O>,
    options: &RouteOptions,
    mode: ResponseMode,
) -> Result<(), EndpointError> {
    validate_method(&request.parts, endpoint.method(), O::CONTRACT.kind)
        .map_err(|kind| EndpointError::from_endpoint(&options.endpoint_errors, endpoint, kind))?;
    let source = match mode {
        ResponseMode::Automatic if endpoint.has_automatic_response() => return Ok(()),
        ResponseMode::Automatic => super::EndpointConfigurationError::ResponseHandler,
        ResponseMode::Manual => match endpoint.validate_http() {
            Ok(()) => return Ok(()),
            Err(source) => super::EndpointConfigurationError::Response { source },
        },
    };
    Err(EndpointError::from_policy(
        &options.endpoint_errors,
        EndpointErrorKind::Configuration { source },
    ))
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
    options.constrain_response(&request.parts, &mut execution);
    output.cache_policy = execution.cache_policy;
    output.vary = execution.vary;
    output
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
        let body = match status {
            StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED => {
                // Axum infers Content-Length from an exact size before stripping HEAD
                // bodies. MapFrame preserves end-of-stream but drops the zero size hint.
                Body::new(Empty::<Bytes>::new().map_frame(std::convert::identity))
            }
            _ => Body::from(body),
        };
        let mut response = Response::new(body);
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
