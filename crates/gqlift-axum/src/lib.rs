//! Axum integration for `gqlift` GraphQL, SSE, and fixed-endpoint routes.
//!
//! Use [`router`] for an API with no request data or loaders.
//! Put [`GraphqlRequest`] last in an ordinary Axum handler. Construct
//! application context and request-local loaders from state, extractors, or the
//! request's HTTP extensions, then call [`GraphqlRequest::execute`]. The context
//! stays an application-defined type; authentication and resolver authorization
//! belong to the application. Attach one `Extension<RouteOptions>` to configure
//! registered names, cache policy, execution limits, and timeouts together.
//!
//! # Optional features
//!
//! - `interpreter`: Forwards `gqlift-server/interpreter` for dynamic query
//!   documents and plan caching.
//! - `sse`: Adds `GraphqlSseRequest` and `GraphqlSseResponse` for
//!   GraphQL-over-SSE POST streaming without spawning background tasks.
//! - `ws`: Adds `GraphqlWebSocket` for multiplexed `graphql-transport-ws`.
//! - `openapi`: Adds `EndpointRequest`, `EndpointRouter`, `endpoint_route`, and
//!   customizable problem/error policies for fixed HTTP endpoints backed by
//!   `gqlift-openapi`.
//!
//! See the crate README for complete handler and router examples.

#[cfg(feature = "openapi")]
mod endpoint;
#[cfg(feature = "mcp")]
mod mcp;
mod options;
#[cfg(feature = "sse")]
mod sse;
#[cfg(any(feature = "sse", feature = "ws"))]
mod streaming;
#[cfg(feature = "ws")]
mod ws;

use std::sync::Arc;

use axum::{
    RequestExt,
    body::Bytes,
    extract::{FromRequest, Request, State},
    http::{Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
#[cfg(all(feature = "sse", feature = "openapi"))]
pub use endpoint::EndpointStreamResponse;
#[cfg(feature = "openapi")]
pub use endpoint::{
    EndpointConfigurationError, EndpointError, EndpointErrorDetails, EndpointErrorFormat,
    EndpointErrorKind, EndpointErrorPolicy, EndpointErrorPolicyExt, EndpointHandler,
    EndpointPolicyError, EndpointProblem, EndpointRegistrationError, EndpointRequest,
    EndpointResponse, EndpointRouter, endpoint_route,
};
use gqlift::{execution::ExecutionBudget, schema::BudgetedExecutable, wiring::IntoResolverContext};
use gqlift_server::{
    Resolver,
    http::{MediaType, Request as HttpRequest, Response as HttpResponse},
};
#[cfg(feature = "mcp")]
pub use mcp::{McpHostPolicy, McpOriginPolicy, McpRequest, McpResponse};
pub use options::RouteOptions;
#[cfg(feature = "sse")]
pub use sse::{GraphqlSseRequest, GraphqlSseResponse};
#[cfg(feature = "ws")]
pub use ws::{GraphqlWebSocket, WebSocketOptions};

#[cfg(all(doctest, feature = "openapi"))]
#[doc = include_str!("../../../docs/reference/openapi.md")]
mod openapi_reference {}

/// Serve GraphQL GET, HEAD, and POST requests at `/graphql`.
///
/// Shares the API and resolver across requests and creates an empty execution
/// context for each request. The schema must use `()` for both request data and
/// loaders. For request data, authentication extractors, or fresh loaders, write
/// a handler using [`GraphqlRequest::execute`].
///
/// The returned router can be merged into another Axum router. Ordinary layers,
/// including `Extension<RouteOptions>` and `DefaultBodyLimit`, configure it just
/// as they configure a handler built with [`GraphqlRequest`]. Default execution
/// limits and timeouts apply. Streaming transports need separate routes.
pub fn router<A, R>(api: A, resolver: Resolver<R>) -> axum::Router
where
    A: Send + Sync + 'static,
    R: BudgetedExecutable<A, Request = (), Loaders = ()>,
{
    axum::Router::new()
        .route(
            "/graphql",
            axum::routing::get(empty_context::<A, R>).post(empty_context::<A, R>),
        )
        .with_state(Arc::new((api, resolver)))
}

async fn empty_context<A, R>(
    State(state): State<Arc<(A, Resolver<R>)>>,
    request: GraphqlRequest,
) -> GraphqlResponse
where
    A: Send + Sync + 'static,
    R: BudgetedExecutable<A, Request = (), Loaders = ()>,
{
    let context = gqlift::ResolverContext::empty();
    request.execute(&state.1, &state.0, &context).await
}

/// An owned GraphQL envelope and HTTP metadata, ready for borrowed decoding.
///
/// Implements Axum's body-consuming extractor; POST honors `DefaultBodyLimit`.
/// Route GET and POST to the same handler. GET and HEAD permit queries only.
/// Axum routes HEAD through GET and strips the final body, retaining response headers.
/// Decoding happens in
/// [`Self::decode`] or [`Self::execute`], avoiding self-referential storage.
/// Requests require `query` by default. Add an Axum `Extension<RouteOptions>`
/// to explicitly enable the non-standard registered-name request extension.
#[derive(Debug)]
pub struct GraphqlRequest {
    parts: Parts,
    body: Bytes,
    media: MediaType,
}

impl<S: Send + Sync> FromRequest<S> for GraphqlRequest {
    type Rejection = GraphqlResponse;

    async fn from_request(request: Request, _: &S) -> Result<Self, Self::Rejection> {
        if matches!(*request.method(), Method::GET | Method::HEAD) {
            let media = MediaType::for_get(request.headers())?;
            let body =
                gqlift_server::http::get_envelope(request.uri().query().unwrap_or(""), media)?;
            let (parts, _) = request.into_parts();
            return Ok(Self {
                parts,
                body: body.into(),
                media,
            });
        }
        if request.method() != Method::POST {
            let mut response = MediaType::Graphql.error(
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
                "Use GET, HEAD, or POST for GraphQL requests.",
            );
            response.allow = Some("GET, HEAD, POST");
            return Err(response.into());
        }
        // Negotiate before buffering, so unsupported requests need no body read.
        let media = MediaType::for_post(request.headers())?;
        let (parts, body) = buffer_request(request, media).await?;
        Ok(Self { parts, body, media })
    }
}

enum BufferError {
    TooLarge,
    Read(axum::Error),
}

async fn buffer_limited(request: Request) -> Result<(Parts, Bytes), BufferError> {
    let (parts, body) = request.with_limited_body().into_parts();
    let body = axum::body::to_bytes(body, usize::MAX)
        .await
        .map_err(|error| {
            let mut cause: &(dyn std::error::Error + 'static) = &error;
            loop {
                if cause.is::<http_body_util::LengthLimitError>() {
                    return BufferError::TooLarge;
                }
                let Some(source) = cause.source() else {
                    return BufferError::Read(error);
                };
                cause = source;
            }
        })?;
    Ok((parts, body))
}

async fn buffer_request(
    request: Request,
    media: MediaType,
) -> Result<(Parts, Bytes), GraphqlResponse> {
    buffer_limited(request).await.map_err(|error| match error {
        BufferError::TooLarge => media
            .error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "body_too_large",
                "The request body exceeds the configured limit.",
            )
            .into(),
        BufferError::Read(_source) => media
            .error(
                StatusCode::BAD_REQUEST,
                "body_read_failed",
                "The request body could not be read.",
            )
            .into(),
    })
}

impl GraphqlRequest {
    /// HTTP method, URI, headers, and extensions left by preceding extractors.
    #[must_use]
    pub fn parts(&self) -> &Parts {
        &self.parts
    }

    /// Negotiated response encoding and request-error status policy.
    #[must_use]
    pub fn media(&self) -> MediaType {
        self.media
    }

    /// Decode an envelope and variables borrowing this request's storage.
    /// This low-level entry point does not select operations or enforce GET/HEAD policy.
    /// Custom pipelines must reject GET/HEAD mutations before execution and route
    /// subscriptions to a streaming transport. [`Self::execute`] and
    /// [`Self::execute_budgeted`] perform these checks before variable coercion.
    ///
    /// # Errors
    /// Returns a negotiated GraphQL response for a malformed envelope.
    pub fn decode(&self) -> Result<HttpRequest<'_>, GraphqlResponse> {
        HttpRequest::decode_with_options(&self.body, self.media, self.options().http_options())
            .map_err(Into::into)
    }

    fn resolve<R: gqlift::schema::Definition>(
        &self,
        resolver: &Resolver<R>,
        options: &RouteOptions,
    ) -> Result<(gqlift_server::Resolved<R>, HttpRequest<'_>), HttpResponse> {
        if matches!(self.parts.method, Method::GET | Method::HEAD) {
            HttpRequest::resolve_get_with_options(
                &self.body,
                self.media,
                options.http_options(),
                resolver,
            )
        } else {
            HttpRequest::resolve_with_options(
                &self.body,
                self.media,
                options.http_options(),
                resolver,
            )
        }
    }

    fn options(&self) -> RouteOptions {
        RouteOptions::from_extensions(&self.parts.extensions)
    }

    fn finish(
        &self,
        options: &RouteOptions,
        kind: gqlift::operation::Kind,
        output: Vec<u8>,
        result: Result<gqlift::operation::ExecutionResult, gqlift::operation::Error>,
    ) -> GraphqlResponse {
        match result {
            Ok(mut execution) => {
                options.constrain_response(&self.parts.headers, &mut execution);
                let mut response = self.media.success(output, execution.status);
                response.vary = execution.vary;
                if kind == gqlift::operation::Kind::Query {
                    response.cache_policy = execution.cache_policy;
                }
                response
            }
            Err(error) => self.media.execution_error(&error),
        }
        .into()
    }

    /// Resolve, bind, execute, and encode using application-owned request resources.
    ///
    /// The resolver is shared across requests; context and loaders are supplied
    /// by the handler. No resolver runs if operation resolution or binding fails.
    /// Field errors preserve partial data, including null data. They use HTTP 294
    /// with GraphQL response JSON and HTTP 200 with plain JSON.
    /// All borrowed resources remain alive until encoding finishes and the returned
    /// response owns bytes.
    ///
    /// An `Extension<RouteOptions>` customizes timeout and per-request budget.
    /// Without it, [`RouteOptions::default`] applies (30-second timeout and
    /// [`gqlift::execution::ExecutionLimits::default`]). The generated schema
    /// implements [`BudgetedExecutable`] automatically.
    pub async fn execute<'a, A: Sync, R: BudgetedExecutable<A>>(
        &self,
        resolver: &Resolver<R>,
        api: &A,
        context: impl IntoResolverContext<'a, R::Request, R::Loaders>,
    ) -> GraphqlResponse
    where
        R::Request: 'a,
        R::Loaders: 'a,
    {
        let options = self.options();
        let budget = options.limits.map(ExecutionBudget::new);
        self.execute_inner(resolver, api, context, options, budget.as_ref())
            .await
    }

    /// Resolve and execute using an explicit operation budget.
    ///
    /// Exhausted queries discard data. Mutations preserve completed roots where
    /// nullability permits and stop later writes. Execution errors use HTTP 294
    /// with GraphQL response JSON and HTTP 200 with plain JSON.
    /// Borrowed resources remain alive through encoding; the response owns bytes.
    /// Configured [`RouteOptions::timeout`] applies; the caller's budget takes
    /// precedence over [`RouteOptions::limits`].
    pub async fn execute_budgeted<'a, A: Sync, R: BudgetedExecutable<A>>(
        &self,
        resolver: &Resolver<R>,
        api: &A,
        context: impl IntoResolverContext<'a, R::Request, R::Loaders>,
        budget: &ExecutionBudget,
    ) -> GraphqlResponse
    where
        R::Request: 'a,
        R::Loaders: 'a,
    {
        self.execute_inner(resolver, api, context, self.options(), Some(budget))
            .await
    }

    /// Construct resources after operation selection and directive argument coercion.
    /// The factory can capture `self.parts()` and receives the same typed operation
    /// view as resolvers. Invalid variables or directive arguments never invoke the factory.
    /// Configured timeout, budget, method policy, and response policy apply.
    #[cfg(feature = "operation-directives")]
    pub async fn execute_with_context<A: Sync, R, F>(
        &self,
        resolver: &Resolver<R>,
        api: &A,
        context: F,
    ) -> GraphqlResponse
    where
        R: gqlift::schema::ContextualExecutable<A>,
        R::Request: Send,
        R::Loaders: Send,
        F: for<'a> FnOnce(
                R::OperationContext<'a>,
            )
                -> gqlift::Result<gqlift::ResolverContext<R::Request, R::Loaders>>
            + Send,
    {
        let options = self.options();
        let budget = options.limits.map(ExecutionBudget::new);
        options
            .run(self.media, async {
                let (operation, request) = match self.resolve(resolver, &options) {
                    Ok(selected) => selected,
                    Err(error) => return error.into(),
                };
                let kind = operation.kind();
                let mut output = Vec::new();
                let result = operation
                    .execute_with_context(
                        api,
                        &request.variables,
                        budget.as_ref(),
                        request.on_error,
                        &mut output,
                        context,
                    )
                    .await;
                self.finish(&options, kind, output, result)
            })
            .await
    }

    async fn execute_inner<'a, A: Sync, R: BudgetedExecutable<A>>(
        &self,
        resolver: &Resolver<R>,
        api: &A,
        context: impl IntoResolverContext<'a, R::Request, R::Loaders>,
        options: RouteOptions,
        budget: Option<&ExecutionBudget>,
    ) -> GraphqlResponse
    where
        R::Request: 'a,
        R::Loaders: 'a,
    {
        options
            .run(self.media, async {
                let context = context.into_resolver_context();
                let (operation, request) = match self.resolve(resolver, &options) {
                    Ok(selected) => selected,
                    Err(error) => return error.into(),
                };
                let kind = operation.kind();
                let context = context.with_on_error(request.on_error);
                let mut output = Vec::new();
                let result = if let Some(budget) = budget {
                    operation
                        .execute_budgeted(api, &context, budget, &request.variables, &mut output)
                        .await
                } else {
                    operation
                        .execute(api, &context, &request.variables, &mut output)
                        .await
                };
                self.finish(&options, kind, output, result)
            })
            .await
    }
}

/// An encoded GraphQL response convertible into an Axum response.
///
/// Compose with ordinary Axum response parts to add headers or typed HTTP
/// extensions for middleware. Those extensions are separate from JSON fields.
#[derive(Debug)]
pub struct GraphqlResponse(pub HttpResponse);

impl GraphqlResponse {
    /// Return the encoded HTTP response for application-owned response wrapping.
    #[must_use]
    pub fn into_inner(self) -> HttpResponse {
        self.0
    }
}

impl From<HttpResponse> for GraphqlResponse {
    fn from(response: HttpResponse) -> Self {
        Self(response)
    }
}

impl IntoResponse for GraphqlResponse {
    fn into_response(self) -> Response {
        let response = self.into_inner();
        let cache_control = response.cache_control();
        let mut result = (
            response.status,
            [
                (header::CONTENT_TYPE, response.media.content_type()),
                (header::CACHE_CONTROL, cache_control.as_str()),
                (header::VARY, "accept"),
            ],
            response.body,
        )
            .into_response();
        if !response.vary.is_empty() {
            gqlift_server::http::merge_vary(result.headers_mut(), &response.vary)
                .expect("validated execution and transport Vary fields");
        }
        if let Some(allow) = response.allow {
            result
                .headers_mut()
                .insert(header::ALLOW, axum::http::HeaderValue::from_static(allow));
        }
        result
    }
}
